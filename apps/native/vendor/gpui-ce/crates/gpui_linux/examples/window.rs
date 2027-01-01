//! A window on Linux with everything the renderer has to draw, and a picture
//! that a thread of its own draws on the same device, painted without a copy. It says which
//! card it is on, what the last pointer, wheel and key events were, and every
//! five seconds how many frames it drew and what each cost the main thread.
//!
//! `cargo run -p gpui_ce_linux --example window`, in a Wayland or X11 session.
use std::{
    borrow::Cow,
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    time::Instant,
};

use gpui::{
    App, AppContext as _, Bounds, BoxShadow, ClipboardEntry, ClipboardItem, Context, DevicePixels,
    Entity, ExternalPaths, FocusHandle, Hsla, Image, ImageFormat, InteractiveElement as _,
    IntoElement, LinuxWindowBackground, MouseButton, ParentElement as _, PathBuilder, Pixels,
    Point, Render, RenderImage, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Window,
    WindowBounds, WindowOptions, canvas, div, hsla, img, linear_color_stop, linear_gradient, point,
    px, rgb, size,
};
use gpui_wgpu::{WgpuContextHandle, wgpu};

const PICTURE: (u32, u32) = (1920, 1080);

const PICTURE_SHADER: &str = "
struct Time { seconds: f32 }
@group(0) @binding(0) var<uniform> time: Time;
@vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}
@fragment fn fragment(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let p = at.xy / vec2f(1920.0, 1080.0);
    let bar = smoothstep(0.02, 0.0, abs(p.x - fract(time.seconds * 0.25)));
    let sky = mix(vec3f(0.10, 0.12, 0.25), vec3f(0.95, 0.45, 0.25), p.y);
    return vec4f(mix(sky, vec3f(1.0), bar), 1.0);
}";

/// Another part of the program: draws a picture on a thread of its own each time one is
/// asked for, into a texture nobody shows.
struct Painter {
    ask: Sender<()>,
    newest: Arc<Mutex<Option<Arc<wgpu::Texture>>>>,
}

impl Painter {
    fn new(gpu: WgpuContextHandle) -> Self {
        let (ask, asked) = channel::<()>();
        let newest = Arc::<Mutex<Option<Arc<wgpu::Texture>>>>::default();
        let slot = newest.clone();
        std::thread::spawn(move || {
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let device = gpu.device();
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("picture"),
                source: wgpu::ShaderSource::Wgsl(PICTURE_SHADER.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("picture"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: None,
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: None,
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            let seconds = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("time"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("time"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: seconds.as_entire_binding(),
                }],
            });
            let mut pool = Vec::<Arc<wgpu::Texture>>::new();
            let start = Instant::now();
            while asked.recv().is_ok() {
                let texture = match pool.iter().find(|texture| Arc::strong_count(texture) == 1) {
                    Some(free) => free.clone(),
                    None => {
                        pool.push(Arc::new(device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("picture"),
                            size: wgpu::Extent3d {
                                width: PICTURE.0,
                                height: PICTURE.1,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })));
                        pool[pool.len() - 1].clone()
                    }
                };
                let now = start.elapsed().as_secs_f32();
                gpu.queue().write_buffer(&seconds, 0, &now.to_ne_bytes());
                let view = texture.create_view(&Default::default());
                let mut encoder = device.create_command_encoder(&Default::default());
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("picture"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: Default::default(),
                        })],
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.draw(0..3, 0..1);
                }
                gpu.queue().submit([encoder.finish()]);
                *slot.lock().unwrap() = Some(texture);
            }
        });
        Self { ask, newest }
    }
}

/// The picture alone, so that a new one draws nothing else again.
struct Picture(Painter);

impl Render for Picture {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        let _ = self.0.ask.send(());
        let newest = self.0.newest.lock().unwrap().clone();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if let Some(texture) = newest {
                    let size = size(PICTURE.0, PICTURE.1).map(|side| DevicePixels(side as i32));
                    window.paint_texture(bounds, texture, size);
                }
            },
        )
        .size_full()
    }
}

/// Frames drawn and the main thread's time, said every five seconds.
struct Meter {
    since: Instant,
    frames: u32,
    cpu: f64,
}

