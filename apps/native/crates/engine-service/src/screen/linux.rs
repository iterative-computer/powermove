//! The engine's picture handed to the window. The engine draws on a device of
//! its own; a second one, for the present pass alone, makes the display's
//! picture of a finished frame in memory the window's device can open
//! ([`pm_gpu::share`]). A heavy frame on the engine's queue so keeps neither
//! the frames ready before it nor the window waiting.
//!
//! Two threads per engine follow the card: one waits for the engine's queue
//! and counts the frames drawn, the other presents them in order.
use super::{Drawn, Submission};
#[cfg(test)]
use super::CompletionHook;
use crate::policy::{Output, Stamp};
use crate::render::Readback;
use crate::trace::{Trace, now};
use anyhow::{Context, Result, bail};
use pm_gpu::{
    Gpu,
    share::{Card, OpenedPicture, ShareError, SharedPicture},
};
use pm_protocol::{
    common::{Size, Ticks},
    interop::{SurfaceFormat, SurfaceRequest},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

/// Whether a submission ended well.
#[cfg(test)]
pub(crate) type Ended = bool;
#[cfg(test)]
pub(crate) const FAILED: Ended = false;

/// A timed picture shows in the window's frame this near its time (seconds):
/// the two clocks tick together, but never to the microsecond.
const EARLY: f64 = 0.004;
/// A second window's clock is its own screen's, which drifts past the viewer's.
/// It takes one picture a frame, up to this early or late (seconds): on the
/// viewer's time alone a frame would hold one and the next pass one over, again
/// and again.
const AHEAD: f64 = 0.012;
const LATE: f64 = 0.016;
/// Display pictures of one viewer: more than this held is a leak.
const PICTURES: usize = 12;
/// A second window that leaves a picture lying this long (seconds) can't be
/// seen: nothing is drawn for it until it asks again.
const ASLEEP: f64 = 0.3;

static IN_FRONT: AtomicBool = AtomicBool::new(false);
pub(crate) fn app_in_front() -> bool {
    IN_FRONT.load(Ordering::Relaxed)
}
/// The app says whether one of its windows is active.
pub fn set_app_in_front(front: bool) {
    IN_FRONT.store(front, Ordering::Relaxed);
}

/// The Mac's autorelease pool: nothing here.
pub(crate) struct LoopPool;
impl LoopPool {
    pub(crate) fn push() -> Self {
        Self
    }
}

/// A picture of the engine, which the presenting device can open.
pub struct Surface {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: Size,
    pub format: SurfaceFormat,
    shared: SharedPicture,
    /// As the presenting device sees it, from its first present on.
    opened: Mutex<Option<(Arc<Presenter>, wgpu::Texture)>>,
}
impl Surface {
    pub(crate) fn create(device: &wgpu::Device, request: &SurfaceRequest) -> Result<Self> {
        if request.format != SurfaceFormat::Rgba16Float {
            bail!("{:?} is not a format of the viewer's surfaces", request.format);
        }
        let shared =
            SharedPicture::create(device, request.size, wgpu::TextureFormat::Rgba16Float)?;
        Ok(Self {
            texture: shared.texture.clone(),
            view: shared.view.clone(),
            size: request.size,
            format: request.format,
            shared,
            opened: Mutex::new(None),
        })
    }
    fn on(&self, presenter: &Arc<Presenter>) -> Result<wgpu::Texture> {
        let mut opened = self.opened.lock().unwrap();
        if let Some((on, texture)) = &*opened
            && Arc::ptr_eq(on, presenter)
        {
            return Ok(texture.clone());
        }
        let texture = self.shared.open(&presenter.gpu.device)?.lend(());
        *opened = Some((presenter.clone(), texture.clone()));
        Ok(texture)
    }
}
/// The bytes of a row and of all of `surface`, which was presented and is not
/// drawn into meanwhile. Empty when the card fails.
pub(crate) fn read(surface: &Surface) -> (usize, Vec<u8>) {
    let presenter = surface.opened.lock().unwrap().as_ref().map(|(on, _)| on.clone());
    let row = surface.size.width as usize * 8;
    let bytes = presenter
        .context("not presented")
        .and_then(|presenter| presenter.read(surface));
    (row, bytes.unwrap_or_default())
}

/// The device of the present pass: one for all engines of the process.
struct Presenter {
    gpu: Gpu,
    card: Card,
    layout: wgpu::BindGroupLayout,
    /// Into the window's picture, a capture's, and a plain copy.
    window: wgpu::RenderPipeline,
    layer: wgpu::RenderPipeline,
    copy: wgpu::RenderPipeline,
    lost: Arc<AtomicBool>,
}
static PRESENTER: Mutex<Weak<Presenter>> = Mutex::new(Weak::new());
/// The engine leaves its card: see [`crate::window_card::keep`].
pub(crate) fn keep_presenter() {
    if let Some(presenter) = PRESENTER.lock().unwrap_or_else(|e| e.into_inner()).upgrade() {
        crate::window_card::keep(presenter.gpu.device.clone());
    }
}
impl Presenter {
    /// The one in use, or another when it was lost or isn't on `card`, the
    /// engine's.
    fn get(card: Card) -> Result<Arc<Self>> {
        let mut kept = PRESENTER.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(presenter) = kept.upgrade()
            && presenter.card == card
            && !presenter.lost.load(Ordering::Acquire)
        {
            return Ok(presenter);
        }
        let presenter = Arc::new(Self::new(card)?);
        *kept = Arc::downgrade(&presenter);
        Ok(presenter)
    }
    fn new(card: Card) -> Result<Self> {
        let gpu = Gpu::on(card, "pm-screen")?;
        let device = &gpu.device;
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |reason, message| {
            eprintln!("Presenting GPU device lost ({reason:?}): {message}");
            flag.store(true, Ordering::Release);
        });
        let flag = lost.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            eprintln!("Presenting GPU error: {error}");
            flag.store(true, Ordering::Release);
        }));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("present"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "const SDR_MIN: f32 = {:?};\nconst SDR_MAX: f32 = {:?};\n{}",
                    pm_color::delivery::SDR_MIN,
                    pm_color::delivery::SDR_MAX,
                    include_str!("present.wgsl")
                )
                .into(),
            ),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("present"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str, format| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let window = pipeline("window", wgpu::TextureFormat::Rgba8Unorm);
        let layer = pipeline("layer", wgpu::TextureFormat::Rgba16Float);
        let copy = pipeline("copy", wgpu::TextureFormat::Rgba16Float);
        Ok(Self {
            layout,
            window,
            layer,
            copy,
            lost,
            gpu,
            card,
        })
    }
    fn draw(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        source: &wgpu::Texture,
        params: &crate::OverlayParams,
        target: &wgpu::TextureView,
    ) {
        use wgpu::util::DeviceExt;
        // SAFETY: plain numbers without padding, read as bytes.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (params as *const crate::OverlayParams).cast::<u8>(),
                size_of_val(params),
            )
        };
        let device = &self.gpu.device;
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("present"),
            contents: bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("present"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &source.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    /// The half floats `pipeline` makes of `source`, to be read once drawn.
    fn draw_to_read(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        source: &wgpu::Texture,
        params: &crate::OverlayParams,
        size: Size,
    ) -> Reading {
        let target = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture to read"),
            size: wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.draw(encoder, pipeline, source, params, &target.create_view(&Default::default()));
        let padded = (size.width * 8).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("picture to read"),
            size: u64::from(padded) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        Reading {
            buffer,
            row: size.width as usize * 8,
            padded: padded as usize,
        }
    }
    /// Submits and waits: the card has done it when this returns.
    fn finish(&self, encoder: wgpu::CommandEncoder) -> Result<()> {
        let index = self.gpu.queue.submit([encoder.finish()]);
        self.gpu.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        })?;
        if self.lost.load(Ordering::Acquire) {
            bail!("the presenting device was lost");
        }
        Ok(())
    }
    fn bytes(&self, reading: &Reading) -> Result<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        reading.buffer.slice(..).map_async(wgpu::MapMode::Read, move |mapped| {
            tx.send(mapped).ok();
        });
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let mapped = reading.buffer.slice(..).get_mapped_range()?;
        Ok(mapped
            .chunks_exact(reading.padded)
            .flat_map(|row| &row[..reading.row])
            .copied()
            .collect())
    }
    fn read(self: &Arc<Self>, surface: &Surface) -> Result<Vec<u8>> {
        let source = surface.on(self)?;
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        let params = crate::OverlayGeometry::default().params();
        let reading = self.draw_to_read(&mut encoder, &self.copy, &source, &params, surface.size);
        self.finish(encoder)?;
        self.bytes(&reading)
    }
}
struct Reading {
    buffer: wgpu::Buffer,
    row: usize,
    padded: usize,
}

