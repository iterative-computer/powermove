//! The engine's picture on the window's device, off the Mac: that it is the
//! export's, that playback puts every frame there, and what a heavy frame
//! costs the window. The window here is a device of its own without a screen.
#![cfg(target_os = "linux")]
use pm_engine_service::{
    screen::{ScreenPicture, Second},
    trace::now,
    *,
};
use pm_export::render::{ExportJob, MediaPaths, Unrestricted, plan_export_for, render_frame_reusing};
use pm_protocol::{
    clock::{SeekMode, TransportCommand as C},
    color::{OutputColor, Precision},
    common::{FrameRate, PlaybackRate, Size, TICKS_PER_SECOND, TickRange, Ticks},
    priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier},
    snapshot::SnapshotPixels,
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const SECONDS: i64 = 6;

fn clip() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../engine/fixtures/h264-aac.mp4")
}
fn snapshot(project: &Value) -> Snapshot {
    let value = pm_model::json::parse(&project.to_string()).unwrap();
    #[cfg(feature = "kernel")]
    {
        pm_kernel::document::DocumentStore::new_untitled(value).snapshot()
    }
    #[cfg(not(feature = "kernel"))]
    {
        Snapshot {
            doc_id: 7,
            revision: 1,
            document: Arc::new(pm_model::Document::new(
                Some(pm_model::canonical::canonical_project(value)),
                1,
            )),
        }
    }
}
fn still(value: f64) -> Value {
    json!({ "v": value, "kf": [], "expr": null })
}
/// A layer over the whole time, its middle moving across the picture.
fn layer(id: &str, kind: &str, size: Size, d: Value, fx: Value) -> Value {
    let (w, h) = (f64::from(size.width), f64::from(size.height));
    json!({
        "id": id, "type": kind, "name": id, "from": 0, "dur": SECONDS,
        "on": true, "solo": false, "mblur": false, "masks": [], "fx": fx, "d": d,
        "p": {
            "position.x": { "v": w * 0.25, "expr": null, "kf": [
                { "t": 0, "v": w * 0.25, "e": "linear" },
                { "t": SECONDS, "v": w * 0.75, "e": "linear" },
            ] },
            "position.y": still(h / 2.), "anchor.x": still(0.), "anchor.y": still(0.),
            "scale.x": still(100.), "scale.y": still(100.),
            "rotation": still(20.), "opacity": still(80.),
        },
    })
}
fn rect(id: &str, size: Size, color: &str, side: u32, fx: Value) -> Value {
    let d = json!({ "shape": "rect", "w": side, "h": side, "radius": side / 8, "color": color });
    layer(id, "shape", size, d, fx)
}
/// Moving shapes, one of them glowing, over a clip that fills the picture.
fn project(size: Size, fps: u32) -> Value {
    let (w, h) = (size.width, size.height);
    let glow = json!([{ "id": "g", "type": "glow", "on": true, "p": {
        "threshold": still(20.), "radius": still(60.), "intensity": still(90.),
    } }]);
    let mut film = layer(
        "film",
        "video",
        size,
        json!({ "asset": "clip", "trim": 0, "speed": 1, "w": w, "h": h }),
        json!([]),
    );
    film["p"]["position.x"] = still(f64::from(w) / 2.);
    film["p"]["rotation"] = still(0.);
    json!({
        "id": "P", "name": "P", "compId": "C", "compName": "C",
        "w": w, "h": h, "fps": fps, "dur": SECONDS, "bg": "#1C4A7E",
        "layers": [
            rect("red", size, "#E83A5E", h / 3, json!([])),
            rect("glowing", size, "#38C172", h / 2, glow),
            film,
        ],
        "comps": {}, "markers": [], "work": [0, SECONDS], "params": {},
        "assets": { "clip": { "id": "clip", "type": "video", "name": "clip", "w": w, "h": h, "dur": 3 } },
    })
}
fn output(size: Size) -> Output {
    Output {
        width: size.width,
        height: size.height,
        display: 0,
        headroom: 1.,
        crop: None,
    }
}
fn viewer(service: &EngineService, project: &Value, size: Size, fps: u32) -> Viewer {
    let snapshot = snapshot(project);
    let mut media = MediaCatalog::default();
    media.originals.insert("clip".into(), clip());
    service
        .viewer(ViewerConfig {
            composition: snapshot.open_comp().unwrap(),
            snapshot,
            media,
            output: output(size),
            rate: pm_time::Rate::new(fps.into(), 1).unwrap(),
            end: Some(SECONDS * TICKS_PER_SECOND),
            audio: false,
        })
        .unwrap()
}
fn service() -> EngineService {
    service_on(pm_gpu::Gpu::new("engine").unwrap())
}
fn service_on(gpu: pm_gpu::Gpu) -> EngineService {
    println!("engine on {}", gpu.info.name);
    EngineService::start(gpu).unwrap()
}
fn ticks(frame: i64, fps: u32) -> Ticks {
    Ticks::new(frame * TICKS_PER_SECOND / i64::from(fps)).unwrap()
}
/// The settled picture of `time` on the window's device.
fn settled(viewer: &Viewer, window: &Window, time: Ticks) -> ScreenPicture {
    viewer.command(C::Seek { time, mode: SeekMode::Exact }).unwrap();
    let start = Instant::now();
    loop {
        let status = viewer.status();
        assert_eq!(status.error, None);
        let stamp = viewer.stamp();
        let done = |f: &FrameReport| f.settled && f.time == time && Some(f.stamp) == stamp;
        if status.frame.as_ref().is_some_and(done)
            && let Some(picture) = viewer.screen_picture(&window.gpu.device)
            && Some(picture.stamp) == stamp
        {
            assert!(status.layer_failures.is_empty(), "{:?}", status.layer_failures);
            assert_eq!(picture.time, time);
            return picture;
        }
        assert!(start.elapsed() < Duration::from_secs(240), "no picture: {status:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}
/// `project` at `time` as `pm-frames` and an export to PNG have it.
fn exported(project: &Value, size: Size, fps: u32, time: Ticks) -> Vec<u8> {
    let mut media = MediaPaths::default();
    media.insert("clip", clip());
    let document = snapshot(project).document;
    let job = ExportJob {
        composition: snapshot(project).open_comp().unwrap(),
        document,
        settings: ExportSettings {
            format: ExportFormat::PngSequence { sixteen_bit: false },
            alpha: AlphaOutput::None,
            quality: QualityTier::High,
            size,
            frame_rate: FrameRate::new(fps.into(), 1),
            range: TickRange { start: Ticks::ZERO, end: ticks(SECONDS * i64::from(fps), fps) },
            audio: false,
            audio_index_playhead: None,
            motion_blur: true,
            color: OutputColor::SrgbImage,
            precision: Precision::Float16,
            dither: false,
            draft_from_proxies: false,
            delivery: Default::default(),
        },
        media: Arc::new(media),
        destination: "export".into(),
        overwrite: pm_export::Overwrite::Fail,
        mode: None,
        seed: 1,
    };
    let gpu = pm_gpu::Gpu::new("export").unwrap();
    let mut renderer = pm_render::Renderer::new(gpu.device, gpu.queue);
    renderer.set_document_effects(&job.document, &[]).unwrap();
    let plan = plan_export_for(&job, &renderer).unwrap();
    let frame = render_frame_reusing(
        &mut renderer,
        &plan.document,
        &job.composition,
        time,
        &plan.request,
        &job.media,
        &Unrestricted,
        0,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(frame.failures.is_empty(), "{:?}", frame.failures);
    pm_export::raster::encode_rgba8_f32(&frame.rgba, SnapshotPixels::Opaque)
}

/// A window's device, and what it draws in each of its frames.
struct Window {
    gpu: pm_gpu::Gpu,
    target: wgpu::Texture,
    pipeline: wgpu::RenderPipeline,
}
impl Window {
    fn new() -> Self {
        Self::on(pm_gpu::Gpu::new("window").unwrap())
    }
    fn on(gpu: pm_gpu::Gpu) -> Self {
        println!("window on {}", gpu.info.name);
        let device = &gpu.device;
        // The picture, then forty sheets of an interface over all of it.
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var picture: texture_2d<f32>;
                struct At { @builtin(position) at: vec4f, @location(0) @interpolate(flat) sheet: u32 }
                @vertex fn vs(@builtin(vertex_index) i: u32, @builtin(instance_index) sheet: u32) -> At {
                    return At(vec4f(f32(i & 1) * 4 - 1, f32(i >> 1) * 4 - 1, 0, 1), sheet);
                }
                @fragment fn fs(in: At) -> @location(0) vec4f {
                    let size = textureDimensions(picture);
                    let color = textureLoad(picture, vec2u(in.at.xy) % size, 0);
                    return select(vec4f(color.bgr, 0.02), color, in.sheet == 0);
                }"
                .into(),
            ),
        });
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 2560, height: 1600, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Self { gpu, target, pipeline }
    }
    /// Draws a frame of the window and waits until the card has.
    fn draw(&self, picture: &ScreenPicture) {
        let device = &self.gpu.device;
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(
                    &picture.texture.create_view(&Default::default()),
                ),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.target.create_view(&Default::default()),
                depth_slice: None,
                resolve_target: None,
                ops: Default::default(),
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..41);
        drop(pass);
        let index = self.gpu.queue.submit([encoder.finish()]);
        device
            .poll(wgpu::PollType::Wait { submission_index: Some(index), timeout: None })
            .unwrap();
    }
    /// The picture's RGBA8, read on the window's device.
    fn read(&self, picture: &ScreenPicture) -> Vec<u8> {
        let (device, size) = (&self.gpu.device, picture.texture.size());
        // What the window paints may only be sampled.
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                "@group(0) @binding(0) var picture: texture_2d<f32>;
                @group(0) @binding(1) var<storage, read_write> out: array<u32>;
                @compute @workgroup_size(8, 8) fn read(@builtin(global_invocation_id) id: vec3u) {
                    let size = textureDimensions(picture);
                    if all(id.xy < size) {
                        out[id.y * size.x + id.x] = pack4x8unorm(textureLoad(picture, id.xy, 0));
                    }
                }"
                .into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(size.width) * u64::from(size.height) * 4,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let read = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &picture.texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry { binding: 1, resource: out.as_entire_binding() },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
        drop(pass);
        encoder.copy_buffer_to_buffer(&out, 0, &read, 0, out.size());
        self.gpu.queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |mapped| mapped.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        read.slice(..).get_mapped_range().unwrap().to_vec()
    }
}

