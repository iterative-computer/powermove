// Powermove modified: native S2 interop; see vendor/gpui-ce/POWERMOVE.md.
use crate::metal_atlas::MetalAtlas;
use anyhow::Result;
use block::ConcreteBlock;
use core_graphics::geometry::CGSize;
use gpui::{
    AtlasTextureId, Bounds, Corners, DevicePixels, FilterRenderTarget, MAX_FILTER_GROUP_DEPTH,
    MonochromeSprite, PaintSurface, Path, PolychromeSprite, PrimitiveBatch, Quad, RenderCommand,
    ScaledPixels, Scene, Shadow, Size, SurfaceSource, Underline, size,
};
use gpui_render::{
    TargetStack,
    artifacts::{NATIVE_SHADERS, NativeShader},
    blur::{
        BlurAxis, BlurKernel, BlurUniforms, GAUSSIAN_CUTOFF_STANDARD_DEVIATIONS, ScissorRectangle,
        downsampled_dimension,
    },
    path_types::{self, PathRasterizationVertex},
    shaders::{
        common::{FontRasterizationUniforms, GlobalUniforms, ShaderBool, SurfaceColorFormat},
        surface::SurfaceUniforms,
    },
};
use image::RgbaImage;

use core_foundation::base::TCFType;
use core_video::{
    metal_texture::CVMetalTextureGetTexture, metal_texture_cache::CVMetalTextureCache,
    pixel_buffer::kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use foreign_types::{ForeignType, ForeignTypeRef};
use metal::{
    CAMetalLayer, CommandQueue, MTLGPUFamily, MTLPixelFormat, MTLResourceOptions, MTLScissorRect,
    NSRange, NSUInteger, RenderPassColorAttachmentDescriptorRef, SamplerDescriptor,
};
use objc2_quartz_core::{CAAutoresizingMask, CAMetalLayer as Objc2CAMetalLayer};
use parking_lot::Mutex;
use smallvec::SmallVec;
use wgsl_rs::std::{vec2f, vec4f};

use std::{cell::Cell, collections::HashMap, mem, ptr, sync::{Arc, OnceLock}};

// Use 4x MSAA, all devices support it.
// https://developer.apple.com/documentation/metal/mtldevice/1433355-supportstexturesamplecount
const PATH_SAMPLE_COUNT: u32 = 4;

// Buffer slots declared by the generated MSL. Group 0 globals land at 0/1, the group 1 data
// binding at 2, Naga's runtime-array sizes buffer at 3.
const GLOBALS_SLOT: u64 = 0;
const FONT_SLOT: u64 = 1;
const DATA_SLOT: u64 = 2;
const SIZES_SLOT: u64 = 3;
const PRIMARY_TEXTURE_SLOT: u64 = 0;
const SECONDARY_TEXTURE_SLOT: u64 = 1;
const SAMPLER_SLOT: u64 = 0;

pub type Context = Arc<Mutex<InstanceBufferPool>>;
pub type Renderer = MetalRenderer;

/// Per-frame global uniforms bound by every pipeline.
struct SceneUniforms {
    globals: GlobalUniforms,
    font: FontRasterizationUniforms,
}

impl SceneUniforms {
    fn new(viewport_size: Size<DevicePixels>) -> Self {
        Self {
            globals: GlobalUniforms {
                viewport_size: vec2f(
                    i32::from(viewport_size.width) as f32,
                    i32::from(viewport_size.height) as f32,
                ),
                // Metal composites straight-alpha; paths premultiply in-shader, matching
                // the neutral (disabled) shader behavior.
                premultiplied_alpha: ShaderBool::Disabled,
                padding: 0,
            },
            // Metal text is gamma-corrected grayscale; font corrections stay neutral.
            font: FontRasterizationUniforms {
                gamma_ratios: vec4f(0.0, 0.0, 0.0, 0.0),
                grayscale_enhanced_contrast: 0.0,
                subpixel_enhanced_contrast: 0.0,
                uses_blue_green_red_subpixel_order: ShaderBool::Disabled,
                padding: 0,
            },
        }
    }
}

fn native_shader(label: &str) -> &'static NativeShader {
    NATIVE_SHADERS
        .iter()
        .find(|shader| shader.label == label)
        .unwrap_or_else(|| panic!("missing generated native shader {label}"))
}

fn bind_scene_uniforms(encoder: &metal::RenderCommandEncoderRef, uniforms: &SceneUniforms) {
    encoder.set_vertex_bytes(
        GLOBALS_SLOT,
        mem::size_of::<GlobalUniforms>() as u64,
        &uniforms.globals as *const GlobalUniforms as *const _,
    );
    encoder.set_fragment_bytes(
        GLOBALS_SLOT,
        mem::size_of::<GlobalUniforms>() as u64,
        &uniforms.globals as *const GlobalUniforms as *const _,
    );
    encoder.set_vertex_bytes(
        FONT_SLOT,
        mem::size_of::<FontRasterizationUniforms>() as u64,
        &uniforms.font as *const FontRasterizationUniforms as *const _,
    );
    encoder.set_fragment_bytes(
        FONT_SLOT,
        mem::size_of::<FontRasterizationUniforms>() as u64,
        &uniforms.font as *const FontRasterizationUniforms as *const _,
    );
}

/// Binds an instance slice and the byte length used by Naga's runtime-array size ABI.
fn bind_instances<T>(
    encoder: &metal::RenderCommandEncoderRef,
    buffer: &metal::BufferRef,
    offset: usize,
    instances: &[T],
) {
    bind_instance_bytes(encoder, buffer, offset, mem::size_of_val(instances));
}

fn bind_instance_bytes(
    encoder: &metal::RenderCommandEncoderRef,
    buffer: &metal::BufferRef,
    offset: usize,
    byte_len: usize,
) {
    let byte_len = u32::try_from(byte_len).expect("Metal instance binding exceeds 4 GiB");
    encoder.set_vertex_buffer(DATA_SLOT, Some(buffer), offset as u64);
    encoder.set_fragment_buffer(DATA_SLOT, Some(buffer), offset as u64);
    encoder.set_vertex_bytes(SIZES_SLOT, 4, &byte_len as *const u32 as *const _);
    encoder.set_fragment_bytes(SIZES_SLOT, 4, &byte_len as *const u32 as *const _);
}

/// Creates the CAMetalLayer that backs a window's view. The renderer drawing
/// into it sets its device and pixel format.
pub fn new_window_layer(transparent: bool) -> metal::MetalLayer {
    let layer = metal::MetalLayer::new();
    // Support direct-to-display rendering if the window is not transparent
    // https://developer.apple.com/documentation/metal/managing-your-game-window-for-metal-in-macos
    layer.set_opaque(!transparent);
    // Double-buffer instead of macOS's default triple-buffered swapchain
    // (saves one full Retina 21+ MB IOSurface per window with zero visual change).
    layer.set_maximum_drawable_count(2);
    // `metal::MetalLayer` is a CAMetalLayer retained by the Metal crate.
    // Reborrow its Objective-C object as the generated objc2 class to keep
    // selector encodings and the autoresizing mask type checked here.
    let layer_object = unsafe { &*(layer.as_ptr() as *const Objc2CAMetalLayer) };
    // GPUI's packed surfaces (including snapshot transitions) are encoded sRGB.
    // Label the layer explicitly so ColorSync converts them on wide-gamut displays.
    let space = core_graphics::color_space::CGColorSpace::create_with_name(unsafe {
        core_graphics::color_space::kCGColorSpaceSRGB
    })
    .expect("sRGB color space");
    // The core-graphics and objc2-core-graphics wrappers retain the same CF type;
    // CAMetalLayer retains the color space before the local wrapper is dropped.
    unsafe { layer_object.setColorspace(Some(&*space.as_ptr().cast())) };
    // Powermove: the layer is asked for a drawable off the main thread
    // (`DrawableSource`) or inside AppKit's own synchronous paints; with the
    // timeout a full pool gives up after a second instead of waiting for ever.
    layer_object.setAllowsNextDrawableTimeout(true);
    layer_object.setNeedsDisplayOnBoundsChange(true);
    layer_object.setAutoresizingMask(
        CAAutoresizingMask::LayerWidthSizable | CAAutoresizingMask::LayerHeightSizable,
    );
    layer
}

pub fn new_renderer(
    context: self::Context,
    _bounds: gpui::Size<f32>,
    transparent: bool,
) -> Result<Renderer> {
    Ok(MetalRenderer::new(context, transparent))
}

pub struct InstanceBufferPool {
    buffer_size: usize,
    buffers: Vec<metal::Buffer>,
}

impl Default for InstanceBufferPool {
    fn default() -> Self {
        Self {
            buffer_size: 2 * 1024 * 1024,
            buffers: Vec::new(),
        }
    }
}

pub(crate) struct InstanceBuffer {
    metal_buffer: metal::Buffer,
    size: usize,
}

impl InstanceBufferPool {
    fn acquire(
        pool: &Mutex<Self>,
        device: &metal::Device,
        unified_memory: bool,
        minimum_size: usize,
    ) -> InstanceBuffer {
        // GPU completions return buffers under this same lock. Never hold
        // it across a Metal allocation or the release of old buffers.
        let (size, buffer, retired) = {
            let mut pool = pool.lock();
            let retired = if minimum_size > pool.buffer_size {
                pool.buffer_size = minimum_size.checked_next_power_of_two().unwrap_or(minimum_size);
                mem::take(&mut pool.buffers)
            } else {
                Vec::new()
            };
            (pool.buffer_size, pool.buffers.pop(), retired)
        };
        drop(retired);
        let buffer = buffer.unwrap_or_else(|| {
            let options = if unified_memory {
                MTLResourceOptions::StorageModeShared
                    // Buffers are write only which can benefit from the combined cache
                    // https://developer.apple.com/documentation/metal/mtlresourceoptions/cpucachemodewritecombined
                    | MTLResourceOptions::CPUCacheModeWriteCombined
            } else {
                MTLResourceOptions::StorageModeManaged
            };

            device.new_buffer(size as u64, options)
        });
        InstanceBuffer {
            metal_buffer: buffer,
            size,
        }
    }

    fn release(pool: &Mutex<Self>, buffer: InstanceBuffer) {
        let mut pool = pool.lock();
        if buffer.size == pool.buffer_size {
            pool.buffers.push(buffer.metal_buffer);
        }
        // The guard drops before any obsolete buffer is freed.
    }
}

pub struct MetalRenderer {
    device: metal::Device,
    layer: Option<metal::MetalLayer>,
    is_apple_gpu: bool,
    is_unified_memory: bool,
    presents_with_transaction: bool,
    display_link_drawable: Option<metal::MetalDrawable>,
    /// A CAMetalDisplayLink owns the layer, which forbids `nextDrawable`: every
    /// drawable then comes from a display-link update. Cleared when the window
    /// releases the link for a synchronous present.
    display_link_bound: bool,
    /// Link updates in a row passed over for a drawable of a previous size.
    stale_updates: u8,
    /// For headless rendering, tracks whether output should be opaque
    opaque: bool,
    command_queue: CommandQueue,
    paths_rasterization_pipeline_state: metal::RenderPipelineState,
    path_sprites_pipeline_state: metal::RenderPipelineState,
    shadows_pipeline_state: metal::RenderPipelineState,
    smoothed_shadows_pipeline_state: metal::RenderPipelineState,
    quads_pipeline_state: metal::RenderPipelineState,
    smoothed_quads_pipeline_state: metal::RenderPipelineState,
    /// Quads and smoothed quads that clear what is under them (P-ERASE-QUAD).
    erasing_quads_pipeline_states: [metal::RenderPipelineState; 2],
    underlines_pipeline_state: metal::RenderPipelineState,
    monochrome_sprites_pipeline_state: metal::RenderPipelineState,
    polychrome_sprites_pipeline_state: metal::RenderPipelineState,
    smoothed_polychrome_sprites_pipeline_state: metal::RenderPipelineState,
    surfaces_pipeline_state: metal::RenderPipelineState,
    // Blur pipelines: downsample (no blend, also used for the final blit), separable gaussian
    // (no blend), and composite (alpha blend into a rounded rect), from shared shader sources.
    blur_downsample_pipeline_state: metal::RenderPipelineState,
    blur_pipeline_state: metal::RenderPipelineState,
    blur_composite_pipeline_state: metal::RenderPipelineState,
    smoothed_blur_composite_pipeline_state: metal::RenderPipelineState,
    sampler: metal::SamplerState,
    #[allow(clippy::arc_with_non_send_sync)]
    instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    sprite_atlas: Arc<MetalAtlas>,
    core_video_texture_cache: core_video::metal_texture_cache::CVMetalTextureCache,
    path_intermediate_texture: Option<metal::Texture>,
    path_intermediate_msaa_texture: Option<metal::Texture>,
    // Powermove P-PACKED-PATHS: compact atlas holding all packed path batches
    // rasterized in one pre-pass before the main render pass begins.
    packed_path_texture: Option<metal::Texture>,
    packed_path_msaa_texture: Option<metal::Texture>,
    packed_path_texture_size: Option<Size<DevicePixels>>,
    pack_paths: bool,
    // Offscreen scene target (the scene is rendered here, then blitted to the drawable, so blur
    // passes can sample already-painted content), the half-res ping/pong blur targets, and a
    // full-res target for content-filter groups.
    scene_color_texture: Option<metal::Texture>,
    backdrop_snapshot_texture: Option<metal::Texture>,
    blur_ping_texture: Option<metal::Texture>,
    blur_pong_texture: Option<metal::Texture>,
    /// Full-resolution offscreen targets a content-filter (`filter`) group renders into before
    /// being filtered and composited back. Targets are pooled by active nesting depth.
    group_textures: Vec<metal::Texture>,
    intermediate_texture_size: Option<Size<DevicePixels>>,
    path_sample_count: u32,
    /// Offscreen render target reused across `render_scene` calls when
    /// rendering headlessly without reading pixels back.
    headless_render_target: Option<metal::Texture>,
    /// Snapshot transitions: the reused full-size target and their event.
    snapshot_target: Option<metal::Texture>,
    snapshot_event: Option<metal::Event>,
    snapshot_value: u64,
    /// When the last scene was encoded (`release_idle_targets`).
    last_draw: Option<std::time::Instant>,
    /// `PM_GPUI_PRESENT_TRACE`: how long the last draw waited for its drawable.
    pub acquire_seconds: f64,
    /// P-LAUNCH-TRACE: whether this window presented a drawable yet.
    presented_once: bool,
    /// Frames presented outside a transaction whose command buffers have not
    /// completed: their drawables reach the layer when they complete, and
    /// one that completes after a later frame's transaction would show its
    /// older picture under hosted views already moved for the later one.
    async_in_flight: Arc<std::sync::atomic::AtomicUsize>,
}

/// A link holds at most this many drawables of a previous size after a
/// resize (its frame latency); past that, draw into what it gives.
const STALE_UPDATES: u8 = 3;

/// What a CAMetalDisplayLink's update offers a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkDrawable {
    /// A drawable of the layer's size (or no link: the layer is asked).
    Ready,
    /// None, or one of the size before a resize: the next update's may fit.
    Wait,
    /// Several in a row had another size: the link is not catching up.
    Stale,
}

/// Drawables taken from a layer off the main thread, for frames that must
/// present with a Core Animation transaction (a `CAMetalDisplayLink`'s
/// drawables are shown at the link's time, not the transaction's).
/// `nextDrawable` waits while the layer's three drawables are in use; that
/// wait happens on this source's thread, and the main thread only ever
/// takes one that has already arrived.
///
/// The layer must not be asked while a `CAMetalDisplayLink` owns it (Core
/// Animation raises): ask only after the link is invalidated, and make a new
/// link only once [`DrawableSource::idle`].
pub struct DrawableSource {
    requests: std::sync::mpsc::Sender<()>,
    arrivals: std::sync::mpsc::Receiver<Option<metal::MetalDrawable>>,
    asked: bool,
    held: Option<metal::MetalDrawable>,
}
impl DrawableSource {
    pub fn new(layer: metal::MetalLayer) -> Self {
        let (requests, asked) = std::sync::mpsc::channel::<()>();
        let (arrived, arrivals) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("gpui-drawable".into())
            .spawn(move || {
                // The frame it serves is on the screen's clock.
                unsafe extern "C" {
                    fn pthread_set_qos_class_self_np(class: u32, priority: i32) -> i32;
                }
                const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
                unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
                for () in asked {
                    let drawable = objc2::rc::autoreleasepool(|_| {
                        layer.next_drawable().map(|drawable| drawable.to_owned())
                    });
                    if arrived.send(drawable).is_err() {
                        break;
                    }
                }
            });
        if let Err(error) = spawned {
            log::error!("no thread for drawables: {error}");
        }
        Self {
            requests,
            arrivals,
            asked: false,
            held: None,
        }
    }
    fn collect(&mut self) {
        if self.asked
            && let Ok(drawable) = self.arrivals.try_recv()
        {
            self.asked = false;
            // `None`: the layer gave none within its timeout.
            self.held = drawable;
        }
    }
    /// Asks the layer for a drawable unless one is held or on its way.
    pub fn request(&mut self) {
        self.collect();
        if self.held.is_none() && !self.asked {
            self.asked = self.requests.send(()).is_ok();
        }
    }
    /// A drawable of this size if one has arrived; never waits. One of
    /// another size goes back to the layer and a new one is asked for.
    pub fn take(&mut self, size: (u64, u64)) -> Option<metal::MetalDrawable> {
        self.collect();
        let drawable = self.held.take().filter(|drawable| {
            let texture = drawable.texture();
            (texture.width(), texture.height()) == size
        });
        if drawable.is_none() {
            self.request();
        }
        drawable
    }
    /// Nothing is on its way from the layer.
    pub fn idle(&mut self) -> bool {
        self.collect();
        !self.asked
    }
    /// Gives a held drawable back to the layer, unshown.
    pub fn release(&mut self) {
        self.collect();
        self.held = None;
    }
    /// The layer's size changed: what is held is of the old size, so one of
    /// the new size is asked for now and is there when the frame is drawn.
    pub fn resized(&mut self) {
        self.release();
        self.request();
    }
}

/// A frame encoded into its drawable, not yet committed or presented
/// ([`MetalRenderer::prepare`], [`MetalRenderer::submit`]).
pub struct PreparedFrame {
    drawable: metal::MetalDrawable,
    command_buffer: metal::CommandBuffer,
    from_link: bool,
}

// One drawable can still be on screen. Leave the scene pending when
// unfinished frames already account for the rest of the layer's pool.
fn drawable_pool_busy(in_flight: usize, capacity: u64) -> bool {
    in_flight > 0 && in_flight as u64 >= capacity.saturating_sub(1)
}

/// How a prepared frame reaches the layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentMode {
    /// Committed, scheduled, then presented inside the current transaction.
    Transaction,
    /// A CAMetalDisplayLink's drawable: presented right after the commit.
    Link,
    /// Presented by its command buffer once scheduled.
    Queued,
}