impl Meter {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            cpu: thread_seconds(),
        }
    }

    fn frame(&mut self) {
        self.frames += 1;
        let seconds = self.since.elapsed().as_secs_f64();
        if seconds >= 5.0 {
            println!(
                "{:.1} frames a second, {:.2} ms of the main thread each",
                f64::from(self.frames) / seconds,
                (thread_seconds() - self.cpu) * 1000.0 / f64::from(self.frames),
            );
            *self = Self::new();
        }
    }
}

fn thread_seconds() -> f64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the call only writes the time it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
}

fn count_frames(mut meter: Meter, window: &Window) {
    window.on_next_frame(move |window, _| {
        meter.frame();
        count_frames(meter, window);
    });
}

struct Everything {
    card: String,
    picture: Entity<Picture>,
    photo: Arc<RenderImage>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    pointer: String,
    wheel: String,
    key: String,
}

impl Everything {
    fn heard(&mut self, what: fn(&mut Self) -> &mut String, said: String, cx: &mut Context<Self>) {
        println!("{said}");
        *what(self) = said;
        cx.notify();
    }
}

fn card(title: &'static str, content: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded(px(18.0))
        .rounded_smoothing_ios()
        .border_1()
        .border_color(rgb(0x3a3d46))
        .bg(rgb(0x1d1f25))
        .shadow(vec![BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.5).into(),
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(16.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .child(div().text_sm().text_color(rgb(0x9aa0ad)).child(title))
        .child(content)
}

fn paths(bounds: Bounds<Pixels>, window: &mut Window) {
    let at = |x: f32, y: f32| -> Point<Pixels> {
        bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
    };
    let mut star = PathBuilder::fill();
    for i in 0..5 {
        let turn = i as f32 * 0.8 * std::f32::consts::PI;
        let corner = at(0.27, 0.5) + point(px(turn.sin() * 42.0), px(turn.cos() * -42.0));
        if i == 0 {
            star.move_to(corner);
        } else {
            star.line_to(corner);
        }
    }
    star.close();
    if let Ok(star) = star.build() {
        let fill = linear_gradient(
            135.0,
            linear_color_stop(rgb(0xffd166), 0.0),
            linear_color_stop(rgb(0xef476f), 1.0),
        );
        window.paint_path(star, fill);
    }
    let mut wave = PathBuilder::stroke(px(4.0));
    wave.move_to(at(0.5, 0.7));
    wave.cubic_bezier_to(at(0.95, 0.3), at(0.65, -0.2), at(0.8, 1.2));
    if let Ok(wave) = wave.build() {
        window.paint_path(wave, rgb(0x06d6a0));
    }
}

/// The right half is erased down to what is behind the window.
fn erased(bounds: Bounds<Pixels>, window: &mut Window) {
    let hole = Bounds::new(
        bounds.origin + point(bounds.size.width * 0.5, px(10.0)),
        size(bounds.size.width * 0.4, bounds.size.height - px(20.0)),
    );
    window.erase_quad(hole, px(14.0), 0.6);
}

impl Render for Everything {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let block = |color: u32| {
            div()
                .absolute()
                .size(px(56.0))
                .rounded(px(12.0))
                .bg(rgb(color))
        };
        let rows = (0..40).map(|row| {
            let hue = row as f32 / 40.0;
            div()
                .flex_none()
                .h(px(24.0))
                .px_2()
                .rounded(px(6.0))
                .bg(Hsla::from(hsla(hue, 0.5, 0.35, 1.0)))
                .child(format!("Row {row}"))
        });
        div()
            .id("everything")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .p_4()
            .bg(rgb(0x121317))
            .text_color(rgb(0xf2f3f5))
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                this.heard(|t| &mut t.pointer, format!("move {:?}", event.position), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    let said = format!("press {:?} at {:?}", event.button, event.position);
                    this.heard(|t| &mut t.pointer, said, cx);
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                this.heard(|t| &mut t.wheel, format!("wheel {:?}", event.delta), cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                let said = format!("key {key}, types {:?}", key.key_char);
                this.heard(|t| &mut t.key, said, cx);
                if key.modifiers.control {
                    clipboard(&key.key, cx);
                }
            }))
            .child(div().text_xl().child(format!("Powermove on {}", self.card)))
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(card(
                        "Border, shadow, smooth corners",
                        div()
                            .size(px(110.0))
                            .rounded(px(28.0))
                            .rounded_smoothing_ios()
                            .border_4()
                            .border_color(rgb(0x118ab2))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(rgb(0x5e60ce), 0.0),
                                linear_color_stop(rgb(0x7400b8), 1.0),
                            )),
                    ))
                    .child(card(
                        "Paths",
                        canvas(|_, _, _| (), |bounds, _, window, _| paths(bounds, window))
                            .w(px(220.0))
                            .h(px(110.0)),
                    ))
                    .child(card(
                        "Image",
                        img(self.photo.clone()).size(px(110.0)).rounded(px(6.0)),
                    ))
                    .child(card(
                        "Erased",
                        div()
                            .w(px(150.0))
                            .h(px(110.0))
                            .rounded(px(6.0))
                            .bg(rgb(0xf2f3f5))
                            .child(
                                canvas(|_, _, _| (), |bounds, _, window, _| erased(bounds, window))
                                    .size_full(),
                            ),
                    ))
                    .child(card(
                        "Half opaque, as a group",
                        div()
                            .relative()
                            .w(px(130.0))
                            .h(px(110.0))
                            .opacity(0.5)
                            .child(block(0xef476f).left(px(10.0)).top(px(10.0)))
                            .child(block(0xffd166).left(px(40.0)).top(px(40.0))),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .child(card(
                        "Scrolls",
                        div()
                            .id("rows")
                            .flex()
                            .flex_col()
                            .gap_1()
                            .w(px(200.0))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .scroll_edge_fade_y(px(32.0))
                            .children(rows),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().flex_1().min_h_0().child(self.picture.clone()))
                            .child(self.pointer.clone())
                            .child(self.wheel.clone())
                            .child(self.key.clone()),
                    ),
            )
    }
}