/// What the window paints of a viewer: a finished picture, which stays as it
/// is while a clone of this is held.
#[derive(Clone)]
pub struct ScreenPicture {
    /// On `device`, the window's: display-encoded sRGB, opaque, of `output`'s
    /// size. No other device can paint it.
    pub texture: Arc<wgpu::Texture>,
    pub device: wgpu::Device,
    pub stamp: Stamp,
    /// The start of the frame it shows.
    pub time: Ticks,
    /// What it was drawn for, its crop with it.
    pub output: Output,
}
/// The display's picture of a frame, in memory the window's device opens.
struct Shared {
    picture: SharedPicture,
    presenter: Arc<Presenter>,
    opened: Mutex<Vec<(wgpu::Device, Arc<OpenedPicture>)>>,
}
impl Shared {
    fn on(&self, device: &wgpu::Device) -> Result<Arc<OpenedPicture>> {
        let mut opened = self.opened.lock().unwrap();
        if let Some((_, picture)) = opened.iter().find(|(on, _)| on == device) {
            return Ok(picture.clone());
        }
        let picture = Arc::new(self.picture.open(device)?);
        // One window, and the popout beside it.
        if opened.len() == 2 {
            opened.remove(0);
        }
        opened.push((device.clone(), picture.clone()));
        Ok(picture)
    }
}
struct Shown {
    picture: Arc<Shared>,
    /// When its turn comes; at once without.
    due: Option<f64>,
    stamp: Stamp,
    time: Ticks,
    output: Output,
    lent: Option<(wgpu::Device, Arc<wgpu::Texture>)>,
}
/// Where a viewer's pictures wait for its window: its layer, off the Mac.
#[derive(Default)]
pub(crate) struct Slot(Mutex<Slots>);
#[derive(Default)]
struct Slots {
    shown: Option<Shown>,
    /// Finished before their turn.
    waiting: VecDeque<Shown>,
    /// Whether the window has the one shown.
    taken: bool,
    /// How long one it hasn't keeps the next waiting.
    late: f64,
    pool: Vec<Arc<Shared>>,
    /// Since when a picture could have been taken and wasn't.
    left: Option<f64>,
    /// Pictures were not made for it meanwhile.
    missed: bool,
}
impl Slots {
    fn turn(&mut self, now: f64) {
        while self.comes(now + EARLY - if self.taken { 0. } else { self.late }) {}
    }
    /// The next one is shown if its turn is by `time`.
    fn comes(&mut self, time: f64) -> bool {
        let comes = self.waiting.front().is_some_and(|next| next.due.is_none_or(|due| due <= time));
        if comes {
            self.shown = self.waiting.pop_front();
            self.taken = false;
        }
        comes
    }
}
impl Slot {
    fn free(&self, presenter: &Arc<Presenter>, size: Size) -> Result<Arc<Shared>> {
        let mut slots = self.0.lock().unwrap();
        let fits = |s: &Arc<Shared>| s.picture.size == size && Arc::ptr_eq(&s.presenter, presenter);
        slots.pool.retain(|s| fits(s) || Arc::strong_count(s) > 1);
        if let Some(free) = slots.pool.iter().find(|s| fits(s) && Arc::strong_count(s) == 1) {
            return Ok(free.clone());
        }
        if slots.pool.len() >= PICTURES {
            bail!("the window holds all {PICTURES} of a viewer's pictures");
        }
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let picture = Arc::new(Shared {
            picture: SharedPicture::create(&presenter.gpu.device, size, format)?,
            presenter: presenter.clone(),
            opened: Mutex::default(),
        });
        slots.pool.push(picture.clone());
        Ok(picture)
    }
    fn publish(&self, next: Shown) {
        let mut slots = self.0.lock().unwrap();
        slots.turn(now());
        slots.left.get_or_insert(next.due.unwrap_or(0.).max(now()));
        if next.due.is_none() {
            slots.waiting.clear();
        }
        slots.waiting.push_back(next);
        slots.turn(now());
    }
    /// The picture whose turn it is, on the window's device.
    pub(crate) fn picture(&self, device: &wgpu::Device) -> Option<ScreenPicture> {
        let mut slots = self.0.lock().unwrap();
        slots.turn(now());
        slots.left = None;
        slots.taken = true;
        let shown = slots.shown.as_mut()?;
        if shown.lent.as_ref().is_none_or(|(on, _)| on != device) {
            let opened = shown.picture.on(device);
            // One of the card before, until the engine has followed the window.
            let opened = opened
                .inspect_err(|error| {
                    if !matches!(error.downcast_ref(), Some(ShareError::OtherCard)) {
                        eprintln!("Viewer picture: {error}");
                    }
                })
                .ok()?;
            let texture = opened.lend(shown.picture.clone());
            shown.lent = Some((device.clone(), Arc::new(texture)));
        }
        Some(ScreenPicture {
            texture: shown.lent.as_ref()?.1.clone(),
            device: device.clone(),
            stamp: shown.stamp,
            time: shown.time,
            output: shown.output,
        })
    }
}
/// A viewer's slot, for a picture of `stamp`.
#[derive(Clone)]
pub struct Layer {
    pub(crate) slot: Arc<Slot>,
    pub(crate) stamp: Stamp,
    /// With a second window, what each is shown: the frame is drawn for both.
    pub(crate) both: Option<(Output, Beside)>,
}