/// Whether a supplied drawable is a CAMetalDisplayLink's: only while a link
/// owns the layer (`link_bound`). A direct window's drawables are supplied
/// too, but the layer gave them.
pub fn supplied_from_link(supplied: bool, link_bound: bool) -> bool {
    supplied && link_bound
}

/// The present for a frame: with the transaction when it moves hosted views,
/// at its link's update when a CAMetalDisplayLink supplied its drawable, and
/// otherwise queued on its commands (a drawable the layer gave must never be
/// presented before its rendering is scheduled).
pub fn present_mode(with_transaction: bool, from_link: bool) -> PresentMode {
    if with_transaction {
        PresentMode::Transaction
    } else if from_link {
        PresentMode::Link
    } else {
        PresentMode::Queued
    }
}

/// Process-wide cache of compiled GPUI Metal render pipelines keyed by
/// `MTLDevice::registry_id()`, avoiding recompiling 15 MSL pipelines on every
/// window, popover, sheet, or tooltip.
#[derive(Clone)]
struct CachedMetalPipelines {
    paths_rasterization_pipeline_state: metal::RenderPipelineState,
    path_sprites_pipeline_state: metal::RenderPipelineState,
    shadows_pipeline_state: metal::RenderPipelineState,
    smoothed_shadows_pipeline_state: metal::RenderPipelineState,
    quads_pipeline_state: metal::RenderPipelineState,
    smoothed_quads_pipeline_state: metal::RenderPipelineState,
    /// Quads and smoothed quads that clear what is under them (P-ERASE-QUAD).
    erasing_quads_pipeline_states: [metal::RenderPipelineState; 2],
    underlines_pipeline_state: metal::RenderPipelineState,
    monochrome_sprites_pipeline_state: metal::RenderPipelineState,
    polychrome_sprites_pipeline_state: metal::RenderPipelineState,
    smoothed_polychrome_sprites_pipeline_state: metal::RenderPipelineState,
    surfaces_pipeline_state: metal::RenderPipelineState,
    blur_downsample_pipeline_state: metal::RenderPipelineState,
    blur_pipeline_state: metal::RenderPipelineState,
    blur_composite_pipeline_state: metal::RenderPipelineState,
    smoothed_blur_composite_pipeline_state: metal::RenderPipelineState,
    sampler: metal::SamplerState,
}

// SAFETY: `MTLRenderPipelineState` and `MTLSamplerState` are immutable,
// thread-safe Metal objects created on a specific `MTLDevice` and reused
// read-only across renderers sharing that device.
unsafe impl Send for CachedMetalPipelines {}
unsafe impl Sync for CachedMetalPipelines {}