/// What a run of window frames saw.
#[derive(Default)]
struct Seen {
    /// The frames of the composition, each at its first showing.
    frames: Vec<i64>,
    /// Those of a second window.
    beside: Vec<i64>,
    /// From a window frame's start until the card had drawn it, in ms.
    took: Vec<f64>,
}
impl Seen {
    fn worst(&mut self) -> String {
        self.took.sort_by(f64::total_cmp);
        let at = |share: f64| self.took[((self.took.len() - 1) as f64 * share) as usize];
        format!("half in {:.1} ms, 99 % in {:.1}, all in {:.1}", at(0.5), at(0.99), at(1.))
    }
}
/// Draws the window `hz` times a second, as the app does, until `until`.
fn look(viewer: &Viewer, window: &Window, hz: u32, fps: u32, until: impl Fn(&Seen) -> bool) -> Seen {
    look_at(viewer, window, None, hz, fps, until)
}
/// And a second window, as often.
fn look_at(
    viewer: &Viewer,
    window: &Window,
    second: Option<&Second>,
    hz: u32,
    fps: u32,
    until: impl Fn(&Seen) -> bool,
) -> Seen {
    let frame_of = |picture: &ScreenPicture| {
        (picture.time.get() * i64::from(fps) + TICKS_PER_SECOND / 2) / TICKS_PER_SECOND
    };
    let interval = 1. / f64::from(hz);
    let (mut seen, mut next) = (Seen::default(), now());
    let limit = now() + 40.;
    while !until(&seen) {
        next += interval;
        let wait = next - now();
        if wait > 0. {
            std::thread::sleep(Duration::from_secs_f64(wait));
        } else {
            next = now();
        }
        let start = now();
        assert!(start < limit, "{} frames in 40 s", seen.frames.len());
        viewer.try_playback_tick(Some((next + interval, interval)));
        if let Some(picture) = viewer.screen_picture(&window.gpu.device) {
            let frame = frame_of(&picture);
            if seen.frames.last() != Some(&frame) {
                seen.frames.push(frame);
            }
            window.draw(&picture);
            seen.took.push((now() - start) * 1e3);
        }
        if let Some(picture) = second.and_then(|second| second.picture(&window.gpu.device)) {
            let frame = frame_of(&picture);
            if seen.beside.last() != Some(&frame) {
                seen.beside.push(frame);
            }
        }
    }
    seen
}