/// Where a second window finds a viewer's pictures (the popout).
pub struct Second {
    slot: Arc<Slot>,
    told: async_channel::Sender<()>,
    /// Says when there is a new one.
    pub news: async_channel::Receiver<()>,
}
impl Default for Second {
    fn default() -> Self {
        let (told, news) = async_channel::bounded(1);
        let slots = Slots { taken: true, late: LATE, ..Default::default() };
        Self { slot: Arc::new(Slot(Mutex::new(slots))), told, news }
    }
}
impl Second {
    /// As [`crate::Viewer::screen_picture`], for a window of another screen.
    pub fn picture(&self, device: &wgpu::Device) -> Option<ScreenPicture> {
        let mut slots = self.slot.0.lock().unwrap();
        slots.turn(now());
        if slots.taken {
            slots.comes(now() + AHEAD);
        }
        drop(slots);
        self.slot.picture(device)
    }
    /// How long until it may take the next picture, if one is finished.
    pub fn next_in(&self) -> Option<std::time::Duration> {
        let slots = self.slot.0.lock().unwrap();
        let due = slots.waiting.front()?.due.unwrap_or(0.);
        Some(std::time::Duration::from_secs_f64((due - AHEAD - now()).max(0.)))
    }
    /// Whether it slept through a picture: to be shown the viewer's again.
    pub fn missed(&self) -> bool {
        self.slot.0.lock().unwrap().missed
    }
    /// This window, `output` large, with `overlays` of its own.
    pub fn sized(&self, output: Output, overlays: crate::OverlayGeometry) -> Beside {
        Beside { slot: self.slot.clone(), told: self.told.clone(), output, overlays }
    }
}
/// A second window as the engine draws for it ([`crate::Viewer::beside`]).
#[derive(Clone)]
pub struct Beside {
    slot: Arc<Slot>,
    told: async_channel::Sender<()>,
    pub(crate) output: Output,
    overlays: crate::OverlayGeometry,
}
impl Beside {
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.slot, &other.slot)
            && self.output == other.output
            && self.overlays == other.overlays
    }
    /// It is drawn for again.
    pub(crate) fn wake(&self) {
        let mut slots = self.slot.0.lock().unwrap();
        (slots.left, slots.missed) = (None, false);
    }
    /// Whether it takes its pictures. One that doesn't misses this one.
    pub(crate) fn awake(&self) -> bool {
        let mut slots = self.slot.0.lock().unwrap();
        slots.missed |= slots.left.is_some_and(|left| now() - left > ASLEEP);
        !slots.missed
    }
}
/// What tells one layer from another.
pub(crate) fn id(layer: &Layer) -> usize {
    Arc::as_ptr(&layer.slot) as usize
}