fn cached_metal_pipelines(device: &metal::Device) -> CachedMetalPipelines {
    static CACHE: OnceLock<Mutex<HashMap<u64, CachedMetalPipelines>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = device.registry_id();
    if let Some(existing) = cache.lock().get(&key) {
        return existing.clone();
    }

    // Compile the Naga-generated MSL with the device's runtime compiler, deduplicating
    // per source so each module compiles exactly once.
    let mut libraries: Vec<(&'static str, metal::Library)> = Vec::new();
    let mut library_for = |source: &'static str| -> metal::Library {
        if let Some((_, library)) = libraries
            .iter()
            .find(|(registered, _)| *registered == source)
        {
            return library.clone();
        }
        let library = device
            .new_library_with_source(source, &metal::CompileOptions::new())
            .unwrap_or_else(|error| panic!("error building metal library: {error}"));
        libraries.push((source, library.clone()));
        library
    };

    let mut pipeline = |label: &str| -> (&'static NativeShader, metal::Library) {
        let shader = native_shader(label);
        (shader, library_for(shader.msl))
    };

    let (path_rasterization_shader, path_rasterization_library) =
        pipeline("path_rasterization");
    let paths_rasterization_pipeline_state = build_path_rasterization_pipeline_state(
        device,
        &path_rasterization_library,
        path_rasterization_shader,
        MTLPixelFormat::BGRA8Unorm,
        PATH_SAMPLE_COUNT,
    );
    let (paths_shader, paths_library) = pipeline("paths");
    let path_sprites_pipeline_state = build_path_sprite_pipeline_state(
        device,
        &paths_library,
        paths_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (shadows_shader, shadows_library) = pipeline("shadows");
    let shadows_pipeline_state = build_pipeline_state(
        device,
        &shadows_library,
        shadows_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (smoothed_shadows_shader, smoothed_shadows_library) = pipeline("smoothed_shadows");
    let smoothed_shadows_pipeline_state = build_pipeline_state(
        device,
        &smoothed_shadows_library,
        smoothed_shadows_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (quads_shader, quads_library) = pipeline("quads");
    let quads_pipeline_state = build_pipeline_state(
        device,
        &quads_library,
        quads_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (smoothed_quads_shader, smoothed_quads_library) = pipeline("smoothed_quads");
    let smoothed_quads_pipeline_state = build_pipeline_state(
        device,
        &smoothed_quads_library,
        smoothed_quads_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let erasing_quads_pipeline_states = [
        (&quads_library, quads_shader),
        (&smoothed_quads_library, smoothed_quads_shader),
    ]
    .map(|(library, shader)| {
        build_erasing_pipeline_state(device, library, shader, MTLPixelFormat::BGRA8Unorm)
    });
    let (underlines_shader, underlines_library) = pipeline("underlines");
    let underlines_pipeline_state = build_pipeline_state(
        device,
        &underlines_library,
        underlines_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (monochrome_shader, monochrome_library) = pipeline("monochrome_sprites");
    let monochrome_sprites_pipeline_state = build_pipeline_state(
        device,
        &monochrome_library,
        monochrome_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (polychrome_shader, polychrome_library) = pipeline("polychrome_sprites");
    let polychrome_sprites_pipeline_state = build_pipeline_state(
        device,
        &polychrome_library,
        polychrome_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (smoothed_polychrome_shader, smoothed_polychrome_library) =
        pipeline("smoothed_polychrome_sprites");
    let smoothed_polychrome_sprites_pipeline_state = build_pipeline_state(
        device,
        &smoothed_polychrome_library,
        smoothed_polychrome_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (surfaces_shader, surfaces_library) = pipeline("surfaces");
    let surfaces_pipeline_state = build_path_sprite_pipeline_state(
        device,
        &surfaces_library,
        surfaces_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (blur_downsample_shader, blur_downsample_library) = pipeline("blur_downsample");
    let blur_downsample_pipeline_state = build_blur_pipeline_state(
        device,
        &blur_downsample_library,
        blur_downsample_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (blur_shader, blur_library) = pipeline("blur");
    let blur_pipeline_state = build_blur_pipeline_state(
        device,
        &blur_library,
        blur_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    // Premultiplied blend (One / OneMinusSourceAlpha) — the composite outputs a premultiplied
    // blurred sample; straight-alpha blending would darken the faded edges.
    let (blur_composite_shader, blur_composite_library) = pipeline("blur_composite");
    let blur_composite_pipeline_state = build_path_sprite_pipeline_state(
        device,
        &blur_composite_library,
        blur_composite_shader,
        MTLPixelFormat::BGRA8Unorm,
    );
    let (smoothed_blur_composite_shader, smoothed_blur_composite_library) =
        pipeline("smoothed_blur_composite");
    let smoothed_blur_composite_pipeline_state = build_path_sprite_pipeline_state(
        device,
        &smoothed_blur_composite_library,
        smoothed_blur_composite_shader,
        MTLPixelFormat::BGRA8Unorm,
    );

    let sampler_descriptor = SamplerDescriptor::new();
    sampler_descriptor.set_min_filter(metal::MTLSamplerMinMagFilter::Linear);
    sampler_descriptor.set_mag_filter(metal::MTLSamplerMinMagFilter::Linear);
    let sampler = device.new_sampler(&sampler_descriptor);

    let built = CachedMetalPipelines {
        paths_rasterization_pipeline_state,
        path_sprites_pipeline_state,
        shadows_pipeline_state,
        smoothed_shadows_pipeline_state,
        quads_pipeline_state,
        smoothed_quads_pipeline_state,
        erasing_quads_pipeline_states,
        underlines_pipeline_state,
        monochrome_sprites_pipeline_state,
        polychrome_sprites_pipeline_state,
        smoothed_polychrome_sprites_pipeline_state,
        surfaces_pipeline_state,
        blur_downsample_pipeline_state,
        blur_pipeline_state,
        blur_composite_pipeline_state,
        smoothed_blur_composite_pipeline_state,
        sampler,
    };
    cache.lock().entry(key).or_insert(built).clone()
}

impl MetalRenderer {
    /// Creates a new MetalRenderer with a CAMetalLayer for window-based rendering.
    pub fn new(instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>, transparent: bool) -> Self {
        Self::new_with_device(instance_buffer_pool, transparent, Self::create_device())
    }

    /// Use the engine-owned device, retaining it for the renderer lifetime.
    pub fn new_with_device(
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
        transparent: bool,
        device: metal::Device,
    ) -> Self {
        let layer = new_window_layer(transparent);
        layer.set_device(&device);
        layer.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
        // Powermove P-120 (PM-310): the shortest queue the system allows, and
        // each drawable goes to the compositor when it is ready rather than
        // queued for a vsync. With display sync, a window presenting every
        // refresh queues about four (34 ms from draw to glass at 120 Hz on a
        // bare layer, 17 ms without); measured in Powermove, scrolling went
        // from 35-42 to 27-29 ms input to screen, as evenly paced, and
        // playback holds its 24 fps without tearing. Frames stay driven by the
        // display link alone: drawing on input as well paced unevenly.
        // `PM_GPUI_DISPLAY_SYNC=1` keeps the vsync queue; `PM_GPUI_DRAWABLES=3`
        // the third drawable.
        let drawables = std::env::var("PM_GPUI_DRAWABLES")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| (2..=3).contains(v))
            .unwrap_or(2);
        layer.set_maximum_drawable_count(drawables);
        let sync = std::env::var_os("PM_GPUI_DISPLAY_SYNC").is_some_and(|v| v == "1");
        layer.set_display_sync_enabled(sync);
        // Allow texture reading for visual tests (captures screenshots without ScreenCaptureKit)
        layer.set_framebuffer_only(false);

        Self::new_internal(device, Some(layer), !transparent, instance_buffer_pool)
    }

    /// Creates a new headless MetalRenderer for offscreen rendering without a window.
    ///
    /// This renderer can render scenes to images without requiring a CAMetalLayer,
    /// window, or AppKit. Use `render_scene_to_image()` to render scenes.
    pub fn new_headless(instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>) -> Self {
        Self::new_headless_with_device(instance_buffer_pool, Self::create_device())
    }

    /// Offscreen capture on the same device as the engine.
    pub fn new_headless_with_device(
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
        device: metal::Device,
    ) -> Self {
        Self::new_internal(device, None, true, instance_buffer_pool)
    }

    fn create_device() -> metal::Device {
        // Prefer low‐power integrated GPUs on Intel Mac. On Apple
        // Silicon, there is only ever one GPU, so this is equivalent to
        // `metal::Device::system_default()`.
        if let Some(d) = metal::Device::all()
            .into_iter()
            .min_by_key(|d| (d.is_removable(), !d.is_low_power()))
        {
            d
        } else {
            // For some reason `all()` can return an empty list, see https://github.com/zed-industries/zed/issues/37689
            // In that case, we fall back to the system default device.
            log::error!(
                "Unable to enumerate Metal devices; attempting to use system default device"
            );
            metal::Device::system_default().unwrap_or_else(|| {
                log::error!("unable to access a compatible graphics device");
                std::process::exit(1);
            })
        }
    }

    fn new_internal(
        device: metal::Device,
        layer: Option<metal::MetalLayer>,
        opaque: bool,
        instance_buffer_pool: Arc<Mutex<InstanceBufferPool>>,
    ) -> Self {
        // Shared memory can be used only if CPU and GPU share the same memory space.
        // https://developer.apple.com/documentation/metal/setting-resource-storage-modes
        let is_unified_memory = device.has_unified_memory();
        // Apple GPU families support memoryless textures, which can significantly reduce
        // memory usage by keeping render targets in on-chip tile memory instead of
        // allocating backing store in system memory.
        // https://developer.apple.com/documentation/metal/mtlgpufamily
        let is_apple_gpu = device.supports_family(MTLGPUFamily::Apple1);

        let CachedMetalPipelines {
            paths_rasterization_pipeline_state,
            path_sprites_pipeline_state,
            shadows_pipeline_state,
            smoothed_shadows_pipeline_state,
            quads_pipeline_state,
            smoothed_quads_pipeline_state,
            erasing_quads_pipeline_states,
            underlines_pipeline_state,
            monochrome_sprites_pipeline_state,
            polychrome_sprites_pipeline_state,
            smoothed_polychrome_sprites_pipeline_state,
            surfaces_pipeline_state,
            blur_downsample_pipeline_state,
            blur_pipeline_state,
            blur_composite_pipeline_state,
            smoothed_blur_composite_pipeline_state,
            sampler,
        } = cached_metal_pipelines(&device);

        let command_queue = device.new_command_queue();
        let sprite_atlas = Arc::new(MetalAtlas::new(device.clone(), is_apple_gpu));
        let core_video_texture_cache =
            CVMetalTextureCache::new(None, device.clone(), None).unwrap();

        Self {
            device,
            layer,
            presents_with_transaction: false,
            display_link_drawable: None,
            display_link_bound: false,
            stale_updates: 0,
            is_apple_gpu,
            is_unified_memory,
            opaque,
            command_queue,
            paths_rasterization_pipeline_state,
            path_sprites_pipeline_state,
            shadows_pipeline_state,
            smoothed_shadows_pipeline_state,
            quads_pipeline_state,
            smoothed_quads_pipeline_state,
            erasing_quads_pipeline_states,
            underlines_pipeline_state,
            monochrome_sprites_pipeline_state,
            polychrome_sprites_pipeline_state,
            smoothed_polychrome_sprites_pipeline_state,
            surfaces_pipeline_state,
            blur_downsample_pipeline_state,
            blur_pipeline_state,
            blur_composite_pipeline_state,
            smoothed_blur_composite_pipeline_state,
            sampler,
            instance_buffer_pool,
            sprite_atlas,
            core_video_texture_cache,
            path_intermediate_texture: None,
            path_intermediate_msaa_texture: None,
            packed_path_texture: None,
            packed_path_msaa_texture: None,
            packed_path_texture_size: None,
            pack_paths: std::env::var_os("PM_PACKED_PATHS").is_none_or(|v| v != "0"),
            scene_color_texture: None,
            backdrop_snapshot_texture: None,
            blur_ping_texture: None,
            blur_pong_texture: None,
            group_textures: Vec::new(),
            intermediate_texture_size: None,
            path_sample_count: PATH_SAMPLE_COUNT,
            headless_render_target: None,
            snapshot_target: None,
            snapshot_event: None,
            snapshot_value: 0,
            last_draw: None,
            acquire_seconds: 0.,
            async_in_flight: Default::default(),
            presented_once: false,
        }
    }

    pub fn layer(&self) -> Option<&metal::MetalLayerRef> {
        self.layer.as_ref().map(|l| l.as_ref())
    }

    pub fn layer_ptr(&self) -> *mut CAMetalLayer {
        self.layer
            .as_ref()
            .map(|l| l.as_ptr())
            .unwrap_or(ptr::null_mut())
    }

    pub fn sprite_atlas(&self) -> &Arc<MetalAtlas> {
        &self.sprite_atlas
    }

    pub fn set_presents_with_transaction(&mut self, presents_with_transaction: bool) {
        self.presents_with_transaction = presents_with_transaction;
        if let Some(layer) = &self.layer {
            layer.set_presents_with_transaction(presents_with_transaction);
        }
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        if let Some(layer) = &self.layer {
            layer.set_drawable_size(CGSize::new(size.width.0 as f64, size.height.0 as f64));
        }
        self.update_intermediate_texture_size(size);
    }

    fn update_intermediate_texture_size(&mut self, size: Size<DevicePixels>) {
        if self.intermediate_texture_size == Some(size) {
            return;
        }
        self.path_intermediate_texture = None;
        self.path_intermediate_msaa_texture = None;
        self.scene_color_texture = None;
        self.backdrop_snapshot_texture = None;
        self.blur_ping_texture = None;
        self.blur_pong_texture = None;
        self.group_textures.clear();
        self.intermediate_texture_size = (size.width.0 > 0 && size.height.0 > 0).then_some(size);
    }

    /// A window that has not drawn for `idle` gives back its full-window
    /// intermediates (path, scene colour, backdrop, blur and group targets,
    /// about 20 MB each on a 2880×1800 window). The next draw makes the ones
    /// its scene needs. Submitted command buffers retain their textures until
    /// complete. True when something was released.
    pub fn release_idle_targets(&mut self, idle: std::time::Duration) -> bool {
        if self.last_draw.is_none_or(|at| at.elapsed() < idle) {
            return false;
        }
        let held_buffers = {
            let mut pool = self.instance_buffer_pool.lock();
            let had = !pool.buffers.is_empty();
            pool.buffers.clear();
            pool.buffers.shrink_to_fit();
            had
        };
        let held = held_buffers
            || self.path_intermediate_texture.is_some()
            || self.packed_path_texture.is_some()
            || self.scene_color_texture.is_some()
            || self.backdrop_snapshot_texture.is_some()
            || self.blur_ping_texture.is_some()
            || self.snapshot_target.is_some()
            || self.headless_render_target.is_some()
            || !self.group_textures.is_empty();
        self.path_intermediate_texture = None;
        self.path_intermediate_msaa_texture = None;
        self.packed_path_texture = None;
        self.packed_path_msaa_texture = None;
        self.packed_path_texture_size = None;
        self.scene_color_texture = None;
        self.backdrop_snapshot_texture = None;
        self.blur_ping_texture = None;
        self.blur_pong_texture = None;
        self.snapshot_target = None;
        self.headless_render_target = None;
        self.group_textures.clear();
        self.group_textures.shrink_to_fit();
        self.core_video_texture_cache.flush(0);
        held
    }

    fn prepare_intermediate_textures(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
        packed_paths: &PackedPathsPlan,
    ) {
        self.update_intermediate_texture_size(size);
        let Some(size) = self.intermediate_texture_size else {
            return;
        };
        let requirements = scene.render_plan().requirements();
        // A simpler scene must give back the previous scene's full-window
        // targets. Submitted command buffers retain textures until complete.
        if !requirements.uses_path_target || !packed_paths.has_fallback {
            self.path_intermediate_texture = None;
            self.path_intermediate_msaa_texture = None;
        }
        if !packed_paths.has_packed() {
            self.packed_path_texture = None;
            self.packed_path_msaa_texture = None;
            self.packed_path_texture_size = None;
        }
        if !requirements.uses_offscreen_target {
            self.scene_color_texture = None;
        }
        if !requirements.uses_blur_target {
            self.blur_ping_texture = None;
            self.blur_pong_texture = None;
        }
        if requirements.backdrop_filter_count == 0 || requirements.isolated_target_count == 0 {
            self.backdrop_snapshot_texture = None;
        }
        self.group_textures.truncate(requirements.isolated_target_count);
        let full_w = size.width.0 as u64;
        let full_h = size.height.0 as u64;

        let make_color_texture = |width: u64, height: u64| {
            let descriptor = metal::TextureDescriptor::new();
            descriptor.set_width(width.max(1));
            descriptor.set_height(height.max(1));
            descriptor.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
            descriptor.set_storage_mode(metal::MTLStorageMode::Private);
            descriptor.set_usage(
                metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead,
            );
            self.device.new_texture(&descriptor)
        };

        let make_msaa_pair = |width: u64, height: u64| {
            let texture_descriptor = metal::TextureDescriptor::new();
            texture_descriptor.set_width(width.max(1));
            texture_descriptor.set_height(height.max(1));
            texture_descriptor.set_pixel_format(metal::MTLPixelFormat::BGRA8Unorm);
            texture_descriptor.set_storage_mode(metal::MTLStorageMode::Private);
            texture_descriptor.set_usage(
                metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead,
            );
            let resolved = self.device.new_texture(&texture_descriptor);

            // Storage mode guidance:
            // https://developer.apple.com/documentation/metal/choosing-a-resource-storage-mode-for-apple-gpus
            // Rendering MSAA textures are done in a single pass, so we can use memory-less storage on Apple Silicon
            let msaa = if self.path_sample_count > 1 {
                let storage_mode = if self.is_apple_gpu {
                    metal::MTLStorageMode::Memoryless
                } else {
                    metal::MTLStorageMode::Private
                };
                let msaa_descriptor = texture_descriptor;
                msaa_descriptor.set_texture_type(metal::MTLTextureType::D2Multisample);
                msaa_descriptor.set_storage_mode(storage_mode);
                msaa_descriptor.set_sample_count(self.path_sample_count as _);
                Some(self.device.new_texture(&msaa_descriptor))
            } else {
                None
            };
            (resolved, msaa)
        };

        if packed_paths.has_packed() {
            let needed = packed_paths.needed_size;
            let target = Size {
                width: DevicePixels(pack_bucket(needed.width.0)),
                height: DevicePixels(pack_bucket(needed.height.0)),
            };
            let keep = self.packed_path_texture_size.is_some_and(|cur| {
                let cur_area = i64::from(cur.width.0) * i64::from(cur.height.0);
                let target_area = i64::from(target.width.0) * i64::from(target.height.0);
                cur.width >= needed.width
                    && cur.height >= needed.height
                    && cur_area <= target_area * 4
            });
            if !keep || self.packed_path_texture.is_none() {
                let (resolved, msaa) =
                    make_msaa_pair(target.width.0 as u64, target.height.0 as u64);
                self.packed_path_texture = Some(resolved);
                self.packed_path_msaa_texture = msaa;
                self.packed_path_texture_size = Some(target);
            }
        }

        if requirements.uses_path_target
            && packed_paths.has_fallback
            && self.path_intermediate_texture.is_none()
        {
            let (resolved, msaa) = make_msaa_pair(full_w, full_h);
            self.path_intermediate_texture = Some(resolved);
            self.path_intermediate_msaa_texture = msaa;
        }

        if requirements.uses_offscreen_target {
            self.scene_color_texture
                .get_or_insert_with(|| make_color_texture(full_w, full_h));
        }

        if requirements.uses_blur_target {
            let blur_width = u64::from(downsampled_dimension(full_w as u32));
            let blur_height = u64::from(downsampled_dimension(full_h as u32));
            self.blur_ping_texture
                .get_or_insert_with(|| make_color_texture(blur_width, blur_height));
            self.blur_pong_texture
                .get_or_insert_with(|| make_color_texture(blur_width, blur_height));
        }

        if requirements.backdrop_filter_count > 0 && requirements.isolated_target_count > 0 {
            self.backdrop_snapshot_texture
                .get_or_insert_with(|| make_color_texture(full_w, full_h));
        }

        while self.group_textures.len() < requirements.isolated_target_count {
            self.group_textures.push(make_color_texture(full_w, full_h));
        }
    }

    pub fn update_transparency(&mut self, transparent: bool) {
        self.opaque = !transparent;
        if let Some(layer) = &self.layer {
            layer.set_opaque(!transparent);
        }
    }

    pub fn destroy(&self) {
        // nothing to do
    }

    /// A CAMetalDisplayLink update lends one available drawable for this callback.
    /// Clear it after the callback even if GPUI did not need to paint.
    pub fn set_display_link_drawable(&mut self, drawable: Option<metal::MetalDrawable>) {
        self.display_link_drawable = drawable;
    }

    /// Whether a CAMetalDisplayLink currently owns this layer.
    pub fn set_display_link_bound(&mut self, bound: bool) {
        self.display_link_bound = bound;
    }

    /// Whether a CAMetalDisplayLink currently owns this layer.
    pub fn display_link_bound(&self) -> bool {
        self.display_link_bound
    }

    /// The layer's drawable size in device pixels.
    pub fn drawable_size(&self) -> (u64, u64) {
        self.layer.as_ref().map_or((0, 0), |layer| {
            let size = layer.drawable_size();
            (size.width.ceil() as u64, size.height.ceil() as u64)
        })
    }

    /// Whether the supplied drawable has the layer's size.
    fn supplied_fits(&self) -> bool {
        self.display_link_drawable.as_ref().is_none_or(|drawable| {
            let texture = drawable.texture();
            (texture.width(), texture.height()) == self.drawable_size()
        })
    }

    /// What `draw` would reach. A scene is never drawn into a drawable of
    /// another size (it shows stretched and cut): the update or two after a
    /// resize whose drawable still has the previous size are passed over
    /// (`Wait`: the caller leaves the frame, hosted views included, to the
    /// next update), and after [`STALE_UPDATES`] of them in a row the answer
    /// is `Stale`, for the caller to take drawables from the layer instead.
    /// Without a link's drawable while a link owns the layer there is
    /// nothing to draw into (`Wait`); without a link the layer is asked.
    pub fn drawable_ready(&mut self) -> LinkDrawable {
        if self.layer.is_none() {
            return LinkDrawable::Wait;
        }
        if self.display_link_drawable.is_none() {
            return if self.display_link_bound {
                LinkDrawable::Wait
            } else {
                LinkDrawable::Ready
            };
        }
        if self.supplied_fits() {
            self.stale_updates = 0;
            return LinkDrawable::Ready;
        }
        self.display_link_drawable = None;
        self.stale_updates = self.stale_updates.saturating_add(1);
        if self.stale_updates > STALE_UPDATES {
            self.stale_updates = 0;
            LinkDrawable::Stale
        } else {
            LinkDrawable::Wait
        }
    }

    /// Whether the scene reached a drawable. While a CAMetalDisplayLink owns
    /// the layer, a draw outside its update has none, and asking the layer for
    /// one raises `CAMetalLayerInvalidOperation` (aborting the app): the caller
    /// paints on the link's next update instead. Synchronous presents release
    /// the link first, so they may ask.
    /// Draws `scene` and presents it, with the transaction when
    /// [`Self::set_presents_with_transaction`] asked for it. False when no
    /// frame could be prepared (see [`Self::prepare`]).
    pub fn draw(&mut self, scene: &Scene) -> bool {
        match self.prepare(scene) {
            Some(frame) => {
                let with_transaction = self.presents_with_transaction;
                self.submit(frame, with_transaction);
                true
            }
            None => false,
        }
    }

    /// Acquires a drawable of the layer's size and encodes `scene` into it,
    /// committing and presenting nothing (Powermove P-SLOT-REGION: hosted
    /// views are published only once their frame is sure to present).
    /// `None` when there is no drawable or encoding failed: nothing was shown
    /// and nothing needs undoing.
    pub fn prepare(&mut self, scene: &Scene) -> Option<PreparedFrame> {
        // The frame's work ends here, before any wait for a drawable.
        crate::feel::observed_frame();
        let layer = match &self.layer {
            Some(l) => l.clone(),
            None => {
                log::error!(
                    "draw() called on headless renderer - use render_scene_to_image() instead"
                );
                return None;
            }
        };
        let viewport_size = layer.drawable_size();
        let viewport_size: Size<DevicePixels> = size(
            (viewport_size.width.ceil() as i32).into(),
            (viewport_size.height.ceil() as i32).into(),
        );
        // Never into a drawable of another size, whoever supplied it.
        if !self.supplied_fits() {
            self.display_link_drawable = None;
            return None;
        }
        let supplied = self.display_link_drawable.take();
        if supplied.is_none() && self.display_link_bound {
            return None;
        }
        // Only a CAMetalDisplayLink's drawable is presented at its update
        // (before its deadline, without a scheduled wait); one the layer gave
        // (directly or through `DrawableSource`) is queued on its commands.
        let from_link = supplied_from_link(supplied.is_some(), self.display_link_bound);
        let asked = present_trace().then(std::time::Instant::now);
        let drawable = if let Some(drawable) = measure_native("GPUI drawable", || {
            supplied.as_deref().or_else(|| layer.next_drawable())
        }) {
            self.acquire_seconds = asked.map_or(0., |at| at.elapsed().as_secs_f64());
            drawable.to_owned()
        } else {
            log::error!(
                "failed to retrieve next drawable, drawable size: {:?}",
                viewport_size
            );
            return None;
        };
        let drawable_ref: &metal::MetalDrawableRef = &drawable;

        // A display-link update can carry the previous size during live resize.
        // Encode against the supplied texture, not the layer's next requested size.
        let viewport_size = size(
            DevicePixels(drawable_ref.texture().width() as i32),
            DevicePixels(drawable_ref.texture().height() as i32),
        );
        // Powermove P-120: opt-in timestamps of the actual GPUI drawable, not a sibling viewer.
        if std::env::var_os("PM_FRAME_PACING").is_some() {
            let handler = ConcreteBlock::new(|d: &metal::DrawableRef| {
                println!("PM_GPUI_PRESENT {:.9}", d.presented_time());
            })
            .copy();
            drawable_ref.add_presented_handler(&handler);
        }
        if crate::launch::enabled() {
            let labels = crate::launch::take_armed(!std::mem::replace(&mut self.presented_once, true));
            if !labels.is_empty() {
                let handler = ConcreteBlock::new(move |d: &metal::DrawableRef| {
                    crate::launch::presented(&labels, d.presented_time());
                })
                .copy();
                drawable_ref.add_presented_handler(&handler);
            }
        }
        let mut instance_buffer = self.acquire_instance_buffer(scene);
        let command_buffer = match measure_native("GPUI encode", || {
            self.draw_primitives(scene, &mut instance_buffer, drawable_ref, viewport_size)
        }) {
            Ok(command_buffer) => command_buffer,
            Err(error) => {
                log::error!("failed to render pre-sized scene: {error}");
                return None;
            }
        };
        self.release_instance_buffer_when_complete(&command_buffer, instance_buffer);
        Some(PreparedFrame {
            drawable,
            command_buffer,
            from_link,
        })
    }

    /// Commits a prepared frame and presents it: inside the current
    /// transaction (`with_transaction`, after its commands are scheduled),
    /// at a CAMetalDisplayLink's update, or queued on its commands.
    pub fn submit(&mut self, frame: PreparedFrame, with_transaction: bool) {
        self.set_presents_with_transaction(with_transaction);
        let PreparedFrame {
            drawable,
            command_buffer,
            from_link,
        } = frame;
        let mode = present_mode(with_transaction, from_link);
        if let Some((input, kind)) = crate::feel::take() {
            let draw = crate::feel::now();
            let target = crate::feel::target();
            let frame = crate::feel::frame_start();
            let path = match mode {
                PresentMode::Transaction => "transaction",
                PresentMode::Link => "link",
                PresentMode::Queued => "queued",
            };
            let handler = ConcreteBlock::new(move |d: &metal::DrawableRef| {
                crate::feel::write(&format!(
                    r#"{{"ui":"{kind}","path":"{path}","input":{input:.6},"frame":{frame:.6},"draw":{draw:.6},"target":{target:.6},"presented":{:.6}}}"#,
                    d.presented_time()
                ));
            })
            .copy();
            drawable.add_presented_handler(&handler);
        }
        match mode {
            PresentMode::Transaction => {
                command_buffer.commit();
                measure_native("GPUI scheduled", || command_buffer.wait_until_scheduled());
                drawable.present();
            }
            PresentMode::Link => {
                // CAMetalDisplayLink requires present() before targetTimestamp.
                // Queuing present on the buffer defers that call until scheduling,
                // which can miss the CPU deadline after timely encoding.
                // Its update tracks the committed rendering; no scheduled wait is needed.
                self.track_async(&command_buffer);
                command_buffer.commit();
                drawable.present();
            }
            PresentMode::Queued => {
                self.track_async(&command_buffer);
                command_buffer.present_drawable(&drawable);
                command_buffer.commit();
            }
        }
    }

    /// Counts a frame presented outside a transaction until its command
    /// buffer completes ([`Self::async_presents_in_flight`]).
    fn track_async(&self, command_buffer: &metal::CommandBufferRef) {
        use std::sync::atomic::Ordering;
        self.async_in_flight.fetch_add(1, Ordering::AcqRel);
        let count = self.async_in_flight.clone();
        let block = ConcreteBlock::new(move |_| {
            count.fetch_sub(1, Ordering::AcqRel);
        });
        command_buffer.add_completed_handler(&block.copy());
    }

    /// Whether a frame presented outside a transaction has not completed yet
    /// (P-SLOT-REGION: a frame that moves hosted views waits for it).
    pub fn async_presents_in_flight(&self) -> bool {
        self.async_in_flight.load(std::sync::atomic::Ordering::Acquire) > 0
    }

    /// Avoid waiting in nextDrawable on the main thread. A supplied
    /// drawable needs no pool slot, even with earlier frames in flight.
    pub fn drawable_pool_busy(&self) -> bool {
        let pending = self.async_in_flight.load(std::sync::atomic::Ordering::Acquire);
        pending > 0
            && !self.display_link_bound
            && self.display_link_drawable.is_none()
            && self.layer.as_ref().is_some_and(|layer| {
                drawable_pool_busy(pending, layer.maximum_drawable_count())
            })
    }

    /// Renders the scene to a texture and returns the pixel data as an RGBA image.
    /// This does not present the frame to screen - useful for visual testing
    /// where we want to capture what would be rendered without displaying it.
    ///
    /// Note: This requires a layer-backed renderer. For headless rendering,
    /// use `render_scene_to_image()` instead.
    pub fn render_to_image(&mut self, scene: &Scene) -> Result<RgbaImage> {
        objc2::rc::autoreleasepool(|_| {
            let layer = self.layer.clone().ok_or_else(|| {
                anyhow::anyhow!("render_to_image requires a layer-backed renderer")
            })?;
            let viewport_size = layer.drawable_size();
            let viewport_size: Size<DevicePixels> = size(
                (viewport_size.width.ceil() as i32).into(),
                (viewport_size.height.ceil() as i32).into(),
            );
            // Render offscreen so captures never steal a CAMetalLayer drawable,
            // race with display-link/direct presentation, or skip discrete-GPU sync.
            self.render_scene_to_image(scene, viewport_size)
        })
    }

    /// Renders a scene to an image without requiring a window or CAMetalLayer.
    ///
    /// This is the primary method for headless rendering. It creates an offscreen
    /// texture, renders the scene to it, and returns the pixel data as an RGBA image.
    pub fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<RgbaImage> {
        objc2::rc::autoreleasepool(|_| {
            if size.width.0 <= 0 || size.height.0 <= 0 {
                anyhow::bail!("Invalid size for render_scene_to_image: {:?}", size);
            }

            // Create an offscreen texture as render target
            let texture_descriptor = metal::TextureDescriptor::new();
            texture_descriptor.set_width(size.width.0 as u64);
            texture_descriptor.set_height(size.height.0 as u64);
            texture_descriptor.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
            texture_descriptor.set_usage(
                metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead,
            );
            texture_descriptor.set_storage_mode(if self.is_unified_memory {
                metal::MTLStorageMode::Shared
            } else {
                metal::MTLStorageMode::Managed
            });
            let target_texture = self.device.new_texture(&texture_descriptor);

            let mut instance_buffer = self.acquire_instance_buffer(scene);
            let command_buffer = self.draw_primitives_to_texture(
                scene,
                &mut instance_buffer,
                &target_texture,
                size,
            )?;

            if !self.is_unified_memory {
                let blit = command_buffer.new_blit_command_encoder();
                blit.synchronize_resource(&target_texture);
                blit.end_encoding();
            }
            command_buffer.commit();
            command_buffer.wait_until_completed();
            InstanceBufferPool::release(&self.instance_buffer_pool, instance_buffer);

            let width = size.width.0 as u32;
            let height = size.height.0 as u32;
            let bytes_per_row = width as usize * 4;
            let buffer_size = height as usize * bytes_per_row;
            let mut pixels = vec![0u8; buffer_size];
            let region = metal::MTLRegion {
                origin: metal::MTLOrigin { x: 0, y: 0, z: 0 },
                size: metal::MTLSize {
                    width: width as u64,
                    height: height as u64,
                    depth: 1,
                },
            };
            target_texture.get_bytes(
                pixels.as_mut_ptr() as *mut std::ffi::c_void,
                bytes_per_row as u64,
                region,
                0,
            );
            for chunk in pixels.chunks_exact_mut(4) {
                chunk.swap(0, 2);
            }
            RgbaImage::from_raw(width, height, pixels)
                .ok_or_else(|| anyhow::anyhow!("Failed to create RgbaImage from pixel data"))
        })
    }

    /// Renders a scene to a reused offscreen texture without reading pixels
    /// back or blocking on GPU completion.
    ///
    /// This mirrors the CPU cost of presenting a frame to a window (scene
    /// encoding, instance buffer writes, command submission) and is used by
    /// headless benchmark rendering, where the produced pixels are never
    /// inspected.
    pub fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()> {
        objc2::rc::autoreleasepool(|_| {
            if size.width.0 <= 0 || size.height.0 <= 0 {
                anyhow::bail!("Invalid size for render_scene: {:?}", size);
            }

            let needs_new_target = self.headless_render_target.as_ref().is_none_or(|texture| {
                texture.width() != size.width.0 as u64 || texture.height() != size.height.0 as u64
            });
            if needs_new_target {
                let texture_descriptor = metal::TextureDescriptor::new();
                texture_descriptor.set_width(size.width.0 as u64);
                texture_descriptor.set_height(size.height.0 as u64);
                texture_descriptor.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
                texture_descriptor.set_usage(
                    metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead,
                );
                texture_descriptor.set_storage_mode(metal::MTLStorageMode::Private);
                self.headless_render_target = Some(self.device.new_texture(&texture_descriptor));
            }
            let target_texture = self
                .headless_render_target
                .clone()
                .expect("just ensured the render target exists");

            let mut instance_buffer = self.acquire_instance_buffer(scene);
            let command_buffer = self.draw_primitives_to_texture(
                scene,
                &mut instance_buffer,
                &target_texture,
                size,
            )?;
            self.release_instance_buffer_when_complete(&command_buffer, instance_buffer);
            command_buffer.commit();
            Ok(())
        })
    }

    /// `render_scene_region_to_texture` at the window layer's drawable size.
    pub fn render_region_to_texture(
        &mut self,
        scene: &Scene,
        region: Bounds<DevicePixels>,
    ) -> Result<gpui::GpuSnapshot> {
        let layer = self
            .layer
            .clone()
            .ok_or_else(|| anyhow::anyhow!("render_region_to_texture requires a layer"))?;
        let d = layer.drawable_size();
        let size = gpui::size(
            DevicePixels(d.width.ceil() as i32),
            DevicePixels(d.height.ceil() as i32),
        );
        self.render_scene_region_to_texture(scene, size, region)
    }

    /// Pictures `region` of `scene` into a new GPU texture without reading
    /// it back or waiting: the scene is drawn into a reused full-size
    /// target, the region is blitted into the texture, and `snapshot_event`
    /// is signalled at the returned value when it is done. Snapshot
    /// transitions (Powermove's wave) wait on that event on the GPU.
    pub fn render_scene_region_to_texture(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
        region: Bounds<DevicePixels>,
    ) -> Result<gpui::GpuSnapshot> {
        objc2::rc::autoreleasepool(|_| {
            anyhow::ensure!(
                size.width.0 > 0
                    && size.height.0 > 0
                    && region.size.width.0 > 0
                    && region.size.height.0 > 0
                    && region.origin.x.0 >= 0
                    && region.origin.y.0 >= 0
                    && region.origin.x.0 + region.size.width.0 <= size.width.0
                    && region.origin.y.0 + region.size.height.0 <= size.height.0,
                "snapshot region outside the target"
            );
            let needs_new_target = self.snapshot_target.as_ref().is_none_or(|texture| {
                texture.width() != size.width.0 as u64 || texture.height() != size.height.0 as u64
            });
            if needs_new_target {
                let d = metal::TextureDescriptor::new();
                d.set_width(size.width.0 as u64);
                d.set_height(size.height.0 as u64);
                d.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
                d.set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
                d.set_storage_mode(metal::MTLStorageMode::Private);
                self.snapshot_target = Some(self.device.new_texture(&d));
            }
            let target = self.snapshot_target.clone().expect("just ensured");
            let d = metal::TextureDescriptor::new();
            d.set_width(region.size.width.0 as u64);
            d.set_height(region.size.height.0 as u64);
            d.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
            d.set_usage(metal::MTLTextureUsage::ShaderRead | metal::MTLTextureUsage::RenderTarget);
            d.set_storage_mode(metal::MTLStorageMode::Private);
            let picture = self.device.new_texture(&d);
            let mut instance_buffer = self.acquire_instance_buffer(scene);
            let command_buffer =
                self.draw_primitives_to_texture(scene, &mut instance_buffer, &target, size)?;
            let blit = command_buffer.new_blit_command_encoder();
            blit.copy_from_texture(
                &target,
                0,
                0,
                metal::MTLOrigin {
                    x: region.origin.x.0 as u64,
                    y: region.origin.y.0 as u64,
                    z: 0,
                },
                metal::MTLSize {
                    width: region.size.width.0 as u64,
                    height: region.size.height.0 as u64,
                    depth: 1,
                },
                &picture,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
            );
            blit.end_encoding();
            let event = self
                .snapshot_event
                .get_or_insert_with(|| self.device.new_event())
                .clone();
            self.snapshot_value += 1;
            command_buffer.encode_signal_event(&event, self.snapshot_value);
            self.release_instance_buffer_when_complete(&command_buffer, instance_buffer);
            command_buffer.commit();
            Ok(gpui::GpuSnapshot {
                texture: picture,
                event,
                value: self.snapshot_value,
            })
        })
    }

    fn acquire_instance_buffer(&self, scene: &Scene) -> InstanceBuffer {
        InstanceBufferPool::acquire(
            &self.instance_buffer_pool,
            &self.device,
            self.is_unified_memory,
            required_instance_buffer_size(scene),
        )
    }

    fn release_instance_buffer_when_complete(
        &self,
        command_buffer: &metal::CommandBufferRef,
        instance_buffer: InstanceBuffer,
    ) {
        let instance_buffer_pool = self.instance_buffer_pool.clone();
        let instance_buffer = Cell::new(Some(instance_buffer));
        let block = ConcreteBlock::new(move |_| {
            if let Some(instance_buffer) = instance_buffer.take() {
                InstanceBufferPool::release(&instance_buffer_pool, instance_buffer);
            }
        });
        command_buffer.add_completed_handler(&block.copy());
    }

    fn draw_primitives(
        &mut self,
        scene: &Scene,
        instance_buffer: &mut InstanceBuffer,
        drawable: &metal::MetalDrawableRef,
        viewport_size: Size<DevicePixels>,
    ) -> Result<metal::CommandBuffer> {
        self.draw_primitives_to_texture(scene, instance_buffer, drawable.texture(), viewport_size)
    }

    fn draw_primitives_to_texture(
        &mut self,
        scene: &Scene,
        instance_buffer: &mut InstanceBuffer,
        texture: &metal::TextureRef,
        viewport_size: Size<DevicePixels>,
    ) -> Result<metal::CommandBuffer> {
        self.last_draw = Some(std::time::Instant::now());
        let packed_paths = PackedPathsPlan::build(scene, viewport_size, self.pack_paths);
        self.prepare_intermediate_textures(scene, viewport_size, &packed_paths);
        let command_queue = self.command_queue.clone();
        let command_buffer = command_queue.new_command_buffer();
        let mut textures: Vec<_> = scene
            .surfaces
            .iter()
            .filter_map(|s| match &s.source {
                SurfaceSource::NativeTexture(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        textures.sort_unstable_by_key(|t| Arc::as_ptr(t) as usize);
        textures.dedup_by(|a, b| Arc::ptr_eq(a, b));
        for t in &textures {
            anyhow::ensure!(!t.is_retired(), "P-TEXTURE source retired");
            anyhow::ensure!(
                t.texture.device().registry_id() == self.device.registry_id(),
                "P-TEXTURE producer/consumer device mismatch"
            );
            command_buffer.encode_wait_for_event(&t.event, t.value);
        }
        // Captured objects survive dropped scenes and repeat for cached scene submissions.
        let completed = ConcreteBlock::new(move |buffer: &metal::CommandBufferRef| {
            let succeeded = buffer.status() == metal::MTLCommandBufferStatus::Completed;
            for t in &textures {
                if !succeeded {
                    t.retire();
                }
                t.lease.gpu_completed(succeeded);
            }
        })
        .copy();
        command_buffer.add_completed_handler(&completed);
        let alpha = if self.opaque { 1. } else { 0. };
        let mut instance_offset = 0;
        let scene_uniforms = SceneUniforms::new(viewport_size);

        // Filters and opacity groups sample offscreen textures. Owned clones keep those
        // targets independent of mutable renderer calls such as surface painting.
        let use_offscreen = scene.requires_offscreen_rendering();
        let scene_color_owned = self.scene_color_texture.clone();
        let blur_ping_owned = self.blur_ping_texture.clone();
        let blur_pong_owned = self.blur_pong_texture.clone();
        let backdrop_snapshot_owned = self.backdrop_snapshot_texture.clone();
        let group_owned = self
            .group_textures
            .iter()
            .cloned()
            .collect::<SmallVec<[metal::Texture; MAX_FILTER_GROUP_DEPTH]>>();
        let scene_color: &metal::TextureRef = if use_offscreen {
            scene_color_owned.as_deref().unwrap_or(texture)
        } else {
            texture
        };

        let mut targets = TargetStack::new(scene_color);

        // Powermove P-PACKED-PATHS: rasterize all packed path batches into one
        // compact MSAA atlas before the main render pass starts, eliminating
        // mid-pass full-window store/load round-trips.
        if packed_paths.has_packed() {
            if !self.draw_packed_paths_prepass(
                scene,
                &packed_paths,
                instance_buffer,
                &mut instance_offset,
                command_buffer,
            ) {
                anyhow::bail!(
                    "scene too large for packed path prepass: {} paths",
                    scene.paths.len(),
                );
            }
        }

        let mut command_encoder = new_command_encoder_for_texture(
            command_buffer,
            targets.current(),
            viewport_size,
            |color_attachment| {
                color_attachment.set_load_action(metal::MTLLoadAction::Clear);
                color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., alpha));
            },
        );

        let mut path_batch_index = 0usize;
        for command in scene.render_commands() {
            let ok = match command {
                RenderCommand::Batch(PrimitiveBatch::Shadows { range, smoothed }) => self
                    .draw_shadows(
                        &scene.shadows[range.clone()],
                        *smoothed,
                        instance_buffer,
                        &mut instance_offset,
                        &scene_uniforms,
                        command_encoder,
                    ),
                RenderCommand::Batch(PrimitiveBatch::Quads { range, smoothed, erases }) => self.draw_quads(
                    &scene.quads[range.clone()],
                    *smoothed,
                    *erases,
                    instance_buffer,
                    &mut instance_offset,
                    &scene_uniforms,
                    command_encoder,
                ),
                RenderCommand::Batch(PrimitiveBatch::Paths {
                    range,
                    rasterization_vertex_count,
                    sprite_count,
                }) => {
                    if *rasterization_vertex_count == 0 {
                        continue;
                    }
                    let paths = &scene.paths[range.clone()];
                    let batch_index = path_batch_index;
                    path_batch_index += 1;
                    if let Some(packed) = packed_paths
                        .batches
                        .get(batch_index)
                        .and_then(Option::as_ref)
                    {
                        self.draw_packed_paths_from_atlas(
                            paths,
                            packed,
                            *sprite_count,
                            instance_buffer,
                            &mut instance_offset,
                            &scene_uniforms,
                            command_encoder,
                        )
                    } else {
                        command_encoder.end_encoding();

                        let did_draw = self.draw_paths_to_intermediate(
                            paths,
                            *rasterization_vertex_count,
                            instance_buffer,
                            &mut instance_offset,
                            &scene_uniforms,
                            command_buffer,
                        );

                        command_encoder = new_command_encoder_for_texture(
                            command_buffer,
                            targets.current(),
                            viewport_size,
                            |color_attachment| {
                                color_attachment.set_load_action(metal::MTLLoadAction::Load);
                            },
                        );

                        if did_draw {
                            self.draw_paths_from_intermediate(
                                paths,
                                *sprite_count,
                                viewport_size,
                                instance_buffer,
                                &mut instance_offset,
                                &scene_uniforms,
                                command_encoder,
                            )
                        } else {
                            false
                        }
                    }
                }
                RenderCommand::Batch(PrimitiveBatch::Underlines(range)) => self.draw_underlines(
                    &scene.underlines[range.clone()],
                    instance_buffer,
                    &mut instance_offset,
                    &scene_uniforms,
                    command_encoder,
                ),
                RenderCommand::Batch(PrimitiveBatch::MonochromeSprites { texture_id, range }) => {
                    self.draw_monochrome_sprites(
                        *texture_id,
                        &scene.monochrome_sprites[range.clone()],
                        instance_buffer,
                        &mut instance_offset,
                        &scene_uniforms,
                        command_encoder,
                    )
                }
                RenderCommand::Batch(PrimitiveBatch::PolychromeSprites {
                    texture_id,
                    range,
                    smoothed,
                }) => self.draw_polychrome_sprites(
                    *texture_id,
                    &scene.polychrome_sprites[range.clone()],
                    *smoothed,
                    instance_buffer,
                    &mut instance_offset,
                    &scene_uniforms,
                    command_encoder,
                ),
                RenderCommand::Batch(PrimitiveBatch::Surfaces(range)) => self.draw_surfaces(
                    &scene.surfaces[range.clone()],
                    &scene_uniforms,
                    command_encoder,
                ),
                RenderCommand::Batch(PrimitiveBatch::BackdropFilters(range)) => {
                    command_encoder.end_encoding();
                    if let (Some(ping), Some(pong)) =
                        (blur_ping_owned.as_deref(), blur_pong_owned.as_deref())
                    {
                        for filter in &scene.backdrop_filters[range.clone()] {
                            let source = if targets.inherits_backdrop() {
                                let snapshot = backdrop_snapshot_owned
                                    .as_deref()
                                    .expect("backdrop snapshot was prepared");
                                self.metal_snapshot_backdrop(
                                    command_buffer,
                                    &scene_uniforms,
                                    targets.backdrop_layers().copied(),
                                    snapshot,
                                    viewport_size,
                                );

                                snapshot
                            } else {
                                *targets.current()
                            };
                            self.metal_blur_and_composite(
                                command_buffer,
                                &scene_uniforms,
                                source,
                                targets.current(),
                                Some(ping),
                                Some(pong),
                                viewport_size,
                                filter.bounds,
                                filter.blurred_bounds(),
                                filter.content_mask.bounds,
                                filter.corner_radii,
                                filter.corner_smoothing,
                                filter.max_blur_radius(),
                                filter.opacity,
                                true,
                                None,
                            );
                        }
                    }
                    command_encoder = new_command_encoder_for_texture(
                        command_buffer,
                        targets.current(),
                        viewport_size,
                        |color_attachment| {
                            color_attachment.set_load_action(metal::MTLLoadAction::Load);
                        },
                    );
                    true
                }
                RenderCommand::BeginFilter {
                    boundary_index,
                    target: FilterRenderTarget::Isolated(target_index),
                } => {
                    command_encoder.end_encoding();
                    targets.enter(
                        group_owned[target_index.as_usize()].as_ref(),
                        scene.filter_boundaries[*boundary_index].filters.is_empty(),
                    );
                    command_encoder = new_command_encoder_for_texture(
                        command_buffer,
                        targets.current(),
                        viewport_size,
                        |color_attachment| {
                            color_attachment.set_load_action(metal::MTLLoadAction::Clear);
                            color_attachment
                                .set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));
                        },
                    );
                    true
                }
                RenderCommand::EndFilter {
                    boundary_index,
                    target: FilterRenderTarget::Isolated(_),
                    ..
                } => {
                    let boundary = &scene.filter_boundaries[*boundary_index];
                    let (filtered, parent) = targets.exit();
                    command_encoder.end_encoding();
                    self.metal_blur_and_composite(
                        command_buffer,
                        &scene_uniforms,
                        filtered,
                        parent,
                        blur_ping_owned.as_deref(),
                        blur_pong_owned.as_deref(),
                        viewport_size,
                        boundary.bounds,
                        boundary.bounds,
                        boundary.content_mask.bounds,
                        boundary.corner_radii,
                        boundary.corner_smoothing,
                        boundary.max_blur_radius(),
                        boundary.opacity,
                        false,
                        boundary.filters.iter().find_map(|filter| match filter {
                            gpui::ScaledFilter::DotMatrix {
                                detail,
                                resolve,
                                accent,
                                scale,
                            } => Some((*detail, *resolve, *accent, *scale)),
                            _ => None,
                        }),
                    );
                    command_encoder = new_command_encoder_for_texture(
                        command_buffer,
                        parent,
                        viewport_size,
                        |color_attachment| {
                            color_attachment.set_load_action(metal::MTLLoadAction::Load);
                        },
                    );
                    true
                }
                RenderCommand::BeginFilter {
                    target: FilterRenderTarget::Inline,
                    ..
                }
                | RenderCommand::EndFilter {
                    target: FilterRenderTarget::Inline,
                    ..
                } => true,
                RenderCommand::Batch(PrimitiveBatch::SubpixelSprites { .. }) => unreachable!(),
                RenderCommand::Batch(PrimitiveBatch::FilterBoundary(_)) => {
                    unreachable!("filter boundaries are resolved by the render plan")
                }
            };
            if !ok {
                command_encoder.end_encoding();
                anyhow::bail!(
                    "scene too large: {} paths, {} shadows, {} quads, {} underlines, {} mono, {} poly, {} surfaces",
                    scene.paths.len(),
                    scene.shadows.len(),
                    scene.quads.len(),
                    scene.underlines.len(),
                    scene.monochrome_sprites.len(),
                    scene.polychrome_sprites.len(),
                    scene.surfaces.len(),
                );
            }
        }

        command_encoder.end_encoding();
        targets.assert_balanced();

        // Present the offscreen scene by copying it into the drawable/target texture.
        if use_offscreen && scene_color_owned.is_some() {
            self.run_metal_blur_pass(
                command_buffer,
                &self.blur_downsample_pipeline_state,
                texture,
                scene_color,
                viewport_size,
                &scene_uniforms,
                BlurUniforms::copy([
                    i32::from(viewport_size.width) as f32,
                    i32::from(viewport_size.height) as f32,
                ]),
                ScissorRectangle {
                    x: 0,
                    y: 0,
                    width: i32::from(viewport_size.width).max(0) as u32,
                    height: i32::from(viewport_size.height).max(0) as u32,
                },
                metal::MTLPrimitiveType::Triangle,
                3,
                false,
            );
        }

        if !self.is_unified_memory {
            // Sync the instance buffer to the GPU
            instance_buffer.metal_buffer.did_modify_range(NSRange {
                location: 0,
                length: instance_offset as NSUInteger,
            });
        }

        Ok(command_buffer.to_owned())
    }

    /// Run a single blur pass: draw a full-screen (or composite) quad sampling `source` into
    /// `target`. `params` is supplied to both shader stages; `load` keeps existing target
    /// contents (used by the composite), otherwise the target is cleared.
    #[allow(clippy::too_many_arguments)]
    fn run_metal_blur_pass(
        &self,
        command_buffer: &metal::CommandBufferRef,
        pipeline: &metal::RenderPipelineState,
        target: &metal::TextureRef,
        source: &metal::TextureRef,
        target_viewport: Size<DevicePixels>,
        scene_uniforms: &SceneUniforms,
        params: BlurUniforms,
        scissor: ScissorRectangle,
        primitive: metal::MTLPrimitiveType,
        vertex_count: u64,
        load: bool,
    ) {
        let encoder = new_command_encoder_for_texture(
            command_buffer,
            target,
            target_viewport,
            |color_attachment| {
                if load {
                    color_attachment.set_load_action(metal::MTLLoadAction::Load);
                } else {
                    color_attachment.set_load_action(metal::MTLLoadAction::Clear);
                    color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));
                }
            },
        );
        encoder.set_scissor_rect(MTLScissorRect {
            x: scissor.x as u64,
            y: scissor.y as u64,
            width: scissor.width as u64,
            height: scissor.height as u64,
        });
        encoder.set_render_pipeline_state(pipeline);
        bind_scene_uniforms(encoder, scene_uniforms);
        encoder.set_vertex_bytes(
            DATA_SLOT,
            mem::size_of::<BlurUniforms>() as u64,
            &params as *const BlurUniforms as *const _,
        );
        encoder.set_fragment_bytes(
            DATA_SLOT,
            mem::size_of::<BlurUniforms>() as u64,
            &params as *const BlurUniforms as *const _,
        );
        encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(source));
        encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));
        encoder.draw_primitives(primitive, 0, vertex_count);
        encoder.end_encoding();
    }

    /// Blur `source` (full-resolution) using the half-res ping/pong textures and composite the
    /// result into `target`, clipped to `bounds`/`corner_radii`/`content_mask` and modulated by
    /// `opacity`. Shared by the backdrop and content-filter paths, mirroring the wgpu
    /// backend's pass structure via the shared `gpui_render::blur` contracts.
    #[allow(clippy::too_many_arguments)]
    fn metal_blur_and_composite(
        &self,
        command_buffer: &metal::CommandBufferRef,
        scene_uniforms: &SceneUniforms,
        source: &metal::TextureRef,
        target: &metal::TextureRef,
        ping: Option<&metal::TextureRef>,
        pong: Option<&metal::TextureRef>,
        viewport_size: Size<DevicePixels>,
        bounds: Bounds<ScaledPixels>,
        // What has to be blurred: the bounds, or less of them.
        blurred: Bounds<ScaledPixels>,
        content_mask: Bounds<ScaledPixels>,
        corner_radii: Corners<ScaledPixels>,
        corner_smoothing: f32,
        blur_radius: f32,
        opacity: f32,
        // Backdrop clips to the rounded rect; content (`filter`) bleeds past its bounds.
        clip_rounded: bool,
        dots: Option<(f32, f32, u32, f32)>,
    ) {
        if clip_rounded && blur_radius <= 0.0 {
            return;
        }

        let full_width = i32::from(viewport_size.width).max(0) as u32;
        let full_height = i32::from(viewport_size.height).max(0) as u32;
        let blur_size = [
            downsampled_dimension(full_width) as f32,
            downsampled_dimension(full_height) as f32,
        ];
        let blur_viewport_size = Size {
            width: DevicePixels(blur_size[0] as i32),
            height: DevicePixels(blur_size[1] as i32),
        };
        let dilation = GAUSSIAN_CUTOFF_STANDARD_DEVIATIONS * blur_radius;
        let scissor =
            ScissorRectangle::for_blurred_bounds(blurred, dilation, full_width, full_height);
        if scissor.is_empty() {
            return;
        }
        let clip = if clip_rounded {
            gpui_render::blur::FilterCompositeClip::RoundedBounds
        } else {
            gpui_render::blur::FilterCompositeClip::ContentShape
        };

        let full_size = [full_width as f32, full_height as f32];
        let (composite_source, source_size) =
            if let Some(kernel) = BlurKernel::for_radius(blur_radius) {
                let (Some(ping), Some(pong)) = (ping, pong) else {
                    return;
                };
                // Downsample source -> ping, then separable gaussian ping -> pong -> ping.
                self.run_metal_blur_pass(
                    command_buffer,
                    &self.blur_downsample_pipeline_state,
                    ping,
                    source,
                    blur_viewport_size,
                    scene_uniforms,
                    BlurUniforms::downsample([full_width as f32, full_height as f32], blur_size),
                    scissor,
                    metal::MTLPrimitiveType::Triangle,
                    3,
                    false,
                );

                for (axis, source, target) in [
                    (BlurAxis::Horizontal, ping, pong),
                    (BlurAxis::Vertical, pong, ping),
                ] {
                    self.run_metal_blur_pass(
                        command_buffer,
                        &self.blur_pipeline_state,
                        target,
                        source,
                        blur_viewport_size,
                        scene_uniforms,
                        BlurUniforms::gaussian(axis, blur_size, kernel),
                        scissor,
                        metal::MTLPrimitiveType::Triangle,
                        3,
                        false,
                    );
                }

                (ping, blur_size)
            } else {
                (source, full_size)
            };

        // Composite the blurred result into the target (preserving its contents).
        let composite_bounds = if clip_rounded {
            bounds
        } else {
            bounds.dilate(ScaledPixels(dilation))
        };
        let mut composite_uniforms = BlurUniforms::composite(
            composite_bounds,
            content_mask,
            corner_radii,
            corner_smoothing,
            opacity,
            clip,
            source_size,
            full_size,
        );
        if let Some((detail, resolve, accent, scale)) = dots {
            composite_uniforms.dots = wgsl_rs::std::vec4f(detail, resolve, 0.0, scale);
            composite_uniforms.dot_accent = wgsl_rs::std::vec4f(
                ((accent >> 16) & 255) as f32 / 255.0,
                ((accent >> 8) & 255) as f32 / 255.0,
                (accent & 255) as f32 / 255.0,
                1.0,
            );
        }
        let encoder = new_command_encoder_for_texture(
            command_buffer,
            target,
            viewport_size,
            |color_attachment| {
                color_attachment.set_load_action(metal::MTLLoadAction::Load);
            },
        );
        let pipeline = if composite_uniforms.corner_smoothing > 0.0 {
            &self.smoothed_blur_composite_pipeline_state
        } else {
            &self.blur_composite_pipeline_state
        };
        encoder.set_render_pipeline_state(pipeline);
        bind_scene_uniforms(encoder, scene_uniforms);
        encoder.set_vertex_bytes(
            DATA_SLOT,
            mem::size_of::<BlurUniforms>() as u64,
            &composite_uniforms as *const BlurUniforms as *const _,
        );
        encoder.set_fragment_bytes(
            DATA_SLOT,
            mem::size_of::<BlurUniforms>() as u64,
            &composite_uniforms as *const BlurUniforms as *const _,
        );
        encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(composite_source));
        encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));
        encoder.draw_primitives(metal::MTLPrimitiveType::TriangleStrip, 0, 4);
        encoder.end_encoding();
    }

    fn metal_snapshot_backdrop<'a>(
        &self,
        command_buffer: &metal::CommandBufferRef,
        scene_uniforms: &SceneUniforms,
        sources: impl Iterator<Item = &'a metal::TextureRef>,
        snapshot: &metal::TextureRef,
        viewport_size: Size<DevicePixels>,
    ) {
        let encoder = new_command_encoder_for_texture(
            command_buffer,
            snapshot,
            viewport_size,
            |attachment| {
                attachment.set_load_action(metal::MTLLoadAction::Clear);
                attachment.set_clear_color(metal::MTLClearColor::new(0.0, 0.0, 0.0, 0.0));
            },
        );
        encoder.end_encoding();
        let bounds = Bounds::new(
            gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size(
                ScaledPixels(viewport_size.width.0 as f32),
                ScaledPixels(viewport_size.height.0 as f32),
            ),
        );

        for source in sources {
            self.metal_blur_and_composite(
                command_buffer,
                scene_uniforms,
                source,
                snapshot,
                None,
                None,
                viewport_size,
                bounds,
                bounds,
                bounds,
                Corners::default(),
                0.0,
                0.0,
                1.0,
                false,
                None,
            );
        }
    }

    fn draw_packed_paths_prepass(
        &self,
        scene: &Scene,
        plan: &PackedPathsPlan,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        command_buffer: &metal::CommandBufferRef,
    ) -> bool {
        if plan.total_vertices == 0 {
            return true;
        }
        let (Some(atlas_texture), Some(atlas_size)) =
            (&self.packed_path_texture, self.packed_path_texture_size)
        else {
            return false;
        };

        align_offset(instance_offset);
        let vertices_bytes_len =
            mem::size_of::<PathRasterizationVertex>() * plan.total_vertices;
        let next_offset = *instance_offset + vertices_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) }
                as *mut PathRasterizationVertex;
        let mut cursor = 0usize;
        let mut batch_index = 0usize;
        for command in scene.render_commands() {
            let RenderCommand::Batch(PrimitiveBatch::Paths {
                range,
                rasterization_vertex_count,
                ..
            }) = command
            else {
                continue;
            };
            if *rasterization_vertex_count == 0 {
                continue;
            }
            let packed = plan.batches.get(batch_index).and_then(Option::as_ref);
            batch_index += 1;
            let Some(packed) = packed else {
                continue;
            };
            let paths = &scene.paths[range.clone()];
            match packed {
                PackedBatch::Disjoint { offsets } => {
                    for (path, offset) in paths.iter().zip(offsets.iter()) {
                        let mut bounds = path.clipped_bounds();
                        bounds.origin.x += offset.x;
                        bounds.origin.y += offset.y;
                        for vertex in &path.vertices {
                            if cursor >= plan.total_vertices {
                                return false;
                            }
                            let shifted = PathRasterizationVertex {
                                xy_position: gpui::point(
                                    vertex.xy_position.x + offset.x,
                                    vertex.xy_position.y + offset.y,
                                ),
                                curve_position: vertex.st_position,
                                color: path.color,
                                bounds,
                            };
                            unsafe { buffer_contents.add(cursor).write(shifted) };
                            cursor += 1;
                        }
                    }
                }
                PackedBatch::Combined { offset, .. } => {
                    for path in paths {
                        let mut bounds = path.clipped_bounds();
                        bounds.origin.x += offset.x;
                        bounds.origin.y += offset.y;
                        for vertex in &path.vertices {
                            if cursor >= plan.total_vertices {
                                return false;
                            }
                            let shifted = PathRasterizationVertex {
                                xy_position: gpui::point(
                                    vertex.xy_position.x + offset.x,
                                    vertex.xy_position.y + offset.y,
                                ),
                                curve_position: vertex.st_position,
                                color: path.color,
                                bounds,
                            };
                            unsafe { buffer_contents.add(cursor).write(shifted) };
                            cursor += 1;
                        }
                    }
                }
            }
        }
        if cursor != plan.total_vertices {
            return false;
        }

        let render_pass_descriptor = metal::RenderPassDescriptor::new();
        let color_attachment = render_pass_descriptor
            .color_attachments()
            .object_at(0)
            .unwrap();
        color_attachment.set_load_action(metal::MTLLoadAction::Clear);
        color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));

        if let Some(msaa_texture) = &self.packed_path_msaa_texture {
            color_attachment.set_texture(Some(msaa_texture));
            color_attachment.set_resolve_texture(Some(atlas_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::MultisampleResolve);
        } else {
            color_attachment.set_texture(Some(atlas_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::Store);
        }

        let atlas_uniforms = SceneUniforms::new(atlas_size);
        let command_encoder = command_buffer.new_render_command_encoder(render_pass_descriptor);
        command_encoder.set_render_pipeline_state(&self.paths_rasterization_pipeline_state);
        bind_scene_uniforms(command_encoder, &atlas_uniforms);
        bind_instance_bytes(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            vertices_bytes_len,
        );
        command_encoder.draw_primitives(
            metal::MTLPrimitiveType::Triangle,
            0,
            plan.total_vertices as u64,
        );
        command_encoder.end_encoding();
        *instance_offset = next_offset;
        true
    }

    fn draw_packed_paths_from_atlas(
        &self,
        paths: &[Path<ScaledPixels>],
        packed: &PackedBatch,
        sprite_count: usize,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if paths.is_empty() || sprite_count == 0 {
            return true;
        }
        let (Some(atlas_texture), Some(atlas_size)) =
            (&self.packed_path_texture, self.packed_path_texture_size)
        else {
            return false;
        };

        align_offset(instance_offset);
        let sprite_bytes_len = mem::size_of::<path_types::PathSprite>() * sprite_count;
        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let texture_size = Size {
            width: ScaledPixels(atlas_size.width.0 as f32),
            height: ScaledPixels(atlas_size.height.0 as f32),
        };
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) }
                as *mut path_types::PathSprite;

        match packed {
            PackedBatch::Disjoint { offsets } => {
                if offsets.len() != sprite_count || paths.len() != sprite_count {
                    return false;
                }
                for (index, (path, offset)) in paths.iter().zip(offsets.iter()).enumerate() {
                    let sprite = path_types::PathSprite {
                        bounds: path.clipped_bounds(),
                        texture_offset: *offset,
                        texture_size,
                    };
                    unsafe { buffer_contents.add(index).write(sprite) };
                }
            }
            PackedBatch::Combined { bounds, offset } => {
                if sprite_count != 1 {
                    return false;
                }
                let sprite = path_types::PathSprite {
                    bounds: *bounds,
                    texture_offset: *offset,
                    texture_size,
                };
                unsafe { buffer_contents.write(sprite) };
            }
        }

        command_encoder.set_render_pipeline_state(&self.path_sprites_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);
        command_encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(atlas_texture));
        command_encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));
        bind_instance_bytes(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            sprite_bytes_len,
        );
        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            sprite_count as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_paths_to_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        rasterization_vertex_count: usize,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_buffer: &metal::CommandBufferRef,
    ) -> bool {
        if paths.is_empty() {
            return true;
        }
        let Some(intermediate_texture) = &self.path_intermediate_texture else {
            return false;
        };

        let render_pass_descriptor = metal::RenderPassDescriptor::new();
        let color_attachment = render_pass_descriptor
            .color_attachments()
            .object_at(0)
            .unwrap();
        color_attachment.set_load_action(metal::MTLLoadAction::Clear);
        color_attachment.set_clear_color(metal::MTLClearColor::new(0., 0., 0., 0.));

        if let Some(msaa_texture) = &self.path_intermediate_msaa_texture {
            color_attachment.set_texture(Some(msaa_texture));
            color_attachment.set_resolve_texture(Some(intermediate_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::MultisampleResolve);
        } else {
            color_attachment.set_texture(Some(intermediate_texture));
            color_attachment.set_store_action(metal::MTLStoreAction::Store);
        }

        let command_encoder = command_buffer.new_render_command_encoder(render_pass_descriptor);
        command_encoder.set_render_pipeline_state(&self.paths_rasterization_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        align_offset(instance_offset);
        let vertices_bytes_len =
            mem::size_of::<PathRasterizationVertex>() * rasterization_vertex_count;
        let next_offset = *instance_offset + vertices_bytes_len;
        if next_offset > instance_buffer.size {
            command_encoder.end_encoding();
            return false;
        }
        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) }
                as *mut PathRasterizationVertex;
        let mut vertices = path_types::rasterization_vertices(paths);
        for index in 0..rasterization_vertex_count {
            let Some(vertex) = vertices.next() else {
                command_encoder.end_encoding();
                return false;
            };
            unsafe { buffer_contents.add(index).write(vertex) };
        }
        if vertices.next().is_some() {
            command_encoder.end_encoding();
            return false;
        }
        bind_instance_bytes(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            vertices_bytes_len,
        );
        command_encoder.draw_primitives(
            metal::MTLPrimitiveType::Triangle,
            0,
            rasterization_vertex_count as u64,
        );
        *instance_offset = next_offset;

        command_encoder.end_encoding();
        true
    }

    fn draw_shadows(
        &self,
        shadows: &[Shadow],
        smoothed: bool,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if shadows.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let shadow_bytes_len = mem::size_of_val(shadows);
        let next_offset = *instance_offset + shadow_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let pipeline = if smoothed {
            &self.smoothed_shadows_pipeline_state
        } else {
            &self.shadows_pipeline_state
        };
        command_encoder.set_render_pipeline_state(pipeline);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                shadows.as_ptr() as *const u8,
                buffer_contents,
                shadow_bytes_len,
            );
        }
        bind_instances(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            shadows,
        );

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            shadows.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_quads(
        &self,
        quads: &[Quad],
        smoothed: bool,
        erases: bool,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if quads.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let quad_bytes_len = mem::size_of_val(quads);
        let next_offset = *instance_offset + quad_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let pipeline = if erases {
            &self.erasing_quads_pipeline_states[usize::from(smoothed)]
        } else if smoothed {
            &self.smoothed_quads_pipeline_state
        } else {
            &self.quads_pipeline_state
        };
        command_encoder.set_render_pipeline_state(pipeline);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(quads.as_ptr() as *const u8, buffer_contents, quad_bytes_len);
        }
        bind_instances(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            quads,
        );

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            quads.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_paths_from_intermediate(
        &self,
        paths: &[Path<ScaledPixels>],
        sprite_count: usize,
        viewport_size: Size<DevicePixels>,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        let Some(_) = paths.first() else {
            return true;
        };

        let Some(ref intermediate_texture) = self.path_intermediate_texture else {
            return false;
        };

        // When copying paths from the intermediate texture to the drawable,
        // each pixel must only be copied once, in case of transparent paths.
        //
        // If all paths have the same draw order, then their bounds are all
        // disjoint, so we can copy each path's bounds individually. If this
        // batch combines different draw orders, we perform a single copy
        // for a minimal spanning rect.
        align_offset(instance_offset);
        let sprite_bytes_len = mem::size_of::<path_types::PathSprite>() * sprite_count;
        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        command_encoder.set_render_pipeline_state(&self.path_sprites_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);
        command_encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(intermediate_texture));
        command_encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) }
                as *mut path_types::PathSprite;
        let texture_size = Size {
            width: ScaledPixels(viewport_size.width.0 as f32),
            height: ScaledPixels(viewport_size.height.0 as f32),
        };
        let mut sprites = path_types::sprites(paths, texture_size);
        for index in 0..sprite_count {
            let Some(sprite) = sprites.next() else {
                return false;
            };
            unsafe { buffer_contents.add(index).write(sprite) };
        }
        if sprites.next().is_some() {
            return false;
        }

        bind_instance_bytes(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            sprite_bytes_len,
        );
        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            sprite_count as u64,
        );
        *instance_offset = next_offset;

        true
    }

    fn draw_underlines(
        &self,
        underlines: &[Underline],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if underlines.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let underline_bytes_len = mem::size_of_val(underlines);
        let next_offset = *instance_offset + underline_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        command_encoder.set_render_pipeline_state(&self.underlines_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                underlines.as_ptr() as *const u8,
                buffer_contents,
                underline_bytes_len,
            );
        }
        bind_instances(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            underlines,
        );

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            underlines.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_monochrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: &[MonochromeSprite],
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if sprites.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let sprite_bytes_len = mem::size_of_val(sprites);
        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let texture = self.sprite_atlas.metal_texture(texture_id);
        command_encoder.set_render_pipeline_state(&self.monochrome_sprites_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                sprites.as_ptr() as *const u8,
                buffer_contents,
                sprite_bytes_len,
            );
        }
        bind_instances(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            sprites,
        );
        // Generated native shaders derive tile coordinates from the atlas size in the
        // vertex stage; bind the same texture to both stages, as WGPU and DirectX do.
        command_encoder.set_vertex_texture(PRIMARY_TEXTURE_SLOT, Some(&texture));
        command_encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(&texture));
        command_encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            sprites.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_polychrome_sprites(
        &self,
        texture_id: AtlasTextureId,
        sprites: &[PolychromeSprite],
        smoothed: bool,
        instance_buffer: &mut InstanceBuffer,
        instance_offset: &mut usize,
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        if sprites.is_empty() {
            return true;
        }
        align_offset(instance_offset);

        let sprite_bytes_len = mem::size_of_val(sprites);
        let next_offset = *instance_offset + sprite_bytes_len;
        if next_offset > instance_buffer.size {
            return false;
        }

        let texture = self.sprite_atlas.metal_texture(texture_id);
        let pipeline = if smoothed {
            &self.smoothed_polychrome_sprites_pipeline_state
        } else {
            &self.polychrome_sprites_pipeline_state
        };
        command_encoder.set_render_pipeline_state(pipeline);
        bind_scene_uniforms(command_encoder, scene_uniforms);

        let buffer_contents =
            unsafe { (instance_buffer.metal_buffer.contents() as *mut u8).add(*instance_offset) };
        unsafe {
            ptr::copy_nonoverlapping(
                sprites.as_ptr() as *const u8,
                buffer_contents,
                sprite_bytes_len,
            );
        }
        bind_instances(
            command_encoder,
            &instance_buffer.metal_buffer,
            *instance_offset,
            sprites,
        );
        command_encoder.set_vertex_texture(PRIMARY_TEXTURE_SLOT, Some(&texture));
        command_encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(&texture));
        command_encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));

        command_encoder.draw_primitives_instanced(
            metal::MTLPrimitiveType::TriangleStrip,
            0,
            4,
            sprites.len() as u64,
        );
        *instance_offset = next_offset;
        true
    }

    fn draw_surfaces(
        &mut self,
        surfaces: &[PaintSurface],
        scene_uniforms: &SceneUniforms,
        command_encoder: &metal::RenderCommandEncoderRef,
    ) -> bool {
        command_encoder.set_render_pipeline_state(&self.surfaces_pipeline_state);
        bind_scene_uniforms(command_encoder, scene_uniforms);
        command_encoder.set_fragment_sampler_state(SAMPLER_SLOT, Some(&self.sampler));

        for surface in surfaces {
            let image_buffer = match &surface.source {
                SurfaceSource::NativeTexture(texture) => {
                    let uniforms = SurfaceUniforms {
                        bounds: surface.bounds.into(),
                        content_mask: surface.content_mask.into(),
                        color_format: SurfaceColorFormat::Rgba,
                        opacity: 1.0,
                        padding0: 0,
                        padding1: 0,
                        padding2: 0,
                        padding3: 0,
                        padding4: 0,
                        padding5: 0,
                    };
                    command_encoder.set_vertex_bytes(
                        DATA_SLOT,
                        mem::size_of::<SurfaceUniforms>() as u64,
                        &uniforms as *const _ as *const _,
                    );
                    command_encoder.set_fragment_bytes(
                        DATA_SLOT,
                        mem::size_of::<SurfaceUniforms>() as u64,
                        &uniforms as *const _ as *const _,
                    );
                    command_encoder
                        .set_fragment_texture(PRIMARY_TEXTURE_SLOT, Some(&texture.texture));
                    command_encoder.draw_primitives(metal::MTLPrimitiveType::TriangleStrip, 0, 4);
                    continue;
                }
                SurfaceSource::Surface(image_buffer) => image_buffer,
                SurfaceSource::Unsupported(size) => {
                    log::error!("Metal cannot draw unsupported surface source with size {size:?}");
                    continue;
                }
                // WGPU textures exist when gpui's `custom-gpu` feature is on; only
                // the WGPU renderer (gpui_macos's `wgpu` feature) can draw them.
                #[allow(unreachable_patterns)]
                _ => {
                    log::error!("Metal cannot draw WGPU texture surfaces");
                    continue;
                }
            };

            assert_eq!(
                image_buffer.get_pixel_format(),
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            );

            let y_texture = self
                .core_video_texture_cache
                .create_texture_from_image(
                    image_buffer.as_concrete_TypeRef(),
                    None,
                    MTLPixelFormat::R8Unorm,
                    image_buffer.get_width_of_plane(0),
                    image_buffer.get_height_of_plane(0),
                    0,
                )
                .unwrap();
            let cb_cr_texture = self
                .core_video_texture_cache
                .create_texture_from_image(
                    image_buffer.as_concrete_TypeRef(),
                    None,
                    MTLPixelFormat::RG8Unorm,
                    image_buffer.get_width_of_plane(1),
                    image_buffer.get_height_of_plane(1),
                    1,
                )
                .unwrap();

            let surface_uniforms = SurfaceUniforms {
                bounds: surface.bounds.into(),
                content_mask: surface.content_mask.into(),
                color_format: SurfaceColorFormat::Yuv,
                opacity: 1.0,
                padding0: 0,
                padding1: 0,
                padding2: 0,
                padding3: 0,
                padding4: 0,
                padding5: 0,
            };
            command_encoder.set_vertex_bytes(
                DATA_SLOT,
                mem::size_of::<SurfaceUniforms>() as u64,
                &surface_uniforms as *const SurfaceUniforms as *const _,
            );
            command_encoder.set_fragment_bytes(
                DATA_SLOT,
                mem::size_of::<SurfaceUniforms>() as u64,
                &surface_uniforms as *const SurfaceUniforms as *const _,
            );
            command_encoder.set_fragment_texture(PRIMARY_TEXTURE_SLOT, unsafe {
                let texture = CVMetalTextureGetTexture(y_texture.as_concrete_TypeRef());
                Some(metal::TextureRef::from_ptr(texture as *mut _))
            });
            command_encoder.set_fragment_texture(SECONDARY_TEXTURE_SLOT, unsafe {
                let texture = CVMetalTextureGetTexture(cb_cr_texture.as_concrete_TypeRef());
                Some(metal::TextureRef::from_ptr(texture as *mut _))
            });

            command_encoder.draw_primitives(metal::MTLPrimitiveType::TriangleStrip, 0, 4);
        }
        true
    }
}