#[test]
fn the_windows_picture_is_the_exports() {
    let (size, fps) = (Size::new(1920, 1080), 30);
    let project = project(size, fps);
    let (service, window) = (service(), Window::new());
    let viewer = viewer(&service, &project, size, fps);
    for frame in [0, 37, 75] {
        let time = ticks(frame, fps);
        let shown = window.read(&settled(&viewer, &window, time));
        let exported = exported(&project, size, fps, time);
        keep(&format!("window-{frame}"), size, &shown);
        keep(&format!("export-{frame}"), size, &exported);
        assert_eq!(shown.len(), exported.len());
        let apart = shown.iter().zip(&exported).map(|(a, b)| a.abs_diff(*b));
        let (worst, off) = (apart.clone().max().unwrap(), apart.filter(|d| *d > 0).count());
        println!("frame {frame}: {off} of {} values apart, by {worst} at most", shown.len());
        assert!(worst <= 1, "frame {frame}");
    }
}
/// What `future` has: wgpu's are done at once, off the web.
fn ready<T>(future: impl Future<Output = T>) -> T {
    let mut waits = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(future).poll(&mut waits) {
        std::task::Poll::Ready(value) => value,
        std::task::Poll::Pending => unreachable!("wgpu waits"),
    }
}
/// Whatever card the window is on, at first and later, the engine follows, and
/// an export stays on its own. Needs two: `VK_DRIVER_FILES` with the card's
/// driver and the software one's.
#[test]
fn the_engine_follows_the_window_to_another_card() {
    let instance = wgpu::Instance::default();
    let adapters = ready(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    if adapters.len() < 2 {
        return eprintln!("only one card here: nothing to follow");
    }
    let (size, fps) = (Size::new(640, 360), 30);
    let (project, time) = (project(size, fps), ticks(37, fps));
    let gpu = |at: usize| pm_gpu::Gpu::from_adapter(&adapters[at], "window").unwrap();
    let export = exported(&project, size, fps, time);
    for (first, then) in [(0, 1), (1, 0)] {
        let service = service_on(gpu(first));
        // As at the start of the app: the window opens on the other card.
        let window = Window::on(gpu(then));
        service.window_on(&window.gpu.device);
        let viewer = viewer(&service, &project, size, fps);
        let shows = |window: &Window, name: &str| {
            let shown = window.read(&settled(&viewer, window, time));
            keep(&format!("cards-{first}-{name}"), size, &shown);
            assert_eq!(viewer.no_picture(), None);
            let apart = shown.iter().zip(&export).map(|(a, b)| f64::from(a.abs_diff(*b)));
            let mean = apart.sum::<f64>() / shown.len() as f64;
            println!("on {}, {mean:.3} of 255 from the export's", window.gpu.info.name);
            assert!(mean < 1., "{mean}");
        };
        shows(&window, "start");
        // Later it moves to the engine's first card, and back.
        shows(&Window::on(gpu(first)), "moved");
        shows(&window, "back");
    }
}
/// A window on a card that shares nothing gets a sentence, until it is on
/// another.
#[test]
fn a_window_that_can_have_no_picture_says_so() {
    let (size, fps) = (Size::new(640, 360), 30);
    let project = project(size, fps);
    let (service, window) = (service(), Window::new());
    let viewer = viewer(&service, &project, size, fps);
    settled(&viewer, &window, ticks(0, fps));
    let adapter = ready(wgpu::Instance::default().request_adapter(&Default::default())).unwrap();
    let (bare, _) = ready(adapter.request_device(&Default::default())).unwrap();
    assert!(viewer.screen_picture(&bare).is_none());
    assert!(viewer.no_picture().is_some());
    settled(&viewer, &window, ticks(12, fps));
    assert_eq!(viewer.no_picture(), None);
}
/// The popout's picture is the one a viewer of its size has, whatever the
/// editor's shows of it. Left alone, it is no longer drawn for.
#[test]
fn a_second_window_shows_the_viewers_picture() {
    let (size, small, fps) = (Size::new(1920, 1080), Size::new(960, 540), 30);
    let project = project(size, fps);
    let (service, window) = (service(), Window::new());
    let time = ticks(37, fps);
    let alone = |size| window.read(&settled(&viewer(&service, &project, size, fps), &window, time));
    let (large, little) = (alone(size), alone(small));
    let worst = |a: &[u8], b: &[u8]| {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
    };
    let viewer = viewer(&service, &project, small, fps);
    let second = Second::default();
    let beside = || Some(second.sized(output(size), OverlayGeometry::default()));
    viewer.beside(beside()).unwrap();
    let theirs = |shown: &ScreenPicture| {
        let start = Instant::now();
        loop {
            match second.picture(&window.gpu.device) {
                Some(picture) if picture.stamp == shown.stamp => break window.read(&picture),
                _ => assert!(start.elapsed() < Duration::from_secs(5), "nothing for the popout"),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let both = || taking(&second, &window, || settled(&viewer, &window, time));
    let shown = both();
    keep("beside-viewer", small, &window.read(&shown));
    keep("beside-popout", size, &theirs(&shown));
    assert!(worst(&theirs(&shown), &large) <= 1, "the popout's");

    // Zoomed in, the editor's is the middle of the same picture.
    let crop = Crop { x: 480, y: 270, canvas_width: 1920, canvas_height: 1080 };
    viewer.configure(Output { crop: Some(crop), ..output(small) }).unwrap();
    let shown = both();
    let middle: Vec<u8> = (270..810)
        .flat_map(|y| &large[(y * 1920 + 480) * 4..(y * 1920 + 1440) * 4])
        .copied()
        .collect();
    keep("beside-zoomed", small, &window.read(&shown));
    assert!(worst(&window.read(&shown), &middle) <= 1, "the zoomed viewer's");
    assert!(worst(&theirs(&shown), &large) <= 1, "the popout's beside a zoomed viewer");

    // Nobody takes its next picture: the one after is the viewer's alone.
    viewer.configure(output(small)).unwrap();
    settled(&viewer, &window, ticks(12, fps));
    std::thread::sleep(Duration::from_millis(400));
    let shown = settled(&viewer, &window, time);
    assert!(second.missed());
    assert!(worst(&window.read(&shown), &little) <= 1, "the viewer's alone");
    viewer.beside(beside()).unwrap();
    assert!(!second.missed());
    assert!(worst(&theirs(&both()), &large) <= 1, "woken");
    viewer.beside(None).unwrap();
    assert!(worst(&window.read(&settled(&viewer, &window, time)), &little) <= 1, "closed");
}
/// A PNG in `PM_SCREEN_OUT`, for eyes.
fn keep(name: &str, size: Size, rgba: &[u8]) {
    let Some(out) = std::env::var_os("PM_SCREEN_OUT") else { return };
    let file = std::fs::File::create(PathBuf::from(out).join(format!("{name}.png"))).unwrap();
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), size.width, size.height);
    png.set_color(png::ColorType::Rgba);
    png.write_header().unwrap().write_image_data(rgba).unwrap();
}

/// `then`, while a second window of `window`'s device takes its pictures.
fn taking<T>(second: &Second, window: &Window, then: impl FnOnce() -> T) -> T {
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                second.picture(&window.gpu.device);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let then = then();
        done.store(true, Ordering::Relaxed);
        then
    })
}

