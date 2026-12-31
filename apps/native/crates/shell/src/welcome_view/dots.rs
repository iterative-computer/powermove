//! Onboarding's dots (`dots.metal`), drawn into GPUI textures as the stage's
//! light is: the prompt box's rings, and the editor in dots while it is
//! built. A layout is a coarse picture of the editor (its panels, clips and
//! frames, never words); while an editor is being built one layout gives way
//! to the next.
use gpui::{NativeTexture, TextureLease, Window};
use metal::*;
use std::sync::{Arc, mpsc};

/// The editor the layouts draw, in its own points, and the dots over it.
pub const EDITOR: (f32, f32) = (1774., 1244.);
const COLUMNS: usize = 111;
const ROWS: usize = 78;
pub const DOTS: usize = COLUMNS * ROWS;
/// A change of layout, start to end, and the rest before the next.
pub const MORPH_SECONDS: f64 = 1.34;
pub const REST_SECONDS: f64 = 0.95;
/// The dots leaving, panel by panel.
pub const LEAVE_SECONDS: f64 = 1.45;
/// The prompt box's rings, start to end.
pub const RING_SECONDS: f64 = 3.3;

/// One frame (`dots.metal`'s `Uniforms`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Uniforms {
    pub size: [f32; 2],
    pub scale: f32,
    pub time: f32,
    pub shot: [f32; 4],
    pub turn: f32,
    pub morph: f32,
    pub leave: f32,
    pub fade: f32,
    pub around: [f32; 4],
    pub ring: f32,
    pub motion: f32,
    pub corner: f32,
    pub pitch: f32,
    pub accent: [f32; 4],
}