fn new_command_encoder_for_texture<'a>(
    command_buffer: &'a metal::CommandBufferRef,
    texture: &'a metal::TextureRef,
    viewport_size: Size<DevicePixels>,
    configure_color_attachment: impl Fn(&RenderPassColorAttachmentDescriptorRef),
) -> &'a metal::RenderCommandEncoderRef {
    let render_pass_descriptor = metal::RenderPassDescriptor::new();
    let color_attachment = render_pass_descriptor
        .color_attachments()
        .object_at(0)
        .unwrap();
    color_attachment.set_texture(Some(texture));
    color_attachment.set_store_action(metal::MTLStoreAction::Store);
    configure_color_attachment(color_attachment);

    let command_encoder = command_buffer.new_render_command_encoder(render_pass_descriptor);
    command_encoder.set_viewport(metal::MTLViewport {
        originX: 0.0,
        originY: 0.0,
        width: i32::from(viewport_size.width) as f64,
        height: i32::from(viewport_size.height) as f64,
        znear: 0.0,
        zfar: 1.0,
    });
    command_encoder
}

fn build_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    shader: &NativeShader,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(shader.vertex_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.vertex_entry));
    let fragment_fn = library
        .get_function(shader.fragment_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.fragment_entry));

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(shader.label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::SourceAlpha);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