/// Five seconds of playback: every frame comes to the window, in order. And
/// to a `popout` of the composition's size, beside a viewer half as large.
fn plays(size: Size, fps: u32, hz: u32, popout: bool) {
    let (service, window) = (service(), Window::new());
    let shown = if popout { Size::new(size.width / 2, size.height / 2) } else { size };
    let viewer = viewer(&service, &project(size, fps), shown, fps);
    let second = popout.then(Second::default);
    if let Some(second) = &second {
        viewer.beside(Some(second.sized(output(size), OverlayGeometry::default()))).unwrap();
        taking(second, &window, || settled(&viewer, &window, Ticks::ZERO));
    } else {
        settled(&viewer, &window, Ticks::ZERO);
    }
    viewer.command(C::Play { rate: PlaybackRate::NORMAL }).unwrap();
    let last = 5 * i64::from(fps);
    let mut seen = look_at(&viewer, &window, second.as_ref(), hz, fps, |s| s.frames.last().is_some_and(|f| *f >= last));
    let status = viewer.status();
    assert_eq!(status.error, None);
    println!(
        "{}x{} at {fps} on {hz} Hz: {} frames up to {last}, {} over budget; a window frame: {}",
        size.width,
        size.height,
        seen.frames.len(),
        status.over_budget_frames,
        seen.worst()
    );
    assert_eq!(seen.frames, (0..=last).collect::<Vec<_>>());
    if second.is_some() {
        // Its last one may still be under way.
        seen.beside.truncate(last as usize);
        assert_eq!(seen.beside, (0..last).collect::<Vec<_>>());
    }
}
#[test]
fn five_seconds_of_hd_play_without_a_frame_left_out() {
    plays(Size::new(1920, 1080), 30, 60, false);
}
#[test]
fn five_seconds_of_4k_play_without_a_frame_left_out() {
    plays(Size::new(3840, 2160), 30, 60, false);
}
#[test]
fn five_seconds_play_in_two_windows_without_a_frame_left_out() {
    plays(Size::new(3840, 2160), 30, 60, true);
}
/// The popout's screen ticks a little faster than the viewer's, and not evenly:
/// in five seconds their frames pass each other once. Only there a picture may
/// be left out.
#[test]
fn a_second_screen_out_of_step_shows_every_picture() {
    let (size, fps, last) = (Size::new(960, 540), 60, 300);
    let (service, window) = (service(), Window::new());
    let viewer = viewer(&service, &project(size, fps), size, fps);
    let second = Second::default();
    viewer.beside(Some(second.sized(output(size), OverlayGeometry::default()))).unwrap();
    taking(&second, &window, || settled(&viewer, &window, Ticks::ZERO));
    viewer.command(C::Play { rate: PlaybackRate::NORMAL }).unwrap();
    let done = AtomicBool::new(false);
    let (seen, mut beside) = std::thread::scope(|scope| {
        let theirs = scope.spawn(|| {
            let (start, mut times) = (now(), Vec::new());
            for frame in 0.. {
                if done.load(Ordering::Relaxed) {
                    break;
                }
                let uneven = f64::from(frame % 3 - 1) * 0.002;
                let wait = start + f64::from(frame) / 60.2 + uneven - now();
                std::thread::sleep(Duration::from_secs_f64(wait.max(0.)));
                times.extend(second.picture(&window.gpu.device).map(|picture| picture.time));
            }
            times
        });
        let seen = look(&viewer, &window, 60, fps, |s| s.frames.last().is_some_and(|f| *f >= last));
        done.store(true, Ordering::Relaxed);
        (seen, theirs.join().unwrap())
    });
    beside.dedup();
    println!("{} of {} pictures on the second screen", beside.len(), seen.frames.len());
    assert!(seen.frames.len() > 290, "too slow here to tell");
    assert!(beside.is_sorted());
    assert!(beside.len() + 4 >= seen.frames.len());
}