/// How far the card is with an engine's queue.
#[derive(Default)]
struct Progress {
    state: Mutex<Far>,
    moved: Condvar,
}
#[derive(Default)]
struct Far {
    /// The last of `Display::draws` that is drawn.
    drawn: u64,
    /// When the queue's last drawn frame left the GPU.
    free: f64,
}
/// Something to do once the card is done with a submission: with when it was
/// done with what came before that, and when with this (host seconds).
type OnDone = Box<dyn FnOnce(f64, f64) + Send>;
type Watched = (wgpu::SubmissionIndex, u64, OnDone);

/// Puts an engine's pictures in their viewers' slots.
pub(crate) struct Display {
    device: wgpu::Device,
    queue: wgpu::Queue,
    draws: u64,
    progress: Arc<Progress>,
    watched: mpsc::Sender<Watched>,
    shows: mpsc::Sender<Option<Show>>,
    expected: bool,
}
impl Display {
    pub(crate) fn new(gpu: &Gpu, threads: &crate::threads::Threads) -> Result<Self> {
        let progress = Arc::<Progress>::default();
        let (watched, watch) = mpsc::channel::<Watched>();
        let (device, far) = (gpu.device.clone(), progress.clone());
        threads.spawn("pm-gpu-done", move || {
            crate::qos::set_interactive_qos();
            for (index, drawn, done) in watch {
                // A lost device answers at once: the engine is made anew.
                let _ = device.poll(wgpu::PollType::Wait {
                    submission_index: Some(index),
                    timeout: None,
                });
                let at = now();
                let mut state = far.state.lock().unwrap();
                let free = std::mem::replace(&mut state.free, at);
                drop(state);
                done(free, at);
                let mut state = far.state.lock().unwrap();
                state.drawn = state.drawn.max(drawn);
                far.moved.notify_all();
            }
        })?;
        let (shows, show) = mpsc::channel::<Option<Show>>();
        let (far, card) = (progress.clone(), Card::of(&gpu.device));
        threads.spawn("pm-screen", move || {
            crate::qos::set_interactive_qos();
            // Held until a picture holds it (`expect_picture`).
            let mut ready = None;
            for show in show {
                let Some(show) = show else {
                    ready = card.and_then(|card| Presenter::get(card).ok());
                    continue;
                };
                let mut state = far.state.lock().unwrap();
                while state.drawn < show.at {
                    state = far.moved.wait(state).unwrap();
                }
                drop(state);
                show.run();
                drop(ready.take());
            }
        })?;
        Ok(Self {
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
            draws: 0,
            progress,
            watched,
            shows,
            expected: false,
        })
    }
    /// A first picture is being drawn: the device that shows it and its
    /// pipelines are made meanwhile.
    pub(crate) fn expect_picture(&mut self) {
        if !std::mem::replace(&mut self.expected, true) {
            let _ = self.shows.send(None);
        }
    }
    pub(crate) fn allocated_bytes(&self) -> u64 {
        pm_gpu::device::allocated_bytes(&self.device).unwrap_or(0)
    }
    /// The present of `picture` in `output` on `layer` (or offscreen).
    pub(crate) fn present(
        &mut self,
        picture: Drawn,
        mut params: crate::OverlayParams,
        mut output: Output,
        layer: Option<&Layer>,
        read: Readback,
        trace: Arc<Mutex<Trace>>,
    ) -> Present {
        // Drawn for two windows, it is the whole composition for each.
        if let Some((own, _)) = layer.and_then(|layer| layer.both.as_ref()) {
            output = *own;
            params.whole = 1;
        }
        Present {
            // One not drawn here (settled or uploaded) follows all work so far.
            at: picture.at.unwrap_or_else(|| self.mark_drawn(&picture.surface, None)),
            shows: self.shows.clone(),
            layer: layer.cloned(),
            picture,
            params,
            output,
            read,
            trace,
        }
    }
    /// Nothing is held between frames here.
    pub(crate) fn release_idle(&mut self) {}
    pub(crate) fn encode(&mut self, present: Present) -> Option<Submission> {
        present.ready()
    }
    /// `picture` drawn and kept, not presented.
    pub(crate) fn kept(
        &self,
        picture: Drawn,
        output: Output,
        trace: Arc<Mutex<Trace>>,
    ) -> Submission {
        let watched = self.watched.clone();
        let index = self.queue.submit([]);
        let work = move |done: Done| {
            watched.send((index, 0, Box::new(move |_, _| done.finish(true)))).ok();
        };
        Submission::new(picture, output, trace, false, Box::new(work))
    }
    #[cfg(test)]
    pub(crate) fn invalidate_submission(&self, submission: &mut Submission) {
        // As the others end: not on the thread that submits.
        submission.work = Mutex::new(Some(Box::new(|done| {
            std::thread::spawn(move || done.finish(false));
        })));
    }
    /// Counts a frame drawn into `surface`, which others may sample once the
    /// GPU has drawn it (and all submitted before it), and notes in `trace`
    /// its own GPU time.
    pub(crate) fn mark_drawn(
        &mut self,
        surface: &Surface,
        trace: Option<&Arc<Mutex<Trace>>>,
    ) -> u64 {
        self.draws += 1;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        surface.shared.ready(&mut encoder);
        let index = self.queue.submit([encoder.finish()]);
        let note = super::frame_time(trace.cloned());
        self.watched.send((index, self.draws, Box::new(note))).ok();
        self.draws
    }
    /// Notes in `trace` the GPU time of each piece of a frame the renderer
    /// submits in several: the GPU is drawing the first long before the
    /// frame's last submission.
    pub(crate) fn time_pieces(&self, trace: &Arc<Mutex<Trace>>) -> pm_render::slices::OnPiece {
        let (queue, watched, trace) = (self.queue.clone(), self.watched.clone(), trace.clone());
        Box::new(move |took| {
            let submitted = now() - took.as_secs_f64();
            let note = super::piece_time(trace.clone(), submitted);
            watched.send((queue.submit([]), 0, Box::new(note))).ok();
        })
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        // A present that still waits is let go: what it waits for may be of
        // a device that is gone.
        self.progress.state.lock().unwrap().drawn = u64::MAX;
        self.progress.moved.notify_all();
    }
}