/// Removes colour and opacity by the fragment's alpha and adds none.
fn build_erasing_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    shader: &NativeShader,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(shader.vertex_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.vertex_entry));
    let fragment_fn = library
        .get_function(shader.fragment_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.fragment_entry));

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(shader.label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::Zero);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::Zero);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

fn build_path_sprite_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    shader: &NativeShader,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(shader.vertex_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.vertex_entry));
    let fragment_fn = library
        .get_function(shader.fragment_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.fragment_entry));

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(shader.label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

fn build_path_rasterization_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    shader: &NativeShader,
    pixel_format: metal::MTLPixelFormat,
    path_sample_count: u32,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(shader.vertex_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.vertex_entry));
    let fragment_fn = library
        .get_function(shader.fragment_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.fragment_entry));

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(shader.label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    if path_sample_count > 1 {
        descriptor.set_raster_sample_count(path_sample_count as _);
        descriptor.set_alpha_to_coverage_enabled(false);
    }
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(true);
    color_attachment.set_rgb_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_alpha_blend_operation(metal::MTLBlendOperation::Add);
    color_attachment.set_source_rgb_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_source_alpha_blend_factor(metal::MTLBlendFactor::One);
    color_attachment.set_destination_rgb_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);
    color_attachment.set_destination_alpha_blend_factor(metal::MTLBlendFactor::OneMinusSourceAlpha);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