/// A picture with an edge in each corner, so that a flip or a swap of
/// channels shows.
/// Ctrl+C copies this program's file, Ctrl+X a drawing, and Ctrl+V says what
/// is there, for a second window of this program to try.
fn clipboard(key: &str, cx: &mut App) {
    let entry = match key {
        "c" => ClipboardEntry::ExternalPaths(ExternalPaths(
            std::env::current_exe().into_iter().collect(),
        )),
        "x" => ClipboardEntry::Image(Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec())),
        "v" => {
            println!("clipboard {:?}", cx.read_from_clipboard());
            return;
        }
        _ => return,
    };
    cx.write_to_clipboard(ClipboardItem {
        entries: vec![entry],
    });
}

fn photo() -> Arc<RenderImage> {
    let pixels = image::RgbaImage::from_fn(110, 110, |x, y| {
        // GPUI's pictures are BGRA.
        image::Rgba(match (x < 55, y < 55) {
            (true, true) => [40, 40, 230, 255],
            (false, true) => [40, 200, 40, 255],
            (true, false) => [230, 80, 40, 255],
            (false, false) => [(x * 2) as u8, (y * 2) as u8, 255, 255],
        })
    });
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

fn main() {
    gpui::Application::with_platform(gpui_ce_linux::current_platform(false)).run(|cx: &mut App| {
        // The font the app ships, as the app adds it.
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(include_bytes!(
                "../../../../../../../engine/crates/pm-text/fonts/inter/InterVariable.ttf"
            ))])
            .expect("Inter");
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Point::default(),
                size(px(1280.0), px(800.0)),
            ))),
            linux_window_background: LinuxWindowBackground::Transparent,
            app_id: Some("powermove-window".into()),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let context = WgpuContextHandle::from_window(window).expect("a GPU context");
            let info = context.adapter_info();
            println!("{} ({:?}, {})", info.name, info.backend, info.driver_info);
            count_frames(Meter::new(), window);
            let picture = cx.new(|_| Picture(Painter::new(context.clone())));
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                Everything {
                    card: info.name.clone(),
                    picture,
                    photo: photo(),
                    scroll: ScrollHandle::new(),
                    focus,
                    pointer: "no pointer yet".into(),
                    wheel: "no wheel yet".into(),
                    key: "no key yet".into(),
                }
            })
        })
        .expect("a window");
    });
}