/// All it takes to put a drawn picture in a viewer's slot, on any thread.
pub(crate) struct Present {
    picture: Drawn,
    at: u64,
    shows: mpsc::Sender<Option<Show>>,
    layer: Option<Layer>,
    params: crate::OverlayParams,
    output: Output,
    read: Readback,
    pub(crate) trace: Arc<Mutex<Trace>>,
}
impl Present {
    /// Ready to be submitted. Nothing here waits for a display.
    pub(crate) fn ready(self) -> Option<Submission> {
        let Self {
            picture,
            at,
            shows,
            layer,
            mut params,
            output,
            read,
            trace,
        } = self;
        params.aim(picture.size, output);
        {
            let mut t = trace.lock().unwrap();
            t.drawable_asked = now();
            t.drawable_acquired = t.drawable_asked;
            t.encode_end = t.drawable_asked;
        }
        let (surface, time) = (picture.surface.clone(), picture.time);
        let work = move |done: Done| {
            shows
                .send(Some(Show {
                    surface,
                    at,
                    layer,
                    params,
                    output,
                    read,
                    time,
                    done,
                }))
                .ok();
        };
        let reads = read != Readback::None;
        Some(Submission::new(picture, output, trace, reads, Box::new(work)))
    }
}
/// A present for the screen thread.
struct Show {
    surface: Arc<Surface>,
    at: u64,
    layer: Option<Layer>,
    params: crate::OverlayParams,
    output: Output,
    read: Readback,
    time: Ticks,
    done: Done,
}
impl Show {
    fn run(self) {
        self.done.trace.lock().unwrap().gpu_start = now();
        let drawn = self.draw();
        if let Err(error) = &drawn {
            eprintln!("Viewer present: {error:#}");
        }
        if let Some(Layer { stamp, both: Some((_, beside)), .. }) = &self.layer
            && let Err(error) = self.draw_beside(beside, *stamp)
        {
            eprintln!("Popout present: {error:#}");
        }
        let Self { surface, done, .. } = self;
        // The engine may draw into it again as soon as this is said.
        drop(surface);
        done.finish(drawn.is_ok());
    }
    /// The same picture for the second window, after the viewer has its own.
    fn draw_beside(&self, beside: &Beside, stamp: Stamp) -> Result<()> {
        let presenter = Presenter::get(self.surface.shared.card())?;
        let source = self.surface.on(&presenter)?;
        let output = beside.output;
        let target = beside.slot.free(&presenter, Size::new(output.width, output.height))?;
        let mut params = crate::OverlayParams {
            output: self.params.output,
            range: self.params.range,
            whole: 1,
            ..beside.overlays.params()
        };
        params.aim(self.surface.size, output);
        let mut encoder = presenter.gpu.device.create_command_encoder(&Default::default());
        let view = &target.picture.view;
        presenter.draw(&mut encoder, &presenter.window, &source, &params, view);
        target.picture.ready(&mut encoder);
        presenter.finish(encoder)?;
        beside.slot.publish(Shown {
            picture: target,
            due: self.done.due,
            stamp,
            time: self.time,
            output,
            lent: None,
        });
        beside.told.try_send(()).ok();
        Ok(())
    }
    fn draw(&self) -> Result<()> {
        let presenter = Presenter::get(self.surface.shared.card())?;
        let source = self.surface.on(&presenter)?;
        let size = Size::new(self.output.width, self.output.height);
        let mut encoder = presenter.gpu.device.create_command_encoder(&Default::default());
        let shown = match &self.layer {
            Some(layer) => {
                let target = layer.slot.free(&presenter, size)?;
                presenter.draw(
                    &mut encoder,
                    &presenter.window,
                    &source,
                    &self.params,
                    &target.picture.view,
                );
                target.picture.ready(&mut encoder);
                Some((layer, target))
            }
            None => None,
        };
        let mut read = |params: &crate::OverlayParams| {
            presenter.draw_to_read(&mut encoder, &presenter.layer, &source, params, size)
        };
        let unclipped = (self.read == Readback::Capture).then(|| self.params.unclipped()).flatten();
        let presented = (cfg!(test) && unclipped.is_some()).then(|| read(&self.params));
        let readback =
            (self.read != Readback::None).then(|| read(unclipped.as_ref().unwrap_or(&self.params)));
        presenter.finish(encoder)?;
        for (reading, bytes) in [
            (readback, &self.done.readback),
            (presented, &self.done.presented),
        ] {
            if let Some(reading) = reading {
                let _ = bytes.set(presenter.bytes(&reading)?);
            }
        }
        if let Some((layer, picture)) = shown {
            layer.slot.publish(Shown {
                picture,
                due: self.done.due,
                stamp: layer.stamp,
                time: self.time,
                output: self.output,
                lent: None,
            });
        }
        Ok(())
    }
}