// Blur downsample/gaussian passes overwrite their target (no blending). The composite pass
// uses the normal alpha-blending pipeline (`build_path_sprite_pipeline_state`) instead.
fn build_blur_pipeline_state(
    device: &metal::DeviceRef,
    library: &metal::LibraryRef,
    shader: &NativeShader,
    pixel_format: metal::MTLPixelFormat,
) -> metal::RenderPipelineState {
    let vertex_fn = library
        .get_function(shader.vertex_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.vertex_entry));
    let fragment_fn = library
        .get_function(shader.fragment_entry, None)
        .unwrap_or_else(|error| panic!("error locating {}: {error}", shader.fragment_entry));

    let descriptor = metal::RenderPipelineDescriptor::new();
    descriptor.set_label(shader.label);
    descriptor.set_vertex_function(Some(vertex_fn.as_ref()));
    descriptor.set_fragment_function(Some(fragment_fn.as_ref()));
    let color_attachment = descriptor.color_attachments().object_at(0).unwrap();
    color_attachment.set_pixel_format(pixel_format);
    color_attachment.set_blending_enabled(false);

    device
        .new_render_pipeline_state(&descriptor)
        .expect("could not create render pipeline state")
}

fn required_instance_buffer_size(scene: &Scene) -> usize {
    let mut required = 0;
    let mut reserve = |element_size: usize, count: usize| {
        if count > 0 {
            align_offset(&mut required);
            required = required.saturating_add(element_size.saturating_mul(count));
        }
    };

    for command in scene.render_commands() {
        let RenderCommand::Batch(batch) = command else {
            continue;
        };
        match batch {
            PrimitiveBatch::Shadows { range, .. } => reserve(mem::size_of::<Shadow>(), range.len()),
            PrimitiveBatch::Quads { range, .. } => reserve(mem::size_of::<Quad>(), range.len()),
            PrimitiveBatch::Paths {
                rasterization_vertex_count,
                sprite_count,
                ..
            } if *rasterization_vertex_count > 0 => {
                reserve(
                    mem::size_of::<path_types::PathRasterizationVertex>(),
                    *rasterization_vertex_count,
                );
                reserve(mem::size_of::<path_types::PathSprite>(), *sprite_count);
            }
            PrimitiveBatch::Underlines(range) => reserve(mem::size_of::<Underline>(), range.len()),
            PrimitiveBatch::MonochromeSprites { range, .. } => {
                reserve(mem::size_of::<MonochromeSprite>(), range.len())
            }
            PrimitiveBatch::PolychromeSprites { range, .. } => {
                reserve(mem::size_of::<PolychromeSprite>(), range.len())
            }
            PrimitiveBatch::Paths { .. }
            | PrimitiveBatch::SubpixelSprites { .. }
            | PrimitiveBatch::Surfaces(_)
            | PrimitiveBatch::BackdropFilters(_)
            | PrimitiveBatch::FilterBoundary(_) => {}
        }
    }
    required
}

// Align to multiples of 256 make Metal happy.
fn align_offset(offset: &mut usize) {
    *offset = (*offset).div_ceil(256) * 256;
}

const MAX_PACKED_PATH_DIM: u32 = 4096;
const PACKED_PATH_GUTTER: u32 = 1;

fn pack_bucket(dim: i32) -> i32 {
    let dim = dim.max(1) as u32;
    let bucketed = if dim <= 256 {
        dim.max(64).next_multiple_of(64)
    } else {
        dim.next_multiple_of(128)
    };
    bucketed.min(MAX_PACKED_PATH_DIM) as i32
}

enum PackedBatch {
    Disjoint {
        offsets: Vec<gpui::Point<ScaledPixels>>,
    },
    Combined {
        bounds: Bounds<ScaledPixels>,
        offset: gpui::Point<ScaledPixels>,
    },
}

struct PackedPathsPlan {
    batches: Vec<Option<PackedBatch>>,
    total_vertices: usize,
    needed_size: Size<DevicePixels>,
    has_fallback: bool,
}

impl PackedPathsPlan {
    fn has_packed(&self) -> bool {
        self.total_vertices > 0
    }

    fn build(scene: &Scene, viewport_size: Size<DevicePixels>, enabled: bool) -> Self {
        let uses_path_target = scene.render_plan().requirements().uses_path_target;
        if !enabled
            || !uses_path_target
            || viewport_size.width.0 <= 0
            || viewport_size.height.0 <= 0
        {
            return Self {
                batches: Vec::new(),
                total_vertices: 0,
                needed_size: Size::default(),
                has_fallback: uses_path_target,
            };
        }

        let mut max_slot_w = 0u32;
        let mut batch_count = 0usize;
        for command in scene.render_commands() {
            let RenderCommand::Batch(PrimitiveBatch::Paths {
                range,
                rasterization_vertex_count,
                ..
            }) = command
            else {
                continue;
            };
            if *rasterization_vertex_count == 0 {
                continue;
            }
            batch_count += 1;
            let paths = &scene.paths[range.clone()];
            let disjoint = paths
                .last()
                .is_some_and(|last| last.order == paths[0].order);
            if disjoint {
                for path in paths {
                    let b = path.clipped_bounds();
                    if let Some((w, _)) = slot_dims(b) {
                        if w <= MAX_PACKED_PATH_DIM.saturating_sub(2 * PACKED_PATH_GUTTER) {
                            max_slot_w = max_slot_w.max(w);
                        }
                    }
                }
            } else if let Some(first) = paths.first() {
                let combined = paths
                    .iter()
                    .skip(1)
                    .fold(first.clipped_bounds(), |acc, p| {
                        acc.union(&p.clipped_bounds())
                    });
                if let Some((w, _)) = slot_dims(combined) {
                    if w <= MAX_PACKED_PATH_DIM.saturating_sub(2 * PACKED_PATH_GUTTER) {
                        max_slot_w = max_slot_w.max(w);
                    }
                }
            }
        }

        if batch_count == 0 {
            return Self {
                batches: Vec::new(),
                total_vertices: 0,
                needed_size: Size::default(),
                has_fallback: false,
            };
        }

        let min_shelf_w = (viewport_size.width.0.clamp(64, 512)) as u32;
        let shelf_limit_w = (max_slot_w.saturating_add(2 * PACKED_PATH_GUTTER))
            .max(min_shelf_w)
            .next_power_of_two()
            .min(MAX_PACKED_PATH_DIM);
        let viewport_area =
            u64::from(viewport_size.width.0 as u32) * u64::from(viewport_size.height.0 as u32);
        let max_area = viewport_area.max(256 * 256);

        let mut packer = ShelfPacker {
            shelf_limit_w,
            max_area,
            cur_x: PACKED_PATH_GUTTER,
            cur_y: PACKED_PATH_GUTTER,
            shelf_h: 0,
            used_w: PACKED_PATH_GUTTER,
            used_h: PACKED_PATH_GUTTER,
        };

        let mut batches = Vec::with_capacity(batch_count);
        let mut total_vertices = 0usize;
        let mut has_fallback = false;
        let mut order: Vec<(usize, u32)> = Vec::new();

        for command in scene.render_commands() {
            let RenderCommand::Batch(PrimitiveBatch::Paths {
                range,
                rasterization_vertex_count,
                sprite_count,
            }) = command
            else {
                continue;
            };
            if *rasterization_vertex_count == 0 {
                continue;
            }
            let paths = &scene.paths[range.clone()];
            let disjoint = paths
                .last()
                .is_some_and(|last| last.order == paths[0].order);
            let snapshot = packer;

            if disjoint && *sprite_count == paths.len() {
                order.clear();
                order.reserve(paths.len());
                let mut valid = true;
                for (index, path) in paths.iter().enumerate() {
                    let Some((_, h)) = slot_dims(path.clipped_bounds()) else {
                        valid = false;
                        break;
                    };
                    order.push((index, h));
                }
                if valid {
                    if order.len() > 1 {
                        order.sort_unstable_by(|a, b| b.1.cmp(&a.1));
                    }
                    let mut offsets = vec![gpui::Point::default(); paths.len()];
                    for &(index, _) in &order {
                        if let Some(offset) = packer.alloc(paths[index].clipped_bounds()) {
                            offsets[index] = offset;
                        } else {
                            valid = false;
                            break;
                        }
                    }
                    if valid {
                        total_vertices += *rasterization_vertex_count;
                        batches.push(Some(PackedBatch::Disjoint { offsets }));
                        continue;
                    }
                }
                packer = snapshot;
                has_fallback = true;
                batches.push(None);
            } else if !disjoint && *sprite_count == 1 && !paths.is_empty() {
                let combined = paths
                    .iter()
                    .skip(1)
                    .fold(paths[0].clipped_bounds(), |acc, p| {
                        acc.union(&p.clipped_bounds())
                    });
                if let Some(offset) = packer.alloc(combined) {
                    total_vertices += *rasterization_vertex_count;
                    batches.push(Some(PackedBatch::Combined {
                        bounds: combined,
                        offset,
                    }));
                    continue;
                }
                packer = snapshot;
                has_fallback = true;
                batches.push(None);
            } else {
                has_fallback = true;
                batches.push(None);
            }
        }

        let needed_size = if total_vertices > 0 {
            Size {
                width: DevicePixels(packer.used_w.max(1) as i32),
                height: DevicePixels(packer.used_h.max(1) as i32),
            }
        } else {
            Size::default()
        };

        Self {
            batches,
            total_vertices,
            needed_size,
            has_fallback,
        }
    }
}

fn slot_bounds(bounds: Bounds<ScaledPixels>) -> Option<(i64, i64, u32, u32)> {
    let x0 = bounds.origin.x.0;
    let y0 = bounds.origin.y.0;
    let w = bounds.size.width.0;
    let h = bounds.size.height.0;
    if !x0.is_finite() || !y0.is_finite() || !w.is_finite() || !h.is_finite() {
        return None;
    }
    let x1 = x0 + w;
    let y1 = y0 + h;
    if !x1.is_finite() || !y1.is_finite() {
        return None;
    }
    let ix0 = x0.floor() as i64;
    let iy0 = y0.floor() as i64;
    let ix1 = x1.ceil() as i64;
    let iy1 = y1.ceil() as i64;
    let sw = (ix1 - ix0).max(0);
    let sh = (iy1 - iy0).max(0);
    if sw > i64::from(MAX_PACKED_PATH_DIM) || sh > i64::from(MAX_PACKED_PATH_DIM) {
        return None;
    }
    Some((ix0, iy0, sw as u32, sh as u32))
}

fn slot_dims(bounds: Bounds<ScaledPixels>) -> Option<(u32, u32)> {
    slot_bounds(bounds).map(|(_, _, w, h)| (w, h))
}

#[derive(Clone, Copy)]
struct ShelfPacker {
    shelf_limit_w: u32,
    max_area: u64,
    cur_x: u32,
    cur_y: u32,
    shelf_h: u32,
    used_w: u32,
    used_h: u32,
}