/// One layout: each dot's colour, and when it changes (0–1).
#[derive(Clone, Debug, PartialEq)]
pub struct Look(Vec<[f32; 4]>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Panel {
    Toolbar,
    Project,
    Viewer,
    Timeline,
    Properties,
    Easing,
    Effects,
    Agent,
}
use Panel::*;
/// A way the editor can stand: which panels, on which side, and the
/// timeline's place and height.
struct Plan {
    left: &'static [Panel],
    right: &'static [Panel],
    top: bool,
    timeline: f32,
}
const PLANS: [Plan; 8] = [
    // As it opens.
    Plan { left: &[Project], right: &[Properties, Easing, Effects, Agent], top: false, timeline: 398. },
    // The timeline on top.
    Plan { left: &[Project], right: &[Properties, Easing, Effects, Agent], top: true, timeline: 398. },
    // Everything on the left.
    Plan { left: &[Properties, Easing, Effects, Agent], right: &[], top: false, timeline: 398. },
    // The viewer and the timeline alone.
    Plan { left: &[], right: &[], top: false, timeline: 398. },
    // The Agent on the left.
    Plan { left: &[Agent], right: &[Properties, Effects, Project], top: false, timeline: 398. },
    // A taller timeline.
    Plan { left: &[Project], right: &[Properties, Agent], top: false, timeline: 560. },
    // Tools on the left, the Agent alone on the right.
    Plan { left: &[Effects, Project], right: &[Agent], top: false, timeline: 440. },
    // A bigger viewer.
    Plan { left: &[Project], right: &[Agent], top: false, timeline: 270. },
];
pub const LAYOUTS: usize = PLANS.len();

/// Each panel's rectangle under `plan`, in the editor's points.
fn solve(plan: &Plan) -> Vec<(Panel, [f32; 4])> {
    const GAP: f32 = 8.;
    let (x0, x1, y0, y1) = (8., 1766., 51., 1219.);
    let mut out = vec![(Toolbar, [0., 0., EDITOR.0, 51.])];
    let wide = |side: &[Panel]| match side {
        [] => 0.,
        [Project] => 286.,
        _ => 322.,
    };
    let (left, right) = (wide(plan.left), wide(plan.right));
    let cx0 = x0 + if left > 0. { left + GAP } else { 0. };
    let cx1 = x1 - if right > 0. { right + GAP } else { 0. };
    // The timeline runs under Project, beside the inspector.
    let under = matches!(plan.left, [Project]);
    let tx0 = if under { x0 } else { cx0 };
    let (ty, vy) = if plan.top {
        (y0, y0 + plan.timeline + GAP)
    } else {
        (y1 - plan.timeline, y0)
    };
    let vh = y1 - y0 - plan.timeline - GAP;
    out.push((Timeline, [tx0, ty, cx1 - tx0, plan.timeline]));
    out.push((Viewer, [cx0, vy, cx1 - cx0, vh]));
    let mut stack = |side: &[Panel], x: f32, w: f32, beside: bool| {
        let (y, h) = if beside { (vy, vh) } else { (y0, y1 - y0) };
        let fixed = |p: Panel| match p {
            Properties => 306.,
            Easing => 130.,
            Effects => 215.,
            _ => 300.,
        };
        let grow = [Agent, Project]
            .into_iter()
            .find(|p| side.contains(p))
            .or(side.last().copied());
        let taken: f32 = side.iter().filter(|p| Some(**p) != grow).map(|p| fixed(*p)).sum();
        let mut at = y;
        for p in side {
            let height = if Some(*p) == grow {
                h - GAP * (side.len() as f32 - 1.) - taken
            } else {
                fixed(*p)
            };
            if height > 40. {
                out.push((*p, [x, at, w, height]));
            }
            at += height + GAP;
        }
    };
    stack(plan.left, x0, left, under);
    stack(plan.right, x1 - right, right, false);
    out.sort_by_key(|(p, _)| *p);
    out
}
fn hash(i: f32) -> f32 {
    let x = (i * 12.9898 + 4.1).sin() * 43758.547;
    x - x.floor()
}
fn rgb(colour: u32) -> [f32; 3] {
    [16, 8, 0].map(|s| ((colour >> s) & 0xff) as f32 / 255.)
}
/// Layout `index` in dots, on `accent`.
pub fn look(index: usize, accent: u32) -> Look {
    let accent = rgb(accent);
    let mul = |a: [f32; 3], k: f32| a.map(|v| v * k);
    let lift = |a: [f32; 3], k: f32| a.map(|v| v + (1. - v) * k);
    let base = [0.20, 0.115, 0.075];
    let soft = [0.40, 0.25, 0.17];
    let (hot, low) = (lift(accent, 0.38), mul(accent, 0.62));
    let mut cells = vec![[0.085, 0.06, 0.05, 1.]; DOTS];
    let panels = solve(&PLANS[index % LAYOUTS]);
    let count = panels.len() as f32;
    for (n, (panel, r)) in panels.iter().enumerate() {
        let inset = if *panel == Toolbar { 4. } else { 10. };
        let x0 = ((r[0] + 10.) / 16. - 0.5).ceil() as i32;
        let x1 = ((r[0] + r[2] - 10.) / 16. - 0.5).floor() as i32;
        let y0 = ((r[1] + inset) / 16. - 0.5).ceil() as i32;
        let y1 = ((r[1] + r[3] - 10.) / 16. - 0.5).floor() as i32;
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        let (wf, hf) = (w as f32, h as f32);
        let fw = ((wf - 6.).min((hf - 6.) * 1.78)) as i32;
        let fh = (fw as f32 / 1.78) as i32;
        let (fx, fy) = ((w - fw) / 2, (h - fh) / 2);
        for y in 0..h {
            for x in 0..w {
                let (cx, cy) = (x0 + x, y0 + y);
                if cx < 0 || cy < 0 || cx >= COLUMNS as i32 || cy >= ROWS as i32 {
                    continue;
                }
                let (xf, yf) = (x as f32, y as f32);
                let mut v = base;
                match panel {
                    Viewer => {
                        v = mul(base, 0.62);
                        if x >= fx && x < fx + fw && y >= fy && y < fy + fh {
                            let u = (x - fx) as f32 / fw as f32;
                            let q = (y - fy) as f32 / fh as f32;
                            let b = (1.25 - (u * 0.9 + q * 0.75 - 0.78).abs() * 1.9).clamp(0., 1.);
                            v = mul(accent, 0.34 + 0.66 * b);
                        }
                    }
                    Timeline => {
                        let head = ((wf * 0.2) as i32).max(9);
                        if y < 2 {
                            v = if x > head { soft } else { base };
                        } else if y >= 3 && (y - 3) % 3 < 2 && y < h - 1 {
                            let j = ((y - 3) / 3) as f32;
                            if x > 1 && x < head - 2 && (y - 3) % 3 == 0 {
                                if xf < 3. + hash(j + 9.) * (head - 6) as f32 * 0.9 {
                                    v = soft;
                                }
                            } else if x >= head {
                                let a = head as f32 + hash(j + 1.) * wf * 0.22;
                                let z = a + wf * (0.3 + hash(j + 5.) * 0.42);
                                if xf >= a && xf < z.min(wf - 2.) {
                                    v = [accent, low, hot][j as usize % 3];
                                }
                            }
                        }
                    }
                    Project => {
                        let p = ((w - 1) / 2).max(1);
                        let (tx, ty) = ((x - 1).rem_euclid(p), (y - 3).rem_euclid(6));
                        if x > 0 && x < 1 + 2 * p && y > 2 && tx < p - 1 && ty < 4 && y < (h - 2).min(27) {
                            v = if (x - 1) / p + 2 * ((y - 3) / 6) == 1 { low } else { soft };
                        }
                    }
                    Properties | Effects => {
                        if y > 1 && (y - 2) % 3 == 0 && y < h - 1 {
                            let j = (y - 2) / 3;
                            if x > 1 && xf < 2. + wf * (0.24 + hash(j as f32 + 3.) * 0.2) {
                                v = soft;
                            } else if xf > wf * 0.62 && x < w - 2 {
                                v = if *panel == Properties && j % 4 == 2 { accent } else { mul(soft, 0.82) };
                            }
                        }
                    }
                    Easing => {
                        let u = (xf - 2.) / (wf - 5.);
                        let c = 1. - u * u * (3. - 2. * u);
                        if (0. ..=1.).contains(&u) && (c * (hf - 4.) + 1. - yf).abs() < 0.8 {
                            v = accent;
                        }
                    }
                    Agent => {
                        if y > h - 7 && y < h - 1 && x > 0 && x < w - 1 {
                            v = soft;
                        } else if y > 2 && y < 6 && xf > wf * 0.36 && x < w - 1 {
                            v = low;
                        } else if (y == 8 || y == 10) && x > 0 && xf < wf * if y == 8 { 0.72 } else { 0.5 } {
                            v = soft;
                        }
                    }
                    Toolbar => {
                        if y == 1 && (xf - wf / 2.).abs() < 9. {
                            v = soft;
                        } else if y == 1 && x > w - 14 && x < w - 7 {
                            v = accent;
                        }
                    }
                }
                let i = cy as usize * COLUMNS + cx as usize;
                let order = n as f32 / count * 0.68 + xf / wf * 0.27 + hash(i as f32) * 0.05;
                cells[i] = [v[0], v[1], v[2], order];
            }
        }
    }
    Look(cells)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Dot {
    from: [f32; 2],
    at: [f32; 2],
    seed: [f32; 2],
}

#[derive(Debug)]
struct Lease(#[allow(dead_code)] Arc<Handle>);
#[derive(Debug)]
struct Handle;
impl TextureLease for Lease {
    fn gpu_completed(&self, _: bool) {}
}

pub struct Renderer {
    queue: CommandQueue,
    event: Event,
    value: u64,
    dots: RenderPipelineState,
    rings: RenderPipelineState,
    geometry: Option<Buffer>,
    looks: Option<Buffer>,
    outputs: Vec<((u32, u32), Texture, Arc<Handle>)>,
}
impl Renderer {
    pub fn new(device: &DeviceRef) -> Result<Self, String> {
        let library =
            device.new_library_with_source(include_str!("dots.metal"), &CompileOptions::new())?;
        let function = |name: &str| library.get_function(name, None);
        let pipeline = |vertex: &str, fragment: &str| -> Result<RenderPipelineState, String> {
            let (vertex, fragment) = (function(vertex)?, function(fragment)?);
            let d = RenderPipelineDescriptor::new();
            d.set_vertex_function(Some(&vertex));
            d.set_fragment_function(Some(&fragment));
            let c = d.color_attachments().object_at(0).unwrap();
            c.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
            c.set_blending_enabled(true);
            c.set_source_rgb_blend_factor(MTLBlendFactor::One);
            c.set_source_alpha_blend_factor(MTLBlendFactor::One);
            c.set_destination_rgb_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
            c.set_destination_alpha_blend_factor(MTLBlendFactor::OneMinusSourceAlpha);
            device.new_render_pipeline_state(&d)
        };
        Ok(Self {
            dots: pipeline("dot_vertex", "dot_fragment")?,
            rings: pipeline("ring_vertex", "ring_fragment")?,
            queue: device.new_command_queue(),
            event: device.new_event(),
            value: 0,
            geometry: None,
            looks: None,
            outputs: Vec::new(),
        })
    }
    fn buffer<T>(&self, values: &[T]) -> Buffer {
        self.queue.device().new_buffer_with_data(
            values.as_ptr().cast(),
            std::mem::size_of_val(values) as u64,
            MTLResourceOptions::StorageModeShared,
        )
    }
    /// The dots start on `points` (window points; the words), in no order.
    pub fn start(&mut self, points: &[[f32; 2]]) {
        let mut order: Vec<usize> = (0..DOTS).collect();
        for i in (1..DOTS).rev() {
            order.swap(i, (hash(i as f32 * 0.37) * (i + 1) as f32) as usize % (i + 1));
        }
        let dots: Vec<Dot> = (0..DOTS)
            .map(|i| Dot {
                from: points.get(order[i] % points.len().max(1)).copied().unwrap_or_default(),
                at: [
                    ((i % COLUMNS) as f32 + 0.5) * 16. / EDITOR.0,
                    ((i / COLUMNS) as f32 + 0.5) * 16. / EDITOR.1,
                ],
                seed: [hash(i as f32 + 0.5), 0.],
            })
            .collect();
        self.geometry = Some(self.buffer(&dots));
    }
    /// The layout shown, and the one it is changing into.
    pub fn set_looks(&mut self, now: &Look, next: &Look) {
        let both: Vec<[[f32; 4]; 2]> = now.0.iter().zip(&next.0).map(|(a, b)| [*a, *b]).collect();
        self.looks = Some(self.buffer(&both));
    }
    /// A frame; `None` while every output is still in use.
    pub fn render(&mut self, u: Uniforms) -> Option<Arc<NativeTexture>> {
        let size = (
            (u.size[0] * u.scale).round() as u32,
            (u.size[1] * u.scale).round() as u32,
        );
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let free = |outputs: &[((u32, u32), Texture, Arc<Handle>)]| {
            outputs
                .iter()
                .position(|(at, _, handle)| *at == size && Arc::strong_count(handle) == 1)
        };
        let index = match free(&self.outputs) {
            Some(i) => i,
            None => {
                self.outputs.retain(|(at, ..)| *at == size);
                if self.outputs.len() >= 3 {
                    return None;
                }
                let d = TextureDescriptor::new();
                d.set_width(u64::from(size.0));
                d.set_height(u64::from(size.1));
                d.set_pixel_format(MTLPixelFormat::BGRA8Unorm);
                d.set_usage(MTLTextureUsage::ShaderRead | MTLTextureUsage::RenderTarget);
                d.set_storage_mode(MTLStorageMode::Private);
                let texture = self.queue.device().new_texture(&d);
                self.outputs.push((size, texture, Arc::new(Handle)));
                self.outputs.len() - 1
            }
        };
        let (_, output, handle) = &self.outputs[index];
        let cmd = self.queue.new_command_buffer();
        let pass = RenderPassDescriptor::new();
        let c = pass.color_attachments().object_at(0).unwrap();
        c.set_texture(Some(output));
        c.set_load_action(MTLLoadAction::Clear);
        c.set_clear_color(MTLClearColor::new(0., 0., 0., 0.));
        c.set_store_action(MTLStoreAction::Store);
        let encoder = cmd.new_render_command_encoder(pass);
        let bytes = std::mem::size_of::<Uniforms>() as u64;
        encoder.set_vertex_bytes(2, bytes, (&raw const u).cast());
        encoder.set_fragment_bytes(2, bytes, (&raw const u).cast());
        if u.fade > 0.
            && let (Some(geometry), Some(looks)) = (&self.geometry, &self.looks)
        {
            encoder.set_render_pipeline_state(&self.dots);
            encoder.set_vertex_buffer(0, Some(geometry), 0);
            encoder.set_vertex_buffer(1, Some(looks), 0);
            encoder.draw_primitives(MTLPrimitiveType::Point, 0, DOTS as u64);
        }
        if u.ring >= 0. {
            encoder.set_render_pipeline_state(&self.rings);
            encoder.draw_primitives(MTLPrimitiveType::TriangleStrip, 0, 4);
        }
        encoder.end_encoding();
        self.value += 1;
        cmd.encode_signal_event(&self.event, self.value);
        cmd.commit();
        NativeTexture::new(
            output.clone(),
            self.event.clone(),
            self.value,
            Arc::new(Lease(handle.clone())),
        )
        .ok()
    }
}

/// The renderer, made on a worker from onboarding's first frame.
#[derive(Default)]
pub struct State {
    pub renderer: Option<Renderer>,
    warming: Option<mpsc::Receiver<Result<Renderer, String>>>,
    failed: bool,
}
impl State {
    pub fn warm(&mut self, window: &Window) {
        if let Some(rx) = &self.warming {
            match rx.try_recv() {
                Ok(Ok(renderer)) => self.renderer = Some(renderer),
                Ok(Err(error)) => {
                    eprintln!("Onboarding draws no dots: {error}");
                    self.failed = true;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.failed = true,
            }
            self.warming = None;
        }
        if self.renderer.is_some() || self.failed {
            return;
        }
        let Some(device) = crate::wave::device(window) else {
            self.failed = true;
            return;
        };
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("onboarding-dots".into())
            .spawn(move || {
                let _ = tx.send(Renderer::new(&device));
            });
        match spawned {
            Ok(_) => self.warming = Some(rx),
            Err(_) => self.failed = true,
        }
    }
    /// No dots will ever draw here (no Metal device).
    pub fn failed(&self) -> bool {
        self.failed
    }
}

/// Points over the words, as the system's face sets them: each line's text,
/// its left edge, its top and its height, at `size`.
pub fn words(lines: &[(String, f32, f32)], line_height: f32, size: f32, area: (f32, f32)) -> Vec<[f32; 2]> {
    let mut points = raster(lines, line_height, size, area).unwrap_or_default();
    if points.is_empty() {
        // No bitmap: the words' middle, so the dots still have a start.
        points = lines
            .iter()
            .map(|(_, _, top)| [area.0 / 2., top + line_height / 2.])
            .collect();
    }
    if points.is_empty() {
        points.push([area.0 / 2., area.1 / 2.]);
    }
    points
}
fn raster(
    lines: &[(String, f32, f32)],
    line_height: f32,
    size: f32,
    area: (f32, f32),
) -> Option<Vec<[f32; 2]>> {
    use objc2::{AnyThread, runtime::AnyObject};
    use objc2_app_kit::{
        NSBitmapImageRep, NSColor, NSDeviceRGBColorSpace, NSFont, NSFontAttributeName,
        NSForegroundColorAttributeName, NSGraphicsContext, NSStringDrawing,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSString};
    const SCALE: f32 = 2.;
    let (w, h) = ((area.0 * SCALE) as usize, (area.1 * SCALE) as usize);
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w as isize,
            h as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (w * 4) as isize,
            32,
        )?
    };
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let font = NSFont::systemFontOfSize(f64::from(size * SCALE));
    let colour = NSColor::whiteColor();
    let attributes = unsafe {
        NSDictionary::<NSString, AnyObject>::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName],
            &[font.as_ref() as &AnyObject, colour.as_ref() as &AnyObject],
        )
    };
    for (text, left, top) in lines {
        let text = NSString::from_str(text);
        unsafe {
            let own = text.sizeWithAttributes(Some(&attributes)).height as f32 / SCALE;
            let down = top + (line_height - own) / 2. + own;
            text.drawAtPoint_withAttributes(
                NSPoint::new(f64::from(left * SCALE), f64::from((area.1 - down) * SCALE)),
                Some(&attributes),
            );
        }
    }
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    let row = rep.bytesPerRow() as usize;
    let pixels = unsafe { std::slice::from_raw_parts(data, row * h) };
    // Fewer points for a long request, so every dot has a place of its own.
    let mut step = 2.2f32;
    loop {
        let mut points = vec![];
        let mut y = 1.;
        while y < area.1 {
            let mut x = 1.;
            while x < area.0 {
                let at = (y * SCALE) as usize * row + (x * SCALE) as usize * 4 + 3;
                if pixels.get(at).is_some_and(|a| *a > 110) {
                    points.push([x, y]);
                }
                x += step;
            }
            y += step;
        }
        if points.len() < 14_000 {
            return Some(points);
        }
        step *= 1.3;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_uniforms_match_the_shaders_layout() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 96);
        assert_eq!(std::mem::offset_of!(Uniforms, shot), 16);
        assert_eq!(std::mem::offset_of!(Uniforms, around), 48);
        assert_eq!(std::mem::offset_of!(Uniforms, accent), 80);
        assert_eq!(std::mem::size_of::<Dot>(), 24);
    }
    #[test]
    fn every_layout_stays_inside_the_editor_and_differs_from_the_one_before() {
        for (i, plan) in PLANS.iter().enumerate() {
            let panels = solve(plan);
            for (panel, [x, y, w, h]) in &panels {
                assert!(*x >= 0. && *y >= 0. && *w > 0. && *h > 0., "{i} {panel:?}");
                assert!(x + w <= EDITOR.0 && y + h <= EDITOR.1, "{i} {panel:?}");
            }
            for (n, (a, ra)) in panels.iter().enumerate() {
                for (b, rb) in &panels[n + 1..] {
                    let apart = ra[0] + ra[2] <= rb[0] + 0.5
                        || rb[0] + rb[2] <= ra[0] + 0.5
                        || ra[1] + ra[3] <= rb[1] + 0.5
                        || rb[1] + rb[3] <= ra[1] + 0.5;
                    assert!(apart, "{i}: {a:?} over {b:?}");
                }
            }
            assert_ne!(look(i, 0xfa6310), look(i + 1, 0xfa6310));
        }
    }
    #[test]
    fn the_shaders_compile_and_draw_the_words_and_the_rings() {
        let Some(device) = Device::system_default() else { return };
        let mut r = Renderer::new(&device).unwrap();
        r.start(&words(&[("Make it light".into(), 300., 300.)], 37., 28., (900., 640.)));
        r.set_looks(&look(0, 0xfa6310), &look(1, 0xfa6310));
        let u = Uniforms {
            size: [900., 640.],
            scale: 1.,
            time: 6.,
            shot: [82., 62., 736., 516.],
            turn: 1.15,
            leave: -1.,
            fade: 1.,
            ring: 1.,
            motion: 1.,
            around: [450., 355., 240., 47.],
            corner: 10.,
            pitch: 110.9,
            accent: [0.98, 0.39, 0.06, 1.],
            ..Default::default()
        };
        assert!(r.render(u).is_some());
    }
}
