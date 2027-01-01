//! The engine's picture on a Core Animation layer: Metal's own present pass,
//! timed by the layer's drawables.
use super::Drawn;
use crate::policy::Output;
use crate::render::Readback;
use crate::trace::{Trace, now};
use anyhow::{Result, anyhow, bail};
use foreign_types::ForeignTypeRef;
use pm_gpu::Gpu;
use pm_protocol::snapshot::CompatNeed;
use pm_render::LayerFailure;
use std::sync::Arc;

pub use metal::MetalLayer as Layer;
pub use pm_gpu::bridge_out::surface::ExportedSurface as Surface;
/// How a submission ended.
#[cfg(test)]
pub(crate) type Ended = metal::MTLCommandBufferStatus;
#[cfg(test)]
pub(crate) const FAILED: Ended = metal::MTLCommandBufferStatus::Error;
#[cfg(test)]
pub(crate) type CompletionHook = Arc<dyn Fn(Ended) + Send + Sync>;

/// What tells one layer from another.
pub(crate) fn id(layer: &Layer) -> usize {
    foreign_types::ForeignType::as_ptr(layer) as usize
}
pub(crate) fn app_in_front() -> bool {
    let app = objc2_app_kit::NSRunningApplication::currentApplication();
    app.isActive() && !app.isHidden()
}

/// An autorelease pool for one pass of a long-lived thread's loop, popped when
/// the pass ends however it ends (`continue`, `break`).
pub(crate) struct LoopPool(*mut std::ffi::c_void);
impl LoopPool {
    pub(crate) fn push() -> Self {
        unsafe extern "C" {
            fn objc_autoreleasePoolPush() -> *mut std::ffi::c_void;
        }
        // SAFETY: paired with the pop in Drop, on this thread, in LIFO order
        // (pools pushed during the pass are popped within it).
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}
impl Drop for LoopPool {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn objc_autoreleasePoolPop(pool: *mut std::ffi::c_void);
        }
        // SAFETY: the token from `push` on this thread.
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}