impl ShelfPacker {
    fn alloc(&mut self, bounds: Bounds<ScaledPixels>) -> Option<gpui::Point<ScaledPixels>> {
        let (ix0, iy0, w, h) = slot_bounds(bounds)?;
        if w == 0 || h == 0 {
            return Some(gpui::Point::default());
        }
        if w.saturating_add(2 * PACKED_PATH_GUTTER) > self.shelf_limit_w {
            return None;
        }
        if self.cur_x.saturating_add(w).saturating_add(PACKED_PATH_GUTTER) > self.shelf_limit_w {
            self.cur_y = self
                .cur_y
                .saturating_add(self.shelf_h)
                .saturating_add(PACKED_PATH_GUTTER);
            self.cur_x = PACKED_PATH_GUTTER;
            self.shelf_h = 0;
        }
        let next_used_w = self
            .used_w
            .max(self.cur_x.saturating_add(w).saturating_add(PACKED_PATH_GUTTER));
        let next_used_h = self
            .used_h
            .max(self.cur_y.saturating_add(h).saturating_add(PACKED_PATH_GUTTER));
        if next_used_w > MAX_PACKED_PATH_DIM || next_used_h > MAX_PACKED_PATH_DIM {
            return None;
        }
        if u64::from(next_used_w) * u64::from(next_used_h) > self.max_area {
            return None;
        }
        let sx = i64::from(self.cur_x);
        let sy = i64::from(self.cur_y);
        self.cur_x = self.cur_x.saturating_add(w).saturating_add(PACKED_PATH_GUTTER);
        self.shelf_h = self.shelf_h.max(h);
        self.used_w = next_used_w;
        self.used_h = next_used_h;
        Some(gpui::point(
            ScaledPixels((sx - ix0) as f32),
            ScaledPixels((sy - iy0) as f32),
        ))
    }
}

pub struct MetalHeadlessRenderer {
    renderer: MetalRenderer,
}

impl MetalHeadlessRenderer {
    pub fn new() -> Self {
        let instance_buffer_pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let renderer = MetalRenderer::new_headless(instance_buffer_pool);
        Self { renderer }
    }
}

impl gpui::PlatformHeadlessRenderer for MetalHeadlessRenderer {
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<image::RgbaImage> {
        self.renderer.render_scene_to_image(scene, size)
    }

    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> anyhow::Result<()> {
        self.renderer.render_scene(scene, size)
    }

    fn sprite_atlas(&self) -> Arc<dyn gpui::PlatformAtlas> {
        self.renderer.sprite_atlas().clone()
    }

    fn render_scene_region_to_texture(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
        region: Bounds<DevicePixels>,
    ) -> anyhow::Result<gpui::GpuSnapshot> {
        self.renderer.render_scene_region_to_texture(scene, size, region)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::{
        AtlasKey, BackdropFilter, BorderStyle, ContentMask, Edges, ImageId, Path, PlatformAtlas,
        PlatformHeadlessRenderer, RenderImageParams, RenderSvgParams, ScaledFilter,
        TransformationMatrix, checkerboard, hsla, linear_color_stop, linear_gradient,
        pattern_slash, px, solid_background, white,
    };
    use std::borrow::Cow;

    #[test]
    fn drawable_budget_reserves_the_onscreen_picture() {
        assert!(!drawable_pool_busy(0, 2));
        assert!(drawable_pool_busy(1, 2));
        assert!(!drawable_pool_busy(1, 3));
        assert!(drawable_pool_busy(2, 3));
    }

    #[test]
    fn intermediate_textures_follow_scene_requirements() {
        let pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let mut renderer = MetalRenderer::new_headless(pool);
        let target_size = size(DevicePixels(5), DevicePixels(5));
        let mut empty_scene = Scene::default();
        empty_scene.finish();

        let empty_plan = PackedPathsPlan::build(&empty_scene, target_size, true);
        renderer.prepare_intermediate_textures(&empty_scene, target_size, &empty_plan);
        assert!(renderer.path_intermediate_texture.is_none());
        assert!(renderer.scene_color_texture.is_none());
        assert!(renderer.blur_ping_texture.is_none());
        assert!(renderer.group_textures.is_empty());

        let bounds = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: size(ScaledPixels(5.0), ScaledPixels(5.0)),
        };
        let mut filtered_scene = Scene::default();
        filtered_scene.insert_primitive(BackdropFilter {
            bounds,
            content_mask: ContentMask {
                bounds,
                ..Default::default()
            },
            filters: smallvec::smallvec![ScaledFilter::Blur(ScaledPixels(1.0))],
            opacity: 1.0,
            ..Default::default()
        });
        filtered_scene.finish();

        let filtered_plan = PackedPathsPlan::build(&filtered_scene, target_size, true);
        renderer.prepare_intermediate_textures(&filtered_scene, target_size, &filtered_plan);
        assert!(renderer.path_intermediate_texture.is_none());
        assert!(renderer.scene_color_texture.is_some());
        assert!(renderer.blur_ping_texture.is_some());
        assert!(renderer.blur_pong_texture.is_some());
        assert!(renderer.group_textures.is_empty());
    }

    #[test]
    fn generated_sprite_shader_preserves_monochrome_coverage() {
        let pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let mut renderer = MetalRenderer::new_headless(pool);
        let tile_size = Size {
            width: DevicePixels(8),
            height: DevicePixels(8),
        };
        let key = AtlasKey::Svg(RenderSvgParams {
            path: "generated-sprite-coverage-test".into(),
            size: tile_size,
        });
        let tile = renderer
            .sprite_atlas()
            .get_or_insert_with(&key, &mut || {
                Ok(Some((tile_size, Cow::Owned(vec![64; 64]))))
            })
            .unwrap()
            .unwrap();
        let bounds = Bounds {
            origin: gpui::point(ScaledPixels(8.0), ScaledPixels(8.0)),
            size: Size {
                width: ScaledPixels(16.0),
                height: ScaledPixels(16.0),
            },
        };
        let mut scene = Scene::default();
        scene.insert_primitive(MonochromeSprite {
            order: 0,
            padding: 0,
            bounds,
            content_mask: ContentMask {
                bounds,
                ..Default::default()
            },
            color: white().into(),
            tile,
            transformation: TransformationMatrix::unit(),
        });
        scene.finish();

        let image = renderer
            .render_scene_to_image(
                &scene,
                Size {
                    width: DevicePixels(32),
                    height: DevicePixels(32),
                },
            )
            .unwrap();
        let center = image.get_pixel(16, 16).0;
        assert!(
            center[0] >= 63 && center[0] <= 65 && center[1] == center[0] && center[2] == center[0],
            "monochrome coverage was altered before blending: {center:?}"
        );
    }