/// How a submitted frame ends.
pub(super) struct Done {
    due: Option<f64>,
    trace: Arc<Mutex<Trace>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    readback: Arc<OnceLock<Vec<u8>>>,
    presented: Arc<OnceLock<Vec<u8>>>,
    ended: Arc<(Mutex<Option<bool>>, Condvar)>,
    #[cfg(test)]
    before_completed: Option<CompletionHook>,
}
impl Done {
    fn finish(self, ok: bool) {
        #[cfg(test)]
        if let Some(hook) = &self.before_completed {
            hook(ok);
        }
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(
            super::LATE_COMPLETION_MS.load(Ordering::Relaxed),
        ));
        {
            let mut t = self.trace.lock().unwrap();
            t.gpu_done = now();
            t.completed = t.gpu_done;
            t.gpu_ok = ok;
        }
        *self.ended.0.lock().unwrap() = Some(ok);
        self.ended.1.notify_all();
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}
pub(super) type Work = Box<dyn FnOnce(Done) + Send>;
impl Submission {
    fn new(
        picture: Drawn,
        output: Output,
        trace: Arc<Mutex<Trace>>,
        reads: bool,
        work: Work,
    ) -> Self {
        Self {
            trace,
            surface: picture.surface,
            readback: reads.then(Arc::default),
            presented: Arc::default(),
            #[cfg(test)]
            before_completed: None,
            width: output.width,
            height: output.height,
            failures: picture.failures,
            stand_ins: picture.stand_ins,
            compat_late: picture.compat_late,
            work: Mutex::new(Some(work)),
            ended: Arc::default(),
        }
    }
    /// Whether a display takes it at its own pace. The window asks for its
    /// pictures here: a frame is done when the card is.
    pub(crate) fn on_layer(&self) -> bool {
        false
    }
    /// The bytes read back, once it is complete.
    pub(crate) fn read_back(&self) -> &[u8] {
        self.readback.as_ref().and_then(|b| b.get()).map_or(&[], Vec::as_slice)
    }
    #[cfg(test)]
    pub(crate) fn presented_back(&self) -> Option<&[u8]> {
        self.presented.get().map(Vec::as_slice)
    }
    pub fn submit_notifying(&self, due: Option<f64>, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        let Some(work) = self.work.lock().unwrap().take() else {
            return;
        };
        {
            let mut t = self.trace.lock().unwrap();
            t.commit = now();
            t.scheduled = t.commit;
            t.present_requested = t.commit;
        }
        work(Done {
            due,
            trace: self.trace.clone(),
            wake,
            readback: self.readback.clone().unwrap_or_default(),
            presented: self.presented.clone(),
            ended: self.ended.clone(),
            #[cfg(test)]
            before_completed: self.before_completed.clone(),
        });
    }
    pub fn complete(&self) -> Result<()> {
        let mut ended = self.ended.0.lock().unwrap();
        while ended.is_none() {
            ended = self.ended.1.wait(ended).unwrap();
        }
        if *ended != Some(true) {
            bail!("the picture could not be presented");
        }
        Ok(())
    }
}