/// By hand, alone on the card: what the window's frames take at 120 Hz while
/// nothing is drawn, and while each frame of the engine is a heavy one.
#[test]
#[ignore = "a measurement"]
fn a_window_beside_heavy_frames() {
    let (size, fps) = (Size::new(3840, 2160), 30);
    let glow = |radius: f64| {
        json!([{ "id": "g", "type": "glow", "on": true, "p": {
            "threshold": still(0.), "radius": still(radius), "intensity": still(90.),
        } }])
    };
    let mut glowing = project(size, fps);
    glowing["layers"] = (0..12)
        .map(|i| rect(&format!("glow{i}"), size, "#38C172", 1800, glow(400. - f64::from(i))))
        .collect();
    beside("light", &project(size, fps), size, fps);
    beside("glowing", &glowing, size, fps);
}
/// The same beside 3D. Its first picture waits for its programs to be made.
#[cfg(feature = "kernel")]
#[test]
#[ignore = "a measurement"]
fn a_window_beside_3d_frames() {
    let (size, fps) = (Size::new(3840, 2160), 30);
    beside("3D", &solid(size, fps), size, fps);
}
fn beside(name: &str, project: &Value, size: Size, fps: u32) {
    let window = Window::new();
    let service = service();
    let viewer = viewer(&service, project, size, fps);
    let start = Instant::now();
    settled(&viewer, &window, Ticks::ZERO);
    let first = start.elapsed().as_secs_f64();
    let for_seconds = |s: usize| move |seen: &Seen| seen.took.len() >= s * 120;
    let mut still = look(&viewer, &window, 120, fps, for_seconds(2));
    viewer.command(C::Play { rate: PlaybackRate::NORMAL }).unwrap();
    let mut playing = look(&viewer, &window, 120, fps, for_seconds(4));
    let status = viewer.status();
    println!(
        "{name}: the first after {first:.1} s; standing {}; playing {}; {} frames in 4 s, one took {:?} ms; {:?}",
        still.worst(),
        playing.worst(),
        playing.frames.len(),
        status.frame.and_then(|f| f.worker_to_completion_ms),
        status.error,
    );
}
/// A mirror and a floor in the sun, traced at the standard quality.
#[cfg(feature = "kernel")]
fn solid(size: Size, fps: u32) -> Value {
    use pm_scene3d::{schema::Role, service::new_layer};
    let mut comp = json!({
        "id": "C", "name": "C", "w": size.width, "h": size.height, "fps": fps, "dur": SECONDS,
        "bg": "#1C4A7E", "layers": [], "studioQuality": pm_scene3d::quality::standard(),
    });
    let add = |id, role, data, at: [f64; 3]| {
        let at = json!({ "position.x": at[0], "position.y": at[1], "position.z": at[2] });
        new_layer(&comp, id, id, role, data, at, true, None, 0.).unwrap()
    };
    let ball = |color: &str| {
        json!({ "object": {
            "source": { "primitive": "sphere", "parameters": { "radius": 1, "segments": 96 } },
            "material": { "p": { "color": color, "roughness": 0.1, "metalness": 1 } },
        } })
    };
    let layers = json!([
        add("camera", Role::Camera, json!({ "camera": { "p": { "fov": 41 } } }), [0., 0., 6.]),
        add("sun", Role::Light, json!({ "light": { "type": "sun", "p": { "intensity": 3 } } }), [2., 4., 3.]),
        add("one", Role::Object, ball("#F3F3F3"), [-1.2, 0., 0.]),
        add("two", Role::Object, ball("#E83A5E"), [1.2, 0., 0.]),
    ]);
    comp["layers"] = layers;
    json!({ "id": "P", "compId": "C", "comps": { "C": comp }, "assets": {} })
}