    /// P-FLAT-OPACITY: a group drawn in place has the pixels its target gave.
    #[test]
    fn an_opacity_group_drawn_in_place_matches_its_isolated_pixels() {
        let pool = Arc::new(Mutex::new(InstanceBufferPool::default()));
        let mut renderer = MetalRenderer::new_headless(pool);
        let tile_size = size(DevicePixels(8), DevicePixels(8));
        let key = AtlasKey::Svg(RenderSvgParams { path: "flat-opacity-test".into(), size: tile_size });
        let coverage = (0..64u8).map(|i| i * 4).collect::<Vec<_>>();
        let tile = renderer
            .sprite_atlas()
            .get_or_insert_with(&key, &mut || Ok(Some((tile_size, Cow::Owned(coverage.clone())))))
            .unwrap()
            .unwrap();
        let area = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: gpui::point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        };
        let window = area(0., 0., 48., 48.);
        let mask = ContentMask { bounds: window, ..Default::default() };
        let quad = |bounds, background: gpui::Background| Quad {
            bounds,
            content_mask: mask,
            background: background.into(),
            corner_radii: Corners::all(ScaledPixels(3.)),
            ..Default::default()
        };
        let mut draw = |isolated: bool| {
            let marker = |is_start| gpui::FilterBoundary {
                order: 0,
                bounds: window,
                content_mask: mask,
                corner_radii: Corners::default(),
                corner_smoothing: 0.,
                filters: Default::default(),
                opacity: 0.45,
                is_start,
            };
            let mut scene = Scene::default();
            scene.insert_primitive(quad(window, solid_background(hsla(0.6, 0.5, 0.3, 1.))));
            scene.insert_primitive(marker(true));
            scene.insert_primitive(quad(area(2., 2., 12., 12.), solid_background(hsla(0.1, 0.9, 0.6, 0.8))));
            scene.insert_primitive(quad(
                area(18., 2., 12., 12.),
                linear_gradient(
                    45.,
                    linear_color_stop(hsla(0.8, 0.9, 0.4, 1.), 0.),
                    linear_color_stop(hsla(0.1, 0.8, 0.6, 0.3), 1.),
                ),
            ));
            scene.insert_primitive(MonochromeSprite {
                order: 0,
                padding: 0,
                bounds: area(2., 18., 16., 16.),
                content_mask: mask,
                color: white().into(),
                tile,
                transformation: TransformationMatrix::unit(),
            });
            if isolated {
                // Two clear quads, one over the other, keep the target.
                for _ in 0..2 {
                    scene.insert_primitive(quad(area(40., 40., 4., 4.), solid_background(hsla(0., 0., 0., 0.))));
                }
            }
            scene.insert_primitive(marker(false));
            scene.finish();
            assert_eq!(scene.requires_offscreen_rendering(), isolated);
            renderer.render_scene_to_image(&scene, size(DevicePixels(48), DevicePixels(48))).unwrap()
        };
        let (flat, isolated) = (draw(false), draw(true));
        for (x, y, expected) in isolated.enumerate_pixels() {
            for (a, b) in flat.get_pixel(x, y).0.iter().zip(expected.0) {
                assert!(a.abs_diff(b) <= 2, "({x}, {y}): {:?} in place, {expected:?} isolated", flat.get_pixel(x, y));
            }
        }
        assert_ne!(flat.get_pixel(8, 8), flat.get_pixel(46, 24), "the group is drawn");
    }

    #[test]
    fn an_erasing_quad_clears_only_what_is_under_it() {
        let mut renderer = MetalRenderer::new_headless(Arc::new(Mutex::new(InstanceBufferPool::default())));
        let area = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: gpui::point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        };
        let window = area(0., 0., 48., 48.);
        for smoothing in [0., 0.6] {
            let quad = |bounds, color, radius: f32, padding| Quad {
                bounds,
                content_mask: ContentMask { bounds: window, ..Default::default() },
                background: solid_background(color).into(),
                corner_radii: Corners::all(ScaledPixels(radius)),
                corner_smoothing: smoothing,
                padding,
                ..Default::default()
            };
            let mut scene = Scene::default();
            scene.insert_primitive(quad(window, hsla(0., 1., 0.5, 1.), 0., 0));
            scene.insert_primitive(quad(area(8., 8., 32., 32.), hsla(0., 0., 0., 1.), 10., 1));
            scene.insert_primitive(quad(area(20., 20., 8., 8.), hsla(0., 0., 1., 1.), 0., 0));
            scene.finish();
            let image = renderer
                .render_scene_to_image(&scene, size(DevicePixels(48), DevicePixels(48)))
                .unwrap();
            assert_eq!(pixel(&image, 2, 2), [255, 0, 0, 255], "outside is untouched");
            assert_eq!(pixel(&image, 8, 8), [255, 0, 0, 255], "outside the rounded corner");
            assert_eq!(pixel(&image, 14, 24), [0, 0, 0, 0], "the area is clear again");
            assert_eq!(pixel(&image, 24, 24), [255; 4], "what follows draws over it");
        }
    }

    /// Pixel spot-check helpers for the generated-shader contract tests below.
    ///
    /// Headless Metal runs on whichever Apple GPU the host provides, and the
    /// shared shaders exercise `sin`/`pow`/`exp`/MSAA paths whose last-ulp
    /// rounding varies across GPU generations and Metal compiler versions.
    /// These tests therefore pin exact bytes only where the math is bit-exact
    /// (solid colors, cleared background) and use small tolerances plus
    /// structural checks (coverage ramps, dash gaps, blur falloff) everywhere
    /// else. Deterministic byte-exact parity for quad backgrounds is covered
    /// by `quad_backgrounds_match_legacy_metal_pixels` in `gpui_wgpu`, which
    /// runs on a software renderer.
    fn pixel(image: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        image.get_pixel(x, y).0
    }

    fn assert_pixel_close(
        image: &RgbaImage,
        x: u32,
        y: u32,
        expected: [u8; 4],
        tolerance: u8,
        what: &str,
    ) {
        let actual = pixel(image, x, y);
        for (channel, (observed, reference)) in actual.iter().zip(expected.iter()).enumerate() {
            assert!(
                observed.abs_diff(*reference) <= tolerance,
                "{what} pixel ({x}, {y}) channel {channel}: got {actual:?}, expected {expected:?} ± {tolerance}",
            );
        }
    }

    /// Renders `scene` headlessly and checks the output size. The pixel
    /// contracts below only hold where Metal actually executes, so non-macOS
    /// builds stop after the dimension check.
    fn render_for_contracts(
        renderer: &mut MetalHeadlessRenderer,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Option<RgbaImage> {
        let image = renderer.render_scene_to_image(scene, size).unwrap();
        assert_eq!(
            image.dimensions(),
            (size.width.0 as u32, size.height.0 as u32)
        );
        if cfg!(target_os = "macos") {
            Some(image)
        } else {
            None
        }
    }

    #[test]
    fn generated_quad_shaders_render_background_contracts() {
        let mut renderer = MetalHeadlessRenderer::new();
        let bounds = |x, y| Bounds {
            origin: gpui::point(ScaledPixels(x), ScaledPixels(y)),
            size: Size {
                width: ScaledPixels(2.0),
                height: ScaledPixels(2.0),
            },
        };
        let mut quads = Scene::default();
        for (bounds, background) in [
            (bounds(0.0, 0.0), solid_background(hsla(0.0, 1.0, 0.5, 1.0))),
            (
                bounds(2.0, 0.0),
                checkerboard(hsla(0.6, 0.7, 0.5, 1.0), 1.0),
            ),
            (
                bounds(0.0, 2.0),
                pattern_slash(hsla(0.3, 0.8, 0.5, 1.0), 1.0, 1.0),
            ),
            (
                bounds(2.0, 2.0),
                linear_gradient(
                    45.0,
                    linear_color_stop(hsla(0.8, 0.9, 0.4, 1.0), 0.0),
                    linear_color_stop(hsla(0.1, 0.8, 0.6, 1.0), 1.0),
                ),
            ),
        ] {
            quads.insert_primitive(Quad {
                bounds,
                content_mask: ContentMask {
                    bounds,
                    ..Default::default()
                },
                background: background.into(),
                ..Default::default()
            });
        }
        quads.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &quads,
            Size {
                width: DevicePixels(4),
                height: DevicePixels(4),
            },
        ) else {
            return;
        };

        // Solid red is exactly representable, so it must round-trip untouched.
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_pixel_close(&image, x, y, [255, 0, 0, 255], 0, "solid background");
        }
        // The checkerboard alternates cleared black with the pattern color.
        // The pattern color is pure ALU math (no transcendentals), so it is tight.
        assert_pixel_close(&image, 2, 0, [0, 0, 0, 255], 1, "checkerboard off-square");
        assert_pixel_close(
            &image,
            3,
            0,
            [38, 110, 217, 255],
            2,
            "checkerboard on-square",
        );
        assert_pixel_close(
            &image,
            2,
            1,
            [38, 110, 217, 255],
            2,
            "checkerboard on-square",
        );
        assert_pixel_close(&image, 3, 1, [0, 0, 0, 255], 1, "checkerboard off-square");
        // Slash coverage runs through trig (`sin`) and derivatives, so assert
        // hue structure instead of exact bytes: green-dominant, lit, varying.
        let slash = [
            pixel(&image, 0, 2),
            pixel(&image, 1, 2),
            pixel(&image, 0, 3),
            pixel(&image, 1, 3),
        ];
        for (i, texel) in slash.iter().enumerate() {
            assert!(
                texel[1] > texel[0] && texel[0] > texel[2] && texel[1] > 20,
                "slash texel {i} keeps its green hue: {texel:?}",
            );
        }
        let mut slash_distinct = 0;
        for (i, texel) in slash.iter().enumerate() {
            if slash[..i].iter().all(|other| other != texel) {
                slash_distinct += 1;
            }
        }
        assert!(
            slash_distinct >= 2,
            "slash pattern varies across the quadrant: {slash:?}",
        );
        // The gradient interpolates in Oklab with per-pixel dither, so its
        // texels must be shaded (never flat red/black) and almost all distinct.
        let gradient = [
            pixel(&image, 2, 2),
            pixel(&image, 3, 2),
            pixel(&image, 2, 3),
            pixel(&image, 3, 3),
        ];
        for (i, texel) in gradient.iter().enumerate() {
            assert_ne!(*texel, [255, 0, 0, 255], "gradient texel {i} is shaded");
            assert_ne!(*texel, [0, 0, 0, 255], "gradient texel {i} is shaded");
        }
        let mut gradient_distinct = 0;
        for (i, texel) in gradient.iter().enumerate() {
            if gradient[..i].iter().all(|other| other != texel) {
                gradient_distinct += 1;
            }
        }
        assert!(
            gradient_distinct >= 3,
            "gradient interpolates across the quadrant: {gradient:?}",
        );
    }

    #[test]
    fn generated_underline_shaders_render_line_contracts() {
        let mut renderer = MetalHeadlessRenderer::new();
        let underline_bounds = Bounds {
            origin: gpui::point(ScaledPixels(1.5), ScaledPixels(3.5)),
            size: Size {
                width: ScaledPixels(5.0),
                height: ScaledPixels(1.5),
            },
        };
        let underline_frame = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(8.0),
                height: ScaledPixels(8.0),
            },
        };
        let mut underline = Scene::default();
        underline.insert_primitive(Quad {
            bounds: underline_frame,
            content_mask: ContentMask {
                bounds: underline_frame,
                ..Default::default()
            },
            background: solid_background(hsla(0.0, 0.0, 0.1, 1.0)).into(),
            ..Default::default()
        });
        underline.insert_primitive(Underline {
            order: 0,
            padding: 0,
            bounds: underline_bounds,
            content_mask: ContentMask {
                bounds: underline_bounds,
                ..Default::default()
            },
            color: hsla(0.6, 0.8, 0.6, 0.65).into(),
            thickness: ScaledPixels(1.0),
            wavy: gpui::ShaderBool::Disabled,
        });
        underline.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &underline,
            Size {
                width: DevicePixels(8),
                height: DevicePixels(8),
            },
        ) else {
            return;
        };
        assert_pixel_close(&image, 0, 0, [26, 26, 26, 255], 1, "underline backdrop");
        assert_pixel_close(&image, 7, 7, [26, 26, 26, 255], 1, "underline backdrop");
        assert_pixel_close(&image, 3, 3, [56, 98, 162, 255], 3, "straight underline");
        assert_pixel_close(&image, 3, 4, [56, 98, 162, 255], 3, "straight underline");

        let mut wavy = Scene::default();
        wavy.insert_primitive(Underline {
            order: 0,
            padding: 0,
            bounds: underline_bounds,
            content_mask: ContentMask {
                bounds: underline_bounds,
                ..Default::default()
            },
            color: hsla(0.1, 0.9, 0.55, 1.0).into(),
            thickness: ScaledPixels(1.0),
            wavy: gpui::ShaderBool::Enabled,
        });
        wavy.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &wavy,
            Size {
                width: DevicePixels(8),
                height: DevicePixels(8),
            },
        ) else {
            return;
        };
        assert_pixel_close(
            &image,
            0,
            0,
            [0, 0, 0, 255],
            1,
            "wavy underline clears outside the line",
        );
        // The wave must actually oscillate instead of drawing a straight band,
        // and its warm line color must show up somewhere.
        let raw = image.as_raw();
        assert_ne!(
            &raw[3 * 8 * 4..4 * 8 * 4],
            &raw[4 * 8 * 4..5 * 8 * 4],
            "wavy underline oscillates between rows",
        );
        assert!(
            image
                .pixels()
                .any(|texel| texel.0[0] > 100 && texel.0[0] > texel.0[2]),
            "wavy underline draws its warm line color",
        );
    }

    #[test]
    fn generated_border_shader_renders_dashed_rounded_rect() {
        let mut renderer = MetalHeadlessRenderer::new();
        let full = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(16.0),
                height: ScaledPixels(16.0),
            },
        };
        let box_bounds = Bounds {
            origin: gpui::point(ScaledPixels(4.0), ScaledPixels(4.0)),
            size: Size {
                width: ScaledPixels(8.0),
                height: ScaledPixels(8.0),
            },
        };
        let mut border = Scene::default();
        border.insert_primitive(Quad {
            bounds: box_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: solid_background(hsla(0.05, 0.8, 0.45, 1.0)).into(),
            border_style: BorderStyle::Dashed,
            border_color: hsla(0.6, 0.9, 0.7, 1.0).into(),
            corner_radii: Corners::all(ScaledPixels(2.0)),
            border_widths: Edges::all(ScaledPixels(1.0)),
            ..Default::default()
        });
        border.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &border,
            Size {
                width: DevicePixels(16),
                height: DevicePixels(16),
            },
        ) else {
            return;
        };
        assert_pixel_close(
            &image,
            0,
            0,
            [0, 0, 0, 255],
            1,
            "outside the rounded rect stays clear",
        );
        assert_pixel_close(&image, 8, 8, [207, 78, 23, 255], 3, "interior fill");
        // Dashes: along the top edge some texels carry the border hue while
        // others fall back to gaps. A dash period spans 3px over an 8px edge,
        // so both must appear regardless of dash phase.
        let edge: Vec<[u8; 4]> = (4..12).map(|x| pixel(&image, x, 4)).collect();
        let border_like = edge
            .iter()
            .filter(|texel| texel[2] > 150 && texel[1] > 100)
            .count();
        assert!(
            (1..8).contains(&border_like),
            "top edge mixes dash and gap texels: {edge:?}",
        );

        let mut custom_border = Scene::default();
        custom_border.insert_primitive(Quad {
            bounds: box_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: solid_background(hsla(0.05, 0.8, 0.45, 1.0)).into(),
            border_style: BorderStyle::Dashed,
            border_dashed_length: 4.0,
            border_dashed_gap: 0.5,
            border_color: hsla(0.6, 0.9, 0.7, 1.0).into(),
            corner_radii: Corners::all(ScaledPixels(2.0)),
            border_widths: Edges::all(ScaledPixels(1.0)),
            ..Default::default()
        });

        custom_border.finish();
        let Some(custom_image) = render_for_contracts(
            &mut renderer,
            &custom_border,
            Size {
                width: DevicePixels(16),
                height: DevicePixels(16),
            },
        ) else {
            return;
        };

        assert_ne!(
            image.as_raw(),
            custom_image.as_raw(),
            "custom dash length and gap change the rendered border",
        );
    }

    #[test]
    fn generated_shadow_shader_renders_soft_falloff() {
        let mut renderer = MetalHeadlessRenderer::new();
        let full = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(16.0),
                height: ScaledPixels(16.0),
            },
        };
        let box_bounds = Bounds {
            origin: gpui::point(ScaledPixels(4.0), ScaledPixels(4.0)),
            size: Size {
                width: ScaledPixels(8.0),
                height: ScaledPixels(8.0),
            },
        };
        let mut shadow = Scene::default();
        shadow.insert_primitive(Shadow {
            order: 0,
            blur_radius: ScaledPixels(2.0),
            bounds: box_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            corner_radii: Corners::all(ScaledPixels(2.0)),
            color: hsla(0.7, 0.8, 0.3, 0.7).into(),
            element_bounds: box_bounds,
            element_corner_radii: Corners::all(ScaledPixels(2.0)),
            inset: gpui::ShaderBool::Disabled,
            corner_smoothing: 0.0,
        });
        shadow.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &shadow,
            Size {
                width: DevicePixels(16),
                height: DevicePixels(16),
            },
        ) else {
            return;
        };
        let center = pixel(&image, 8, 8);
        let corner = pixel(&image, 0, 0);
        assert!(
            center[0] > 10,
            "shadow covers the element center: {center:?}",
        );
        assert!(
            corner[0] < 5,
            "shadow falls off to clear at the corner: {corner:?}",
        );
        assert!(
            center[0] > corner[0],
            "shadow has a coverage ramp: center {center:?}, corner {corner:?}",
        );
        // The opaque headless target composites over black, so alpha stays 1.
        assert_eq!(center[3], 255, "shadow center alpha: {center:?}");
        assert_eq!(corner[3], 255, "shadow corner alpha: {corner:?}");
    }

    #[test]
    fn generated_blur_shader_softens_backdrop() {
        let mut renderer = MetalHeadlessRenderer::new();
        let full = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(16.0),
                height: ScaledPixels(16.0),
            },
        };
        let box_bounds = Bounds {
            origin: gpui::point(ScaledPixels(4.0), ScaledPixels(4.0)),
            size: Size {
                width: ScaledPixels(8.0),
                height: ScaledPixels(8.0),
            },
        };
        let mut filter = Scene::default();
        filter.insert_primitive(Quad {
            bounds: full,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: checkerboard(hsla(0.2, 0.7, 0.5, 1.0), 2.0).into(),
            ..Default::default()
        });
        filter.insert_primitive(BackdropFilter {
            bounds: box_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            corner_radii: Corners::all(ScaledPixels(2.0)),
            filters: smallvec::smallvec![ScaledFilter::Blur(ScaledPixels(1.0))],
            opacity: 0.8,
            ..Default::default()
        });
        filter.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &filter,
            Size {
                width: DevicePixels(16),
                height: DevicePixels(16),
            },
        ) else {
            return;
        };
        // Outside the filter region the checkerboard is untouched.
        assert_pixel_close(&image, 0, 0, [0, 0, 0, 255], 1, "unfiltered off-square");
        assert_pixel_close(&image, 2, 0, [181, 217, 38, 255], 2, "unfiltered on-square");
        // Inside, the blur must mix neighbors: neither sharp nor clear.
        let soft = pixel(&image, 8, 8);
        let sharp = [181, 217, 38, 255];
        assert_ne!(
            soft,
            [0, 0, 0, 255],
            "blurred texel mixes content: {soft:?}"
        );
        let drift = soft
            .iter()
            .zip(sharp.iter())
            .map(|(observed, reference)| observed.abs_diff(*reference))
            .max()
            .unwrap_or(0);
        assert!(
            drift >= 15,
            "blur mixes neighboring texels instead of passing through: {soft:?}",
        );
    }

    #[test]
    fn generated_sprite_shader_blends_opacity() {
        let mut renderer = MetalHeadlessRenderer::new();
        let key = AtlasKey::Image(RenderImageParams {
            image_id: ImageId(0),
            frame_index: 0,
        });
        let tile = renderer
            .sprite_atlas()
            .get_or_insert_with(&key, &mut || {
                Ok(Some((
                    Size {
                        width: DevicePixels(2),
                        height: DevicePixels(2),
                    },
                    Cow::Borrowed(&[
                        0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
                    ]),
                )))
            })
            .unwrap()
            .unwrap();
        let sprite_bounds = Bounds {
            origin: gpui::point(ScaledPixels(1.0), ScaledPixels(1.0)),
            size: Size {
                width: ScaledPixels(6.0),
                height: ScaledPixels(6.0),
            },
        };
        let mut sprite = Scene::default();
        sprite.insert_primitive(PolychromeSprite {
            order: 0,
            grayscale: gpui::ShaderBool::Disabled,
            opacity: 0.75,
            corner_smoothing: 0.0,
            bounds: sprite_bounds,
            content_mask: ContentMask {
                bounds: sprite_bounds,
                ..Default::default()
            },
            corner_radii: Corners::all(ScaledPixels(1.0)),
            tile,
        });
        sprite.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &sprite,
            Size {
                width: DevicePixels(8),
                height: DevicePixels(8),
            },
        ) else {
            return;
        };
        assert_pixel_close(
            &image,
            0,
            0,
            [0, 0, 0, 255],
            1,
            "outside the sprite stays clear",
        );
        // Texel centers sample exactly, so the red and white texels must land
        // at 75% opacity (255 * 0.75 = 191.25 -> 191).
        assert_pixel_close(
            &image,
            2,
            2,
            [191, 0, 0, 255],
            2,
            "red texel at 75% opacity",
        );
        assert_pixel_close(
            &image,
            5,
            5,
            [191, 191, 191, 255],
            2,
            "white texel at 75% opacity",
        );
        // The 2x2 tile holds saturated texels, so the sprite interior must be
        // lit but capped by the 75% opacity (a full white texel lands at 191).
        let mut sum = [0u64; 3];
        let mut count = 0u64;
        let mut brightest = 0u8;
        for y in 2..6 {
            for x in 2..6 {
                let texel = pixel(&image, x, y);
                for channel in 0..3 {
                    sum[channel] += u64::from(texel[channel]);
                    brightest = brightest.max(texel[channel]);
                }
                count += 1;
            }
        }
        let mean = [sum[0] / count, sum[1] / count, sum[2] / count];
        for (channel, level) in mean.iter().enumerate() {
            assert!(
                (40..=200).contains(level),
                "sprite interior channel {channel} looks sampled and blended, not degenerate: {mean:?}",
            );
        }
        assert!(
            (150..=195).contains(&brightest),
            "75% opacity caps the brightest texel near 191, got {brightest}",
        );
    }

    #[test]
    fn generated_path_shader_fills_and_antialiases() {
        let mut renderer = MetalHeadlessRenderer::new();
        let mut path = Path::new(gpui::point(px(1.0), px(1.0)));
        path.line_to(gpui::point(px(7.0), px(1.0)));
        path.line_to(gpui::point(px(4.0), px(7.0)));
        path.line_to(gpui::point(px(1.0), px(1.0)));
        path.content_mask = ContentMask {
            bounds: Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: Size {
                    width: px(8.0),
                    height: px(8.0),
                },
            },
            ..Default::default()
        };
        path.color = solid_background(hsla(0.45, 0.9, 0.45, 1.0));
        let mut path_scene = Scene::default();
        path_scene.insert_primitive(path.scale(1.0));
        path_scene.finish();
        let Some(image) = render_for_contracts(
            &mut renderer,
            &path_scene,
            Size {
                width: DevicePixels(8),
                height: DevicePixels(8),
            },
        ) else {
            return;
        };
        assert_pixel_close(
            &image,
            4,
            2,
            [11, 218, 156, 255],
            2,
            "triangle interior fill",
        );
        assert_pixel_close(
            &image,
            0,
            7,
            [0, 0, 0, 255],
            1,
            "outside the triangle stays clear",
        );
        // MSAA edges must produce partially covered texels: strictly between
        // clear and the fill color along the green channel.
        assert!(
            image.pixels().any(|texel| {
                let g = texel.0[1];
                g > 20 && g < 200 && texel.0[0] < 11
            }),
            "triangle edges are antialiased",
        );
    }

    #[test]
    fn packed_paths_prepass_matches_full_window_pixels() {
        let viewport = Size {
            width: DevicePixels(128),
            height: DevicePixels(96),
        };
        let full = Bounds {
            origin: gpui::point(ScaledPixels(0.0), ScaledPixels(0.0)),
            size: Size {
                width: ScaledPixels(128.0),
                height: ScaledPixels(96.0),
            },
        };
        let full_px = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: Size {
                width: px(128.0),
                height: px(96.0),
            },
        };
        let diamond = |cx: f32,
                       cy: f32,
                       r: f32,
                       color: gpui::Background,
                       mask: Bounds<gpui::Pixels>| {
            let mut p = Path::new(gpui::point(px(cx), px(cy - r)));
            p.line_to(gpui::point(px(cx + r), px(cy)));
            p.line_to(gpui::point(px(cx), px(cy + r)));
            p.line_to(gpui::point(px(cx - r), px(cy)));
            p.line_to(gpui::point(px(cx), px(cy - r)));
            p.color = color;
            p.content_mask = ContentMask {
                bounds: mask,
                ..Default::default()
            };
            p.scale(1.0)
        };

        let mut scene = Scene::default();
        // Background quad
        scene.insert_primitive(Quad {
            bounds: full,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: solid_background(hsla(0.6, 0.2, 0.12, 1.0)).into(),
            ..Default::default()
        });
        // Batch 1: disjoint diamonds with fractional coordinates and a clipped path
        for i in 0..5 {
            let cx = 14.3 + i as f32 * 22.7;
            let cy = 18.6;
            scene.insert_primitive(diamond(
                cx,
                cy,
                7.4,
                solid_background(hsla(0.08 * i as f32, 0.85, 0.55, 0.9)),
                full_px,
            ));
        }
        // Clipped diamond whose geometry extends past its content_mask
        let tight_mask = Bounds {
            origin: gpui::point(px(4.0), px(34.0)),
            size: Size {
                width: px(14.0),
                height: px(10.0),
            },
        };
        scene.insert_primitive(diamond(
            12.0,
            40.0,
            9.0,
            solid_background(hsla(0.9, 0.9, 0.6, 1.0)),
            tight_mask,
        ));
        // Interleaved quad overlapping the batch-1 region to force a second path batch
        scene.insert_primitive(Quad {
            bounds: Bounds {
                origin: gpui::point(ScaledPixels(10.0), ScaledPixels(15.0)),
                size: Size {
                    width: ScaledPixels(108.0),
                    height: ScaledPixels(18.0),
                },
            },
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: solid_background(hsla(0.55, 0.5, 0.25, 0.45)).into(),
            ..Default::default()
        });
        // Batch 2: multi-order overlapping translucent paths (combined sprite) + quadratic curve
        let mut curved = Path::new(gpui::point(px(30.5), px(52.25)));
        curved.curve_to(
            gpui::point(px(74.5), px(52.25)),
            gpui::point(px(52.5), px(30.0)),
        );
        curved.line_to(gpui::point(px(74.5), px(78.5)));
        curved.line_to(gpui::point(px(30.5), px(78.5)));
        curved.line_to(gpui::point(px(30.5), px(52.25)));
        curved.color = solid_background(hsla(0.32, 0.8, 0.5, 0.7));
        curved.content_mask = ContentMask {
            bounds: full_px,
            ..Default::default()
        };
        scene.insert_primitive(curved.scale(1.0));
        scene.insert_primitive(diamond(
            56.2,
            60.8,
            15.5,
            solid_background(hsla(0.75, 0.85, 0.6, 0.6)),
            full_px,
        ));
        // Partially off-screen diamond (negative origin) to verify signed integer shifts
        scene.insert_primitive(diamond(
            2.4,
            82.5,
            8.0,
            solid_background(hsla(0.18, 0.9, 0.55, 0.95)),
            full_px,
        ));
        // Batch 3: inside an isolated opacity group (overlapping quad + path so it stays isolated)
        let group_bounds = Bounds {
            origin: gpui::point(ScaledPixels(80.0), ScaledPixels(48.0)),
            size: Size {
                width: ScaledPixels(40.0),
                height: ScaledPixels(40.0),
            },
        };
        let group_marker = |is_start| gpui::FilterBoundary {
            order: 0,
            bounds: group_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            corner_radii: Corners::default(),
            corner_smoothing: 0.0,
            filters: smallvec::SmallVec::new(),
            opacity: 0.65,
            is_start,
        };
        scene.insert_primitive(group_marker(true));
        scene.insert_primitive(Quad {
            bounds: group_bounds,
            content_mask: ContentMask {
                bounds: full,
                ..Default::default()
            },
            background: solid_background(hsla(0.15, 0.7, 0.35, 0.8)).into(),
            ..Default::default()
        });
        scene.insert_primitive(diamond(
            100.4,
            68.3,
            14.2,
            solid_background(hsla(0.0, 0.9, 0.55, 0.9)),
            full_px,
        ));
        scene.insert_primitive(group_marker(false));
        scene.finish();

        // Confirm multiple path batches and packing actually exercised.
        let plan = PackedPathsPlan::build(&scene, viewport, true);
        assert!(
            plan.batches.len() >= 3,
            "expected at least 3 path batches, got {}",
            plan.batches.len()
        );
        assert!(plan.batches.iter().all(Option::is_some));
        assert!(!plan.has_fallback);

        let mut packed_renderer = MetalHeadlessRenderer::new();
        packed_renderer.renderer.pack_paths = true;
        let Some(packed) = render_for_contracts(&mut packed_renderer, &scene, viewport) else {
            return;
        };

        let mut unpacked_renderer = MetalHeadlessRenderer::new();
        unpacked_renderer.renderer.pack_paths = false;
        let Some(unpacked) = render_for_contracts(&mut unpacked_renderer, &scene, viewport) else {
            return;
        };

        assert_eq!(packed.dimensions(), unpacked.dimensions());
        let mut max_diff = 0u8;
        let mut mismatch_count = 0usize;
        for (a, b) in packed.as_raw().iter().zip(unpacked.as_raw().iter()) {
            let d = a.abs_diff(*b);
            if d > 0 {
                mismatch_count += 1;
                max_diff = max_diff.max(d);
            }
        }
        assert!(
            max_diff <= 1,
            "packed path pixels drifted from full-window intermediate: max_diff={max_diff}, diffs={mismatch_count}"
        );
    }
}

// Powermove opt-in CPU diagnostics; no timing/log work in ordinary draws.
/// `PM_GPUI_PRESENT_TRACE=1`: one stderr line per window draw (which path it
/// took, whether hosted views moved, the time on the main thread and the
/// part of it spent waiting for a drawable). Off: no clock reads.
pub fn present_trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("PM_GPUI_PRESENT_TRACE").as_deref() == Ok("1"))
}

fn measure_native<R>(label: &str, f: impl FnOnce() -> R) -> R {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ENABLED.get_or_init(|| std::env::var("ZED_MEASUREMENTS").as_deref() == Ok("1")) {
        let start = std::time::Instant::now();
        let result = f();
        eprintln!("{label}: {:?}", start.elapsed());
        result
    } else {
        f()
    }
}