/// Calls `note` once the GPU is done with everything before `marker` on its
/// queue, with when it was done with what came before that and when it was
/// done with this (host seconds).
fn on_gpu_done(
    marker: &metal::CommandBufferRef,
    gpu_free: Arc<std::sync::atomic::AtomicU64>,
    note: impl Fn(f64, f64) + 'static,
) {
    marker.add_completed_handler(
        &block::ConcreteBlock::new(move |_: &metal::CommandBufferRef| {
            let done = now();
            let free = gpu_free.swap(done.to_bits(), std::sync::atomic::Ordering::AcqRel);
            note(f64::from_bits(free), done);
        })
        .copy(),
    );
}
pub fn metal_device(gpu: &Gpu) -> metal::Device {
    // HAL owns +1; to_owned retains a separate +1 for metal 0.33 and GPUI.
    unsafe {
        let hal = gpu.device.as_hal::<wgpu_hal::api::Metal>().unwrap();
        metal::DeviceRef::from_ptr(
            (&**hal.raw_device() as *const _ as *mut metal::MTLDevice).cast(),
        )
        .to_owned()
    }
}
/// The bytes of a row and of all of `surface`, once its GPU work is done.
pub(crate) fn read(surface: &Surface) -> (usize, Vec<u8>) {
    (surface.iosurface.bytes_per_row() as usize, surface.iosurface.read())
}
/// Puts an engine's pictures on layers.
pub(crate) struct Display {
    pub(crate) metal: metal::Device,
    pub(crate) queue: metal::CommandQueue,
    /// Presents run on a queue of their own, in order, each once its picture
    /// is drawn (`drawn`): a frame drawn ahead of its turn never waits for
    /// the heavier ones queued after it.
    pub(crate) present_queue: metal::CommandQueue,
    /// Signalled with each count of `draws` when the GPU has drawn it.
    pub(crate) drawn: metal::Event,
    pub(crate) draws: u64,
    /// When the queue's last drawn frame left the GPU (seconds, bits).
    pub(crate) gpu_free: Arc<std::sync::atomic::AtomicU64>,
    pub(crate) pipeline: metal::RenderPipelineState,
    pub(crate) offscreen: Option<metal::Texture>,
    /// A capture of an SDR view: the frame presented without the delivery clip.
    pub(crate) capture_target: Option<metal::Texture>,
}
impl Display {
    pub(crate) fn new(gpu: &Gpu) -> Result<Self> {
        let metal = metal_device(gpu);
        let library = metal
            .new_library_with_source(
                &format!(
                    "#define SDR_MIN {:?}\n#define SDR_MAX {:?}\n{}",
                    pm_color::delivery::SDR_MIN,
                    pm_color::delivery::SDR_MAX,
                    include_str!("../viewer.metal")
                ),
                &metal::CompileOptions::new(),
            )
            .map_err(|s| anyhow!(s))?;
        let desc = metal::RenderPipelineDescriptor::new();
        let vertex = library
            .get_function("vs", None)
            .map_err(anyhow::Error::msg)?;
        let fragment = library
            .get_function("fs", None)
            .map_err(anyhow::Error::msg)?;
        desc.set_vertex_function(Some(&vertex));
        desc.set_fragment_function(Some(&fragment));
        desc.color_attachments()
            .object_at(0)
            .unwrap()
            .set_pixel_format(metal::MTLPixelFormat::RGBA16Float);
        let pipeline = metal
            .new_render_pipeline_state(&desc)
            .map_err(|s| anyhow!(s))?;
        Ok(Self {
            gpu_free: Default::default(),
            present_queue: metal.new_command_queue(),
            drawn: metal.new_event(),
            draws: 0,
            // The producer's actual queue: `drawn` is signalled on it after
            // each frame, so presents need no CPU completion wait (N8).
            queue: unsafe {
                let hal = gpu.queue.as_hal::<wgpu_hal::api::Metal>().unwrap();
                metal::CommandQueueRef::from_ptr(
                    (hal.as_raw() as *const _ as *mut metal::MTLCommandQueue).cast(),
                )
                .to_owned()
            },
            metal,
            pipeline,
            offscreen: None,
            capture_target: None,
        })
    }
    pub(crate) fn allocated_bytes(&self) -> u64 {
        self.metal.current_allocated_size()
    }
    /// The present of `picture` in `output` on `layer` (or offscreen).
    pub(crate) fn present(
        &mut self,
        picture: Drawn,
        params: crate::OverlayParams,
        output: Output,
        layer: Option<&Layer>,
        read: Readback,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Present {
        if layer.is_none()
            && self.offscreen.as_ref().is_none_or(|t| {
                t.width() != output.width as u64 || t.height() != output.height as u64
            })
        {
            self.offscreen = Some(picture_texture(&self.metal, output));
        }
        Present {
            // One not drawn here (settled or uploaded) follows all work so far.
            drawn_at: picture.at.unwrap_or_else(|| self.mark_drawn(&picture.surface, None)),
            drawn: self.drawn.clone(),
            metal: self.metal.clone(),
            queue: self.present_queue.clone(),
            pipeline: self.pipeline.clone(),
            offscreen: self.offscreen.clone().filter(|_| layer.is_none()),
            layer: layer.cloned(),
            picture,
            params,
            output,
            read,
            trace,
        }
    }
    /// Lets go of what no viewer needs between frames.
    pub(crate) fn release_idle(&mut self) {
        self.offscreen = None;
    }
    pub(crate) fn encode(&mut self, present: Present) -> Option<Submission> {
        present.encode(&mut self.capture_target)
    }
    /// `picture` drawn and kept, not presented.
    pub(crate) fn kept(
        &self,
        picture: Drawn,
        output: Output,
        trace: Arc<std::sync::Mutex<Trace>>,
    ) -> Submission {
        Submission {
            drawable: None,
            trace,
            command: self.queue.new_command_buffer().to_owned(),
            surface: picture.surface,
            readback: None,
            #[cfg(test)]
            presented: None,
            #[cfg(test)]
            before_completed: None,
            width: output.width,
            height: output.height,
            failures: picture.failures,
            stand_ins: picture.stand_ins,
            compat_late: picture.compat_late,
        }
    }
    /// Counts a frame drawn, signalling `drawn` when the GPU has drawn it
    /// (and all submitted before it), and notes in `trace` its own GPU time.
    pub(crate) fn mark_drawn(&mut self, _surface: &Surface, trace: Option<&Arc<std::sync::Mutex<Trace>>>) -> u64 {
        self.draws += 1;
        let marker = self.queue.new_command_buffer();
        marker.encode_signal_event(&self.drawn, self.draws);
        let trace = trace.cloned();
        on_gpu_done(marker, self.gpu_free.clone(), move |free, done| {
            if let Some(trace) = &trace {
                let mut t = trace.lock().unwrap();
                let ms = ((done - t.render_submitted.max(free)) * 1e3).max(0.);
                t.render_gpu_ms = Some(t.render_gpu_pieces_ms + ms);
            }
        });
        marker.commit();
        self.draws
    }
    /// Notes in `trace` the GPU time of each piece of a frame the renderer
    /// submits in several: the GPU is drawing the first long before the
    /// frame's last submission.
    pub(crate) fn time_pieces(&self, trace: &Arc<std::sync::Mutex<Trace>>) -> pm_render::slices::OnPiece {
        let (queue, gpu_free, trace) = (self.queue.clone(), self.gpu_free.clone(), trace.clone());
        Box::new(move |took| {
            let submitted = now() - took.as_secs_f64();
            let marker = queue.new_command_buffer();
            let trace = trace.clone();
            on_gpu_done(marker, gpu_free.clone(), move |free, done| {
                trace.lock().unwrap().render_gpu_pieces_ms +=
                    ((done - submitted.max(free)) * 1e3).max(0.);
            });
            marker.commit();
        })
    }
    #[cfg(test)]
    pub(crate) fn invalidate_submission(&self, submission: &mut Submission) {
        assert!(submission.drawable.is_none());
        // The queue records just one blit with an unretained reference.
        // Releasing its buffer before commit gives a real Invalid Resource
        // completion, without executing a faulting shader.
        submission.command = pm_gpu::autoreleasepool(|| {
            let command = self
                .present_queue
                .new_command_buffer_with_unretained_references();
            let buffer = self.metal.new_buffer(4096, metal::MTLResourceOptions::StorageModePrivate);
            let blit = command.new_blit_command_encoder();
            blit.fill_buffer(&buffer, metal::NSRange::new(0, 4096), 0);
            blit.end_encoding();
            command.to_owned()
        });
    }
}
/// All it takes to put a drawn picture on a layer, on any thread.
pub(crate) struct Present {
    picture: Drawn,
    drawn: metal::Event,
    drawn_at: u64,
    metal: metal::Device,
    queue: metal::CommandQueue,
    pipeline: metal::RenderPipelineState,
    layer: Option<metal::MetalLayer>,
    offscreen: Option<metal::Texture>,
    params: crate::OverlayParams,
    output: Output,
    read: Readback,
    pub(crate) trace: Arc<std::sync::Mutex<Trace>>,
}
/// A private texture an output's picture is presented in.
fn picture_texture(device: &metal::Device, output: Output) -> metal::Texture {
    let desc = metal::TextureDescriptor::new();
    desc.set_texture_type(metal::MTLTextureType::D2);
    desc.set_pixel_format(metal::MTLPixelFormat::RGBA16Float);
    desc.set_width(output.width as u64);
    desc.set_height(output.height as u64);
    desc.set_storage_mode(metal::MTLStorageMode::Private);
    desc.set_usage(metal::MTLTextureUsage::RenderTarget | metal::MTLTextureUsage::ShaderRead);
    device.new_texture(&desc)
}
impl Present {
    /// [`Self::encode`] for a picture that is not read back.
    pub(crate) fn ready(self) -> Option<Submission> {
        self.encode(&mut None)
    }
    /// Takes a drawable and encodes the present pass. `None`: no drawable.
    fn encode(self, capture_target: &mut Option<metal::Texture>) -> Option<Submission> {
        let Self {
            picture,
            mut params,
            output,
            read,
            trace,
            ..
        } = self;
        let source = unsafe {
            let hal = picture
                .surface
                .texture
                .as_hal::<wgpu_hal::api::Metal>()
                .unwrap();
            metal::TextureRef::from_ptr(
                (hal.raw_handle() as *const _ as *mut metal::MTLTexture).cast(),
            )
            .to_owned()
        };
        trace.lock().unwrap().drawable_asked = now();
        let drawable = if let Some(layer) = &self.layer {
            // A rebuilt engine has a new device; the layer follows it.
            if layer.device().as_ptr() != self.metal.as_ptr() {
                layer.set_device(&self.metal);
            }
            Some(layer.next_drawable()?.to_owned())
        } else {
            None
        };
        trace.lock().unwrap().drawable_acquired = now();
        // The drawable is what is shown. A layer resized after the last
        // configure (its size publication can lag or be refused) is drawn at
        // its real size: dropping the drawable would retry this frame forever
        // and never show another.
        let output = match &drawable {
            Some(d) => output.resized(d.texture().width() as u32, d.texture().height() as u32),
            None => output,
        };
        let destination = drawable.as_ref().map_or_else(
            || self.offscreen.as_ref().unwrap().as_ref(),
            |d| d.texture(),
        );
        let command = self.queue.new_command_buffer().to_owned();
        command.encode_wait_for_event(&self.drawn, self.drawn_at);
        params.aim(picture.size, output);
        // A capture reads the engine's frame, not the display's picture.
        let unclipped = (read == Readback::Capture).then(|| params.unclipped()).flatten();
        if unclipped.is_some()
            && capture_target.as_ref().is_none_or(|t| {
                t.width() != output.width as u64 || t.height() != output.height as u64
            })
        {
            *capture_target = Some(picture_texture(&self.metal, output));
        }
        let present = |target: &metal::TextureRef, params: &crate::OverlayParams| {
            let desc = metal::RenderPassDescriptor::new();
            let color = desc.color_attachments().object_at(0).unwrap();
            color.set_texture(Some(target));
            color.set_load_action(metal::MTLLoadAction::Clear);
            color.set_store_action(metal::MTLStoreAction::Store);
            let pass = command.new_render_command_encoder(desc);
            pass.set_render_pipeline_state(&self.pipeline);
            pass.set_fragment_texture(0, Some(&source));
            pass.set_fragment_bytes(
                0,
                size_of_val(params) as u64,
                (params as *const crate::OverlayParams).cast(),
            );
            pass.draw_primitives(metal::MTLPrimitiveType::Triangle, 0, 3);
            pass.end_encoding();
        };
        present(destination, &params);
        let read_texture = |texture: &metal::TextureRef| {
            let b = self.metal.new_buffer(
                output.width as u64 * output.height as u64 * 8,
                metal::MTLResourceOptions::StorageModeShared,
            );
            let blit = command.new_blit_command_encoder();
            blit.copy_from_texture_to_buffer(
                texture,
                0,
                0,
                metal::MTLOrigin { x: 0, y: 0, z: 0 },
                metal::MTLSize {
                    width: output.width as u64,
                    height: output.height as u64,
                    depth: 1,
                },
                &b,
                0,
                output.width as u64 * 8,
                output.width as u64 * output.height as u64 * 8,
                metal::MTLBlitOption::None,
            );
            blit.end_encoding();
            b
        };
        #[cfg(test)]
        let mut presented = None;
        let readback = if let Some(unclipped) = &unclipped {
            let target = capture_target.as_ref().unwrap();
            present(target, unclipped);
            #[cfg(test)]
            {
                presented = Some(read_texture(destination));
            }
            Some(read_texture(target))
        } else if read != Readback::None {
            // What was presented, exactly: the drawable itself.
            Some(read_texture(destination))
        } else {
            None
        };
        trace.lock().unwrap().encode_end = now();
        Some(Submission {
            drawable,
            trace,
            command,
            surface: picture.surface,
            readback,
            #[cfg(test)]
            presented,
            #[cfg(test)]
            before_completed: None,
            width: output.width,
            height: output.height,
            failures: picture.failures,
            stand_ins: picture.stand_ins,
            compat_late: picture.compat_late,
        })
    }
}
pub struct Submission {
    pub drawable: Option<metal::MetalDrawable>,
    pub trace: Arc<std::sync::Mutex<Trace>>,
    pub command: metal::CommandBuffer,
    pub surface: Arc<Surface>,
    pub readback: Option<metal::Buffer>,
    /// Tests: the presented picture of a capture whose readback skipped the
    /// presentation's SDR clip.
    #[cfg(test)]
    pub presented: Option<metal::Buffer>,
    #[cfg(test)]
    pub before_completed: Option<CompletionHook>,
    pub width: u32,
    pub height: u32,
    /// Layers left out of this frame, with why.
    pub failures: Arc<[LayerFailure]>,
    /// Video drew a nearest decoded frame, or a raster override layer its
    /// nearest answer; the exact one is on its way.
    pub stand_ins: bool,
    /// The override layers drawn from a nearest answer (or not at all).
    pub compat_late: Vec<CompatNeed>,
}
impl Submission {
    /// Whether a layer takes it at the display's own pace.
    pub(crate) fn on_layer(&self) -> bool {
        self.drawable.is_some()
    }
    /// The bytes read back, once it is complete.
    pub(crate) fn read_back(&self) -> &[u8] {
        self.readback.as_ref().map_or(&[], |b| self.bytes(b))
    }
    #[cfg(test)]
    pub(crate) fn presented_back(&self) -> Option<&[u8]> {
        self.presented.as_ref().map(|b| self.bytes(b))
    }
    fn bytes(&self, b: &metal::Buffer) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                b.contents().cast::<u8>(),
                self.width as usize * self.height as usize * 8,
            )
        }
    }
    pub fn commit(&self) {
        self.submit(None);
    }
    pub fn submit(&self, due: Option<f64>) {
        // Metal's present convenience methods may create autoreleased helpers.
        // Drain these every frame as well as the encoding pool above.
        self.submit_notifying(due, None);
    }
    pub fn submit_notifying(&self, due: Option<f64>, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.submit_synced(due, wake, false);
    }
    /// Commits the frame. With `synced`, its drawable is not presented by
    /// the commit: the caller then calls [`Self::present_synced`]. The two
    /// are separate so that the viewer can commit under its state lock and
    /// wait for the GPU outside it.
    pub fn submit_synced(
        &self,
        due: Option<f64>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        synced: bool,
    ) {
        pm_gpu::autoreleasepool(|| self.submit_inner(due, wake, synced));
    }
    /// Presents a frame committed with `synced`: `sync` runs inside the Core
    /// Animation transaction that presents the drawable
    /// (`presentsWithTransaction`), once the GPU work is scheduled: layer
    /// changes it makes show in the same display frame as the picture.
    /// Waits for the GPU: never call it holding a lock the main thread takes.
    pub fn present_synced(&self, sync: impl FnOnce()) {
        let Some(drawable) = &self.drawable else {
            return;
        };
        pm_gpu::autoreleasepool(|| {
            // Core Animation holds the whole transaction until the picture's
            // GPU work is done, then shows it all in one display frame.
            self.command.wait_until_scheduled();
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            sync();
            drawable.present();
            objc2_quartz_core::CATransaction::commit();
            // This thread has no run loop: the implicit transaction a layer
            // change opened here would hold the one above until it ends.
            objc2_quartz_core::CATransaction::flush();
        });
    }
    fn submit_inner(
        &self,
        due: Option<f64>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        synced: bool,
    ) {
        let synced = synced && self.drawable.is_some();
        if let Some(drawable) = &self.drawable {
            presents_with_transaction(drawable, synced);
            self.trace.lock().unwrap().present_requested = now();
            let t = self.trace.clone();
            let displayed = wake.clone();
            drawable.add_presented_handler(
                &block::ConcreteBlock::new(move |d: &metal::DrawableRef| {
                    let mut t = t.lock().unwrap();
                    t.display = Some(d.presented_time());
                    t.display_callback = now();
                    drop(t);
                    if let Some(wake) = &displayed {
                        wake();
                    }
                })
                .copy(),
            );
            if synced {
                // Presented by `present_synced`, in the transaction.
            } else if let Some(due) = due {
                unsafe {
                    use objc2::{msg_send, runtime::AnyObject};
                    let _: () = msg_send![self.command.as_ptr() as *mut AnyObject,
                        presentDrawable:drawable.as_ptr() as *mut AnyObject,atTime:due];
                }
            } else {
                self.command.present_drawable(drawable);
            }
        }
        let t = self.trace.clone();
        self.command.add_scheduled_handler(
            &block::ConcreteBlock::new(move |_: &metal::CommandBufferRef| {
                t.lock().unwrap().scheduled = now();
            })
            .copy(),
        );
        let t = self.trace.clone();
        let lease = self.surface.clone();
        #[cfg(test)]
        let before_completed = self.before_completed.clone();
        self.command.add_completed_handler(
            &block::ConcreteBlock::new(move |b: &metal::CommandBufferRef| {
                let _keep_until_complete = &lease;
                #[cfg(test)]
                if let Some(hook) = &before_completed {
                    hook(b.status());
                }
                #[cfg(test)]
                std::thread::sleep(std::time::Duration::from_millis(
                    super::LATE_COMPLETION_MS.load(std::sync::atomic::Ordering::Relaxed),
                ));
                let mut t = t.lock().unwrap();
                t.gpu_start = gpu_time(b, true);
                t.gpu_done = gpu_time(b, false);
                t.completed = now();
                t.gpu_ok = b.status() == metal::MTLCommandBufferStatus::Completed;
                drop(t);
                if let Some(wake) = &wake {
                    wake();
                }
            })
            .copy(),
        );
        self.trace.lock().unwrap().commit = now();
        self.command.commit();
    }
    pub fn complete(&self) -> Result<()> {
        self.command.wait_until_completed();
        if self.command.status() != metal::MTLCommandBufferStatus::Completed {
            bail!("Metal consumer failed: {:?}", self.command.status());
        }
        Ok(())
    }
}
/// The drawable's layer presents in a Core Animation transaction (`on`) or
/// by itself. Changed only when it differs: playing frames go by themselves.
fn presents_with_transaction(drawable: &metal::MetalDrawableRef, on: bool) {
    unsafe {
        use objc2::{msg_send, runtime::AnyObject};
        let layer: *mut AnyObject = msg_send![drawable.as_ptr() as *mut AnyObject, layer];
        if layer.is_null() {
            return;
        }
        let current: bool = msg_send![layer, presentsWithTransaction];
        if current != on {
            let _: () = msg_send![layer, setPresentsWithTransaction: on];
        }
    }
}

fn gpu_time(b: &metal::CommandBufferRef, start: bool) -> f64 {
    unsafe {
        use objc2::{msg_send, runtime::AnyObject};
        let p = b.as_ptr() as *mut AnyObject;
        if start {
            msg_send![p, GPUStartTime]
        } else {
            msg_send![p, GPUEndTime]
        }
    }
}
