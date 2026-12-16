//! The board under load, measured: hundreds of stills, several clips
//! playing inline, frame titles, notes, arrows and strokes, while the view
//! pans and zooms on its own every frame. At the end it prints the frame
//! pacing (the interval between frames and the time each frame's paint
//! took) as one JSON line, then quits.
//!
//!   storyboard-bench --images <dir> --clips <dir> [--stills 300] [--playing 6]
//!                    [--seconds 12] [--motion tour|pan|zoom|still|whole] [--frames 0]
//!
//! `--frames` lays that many titled frames over the board, as a storyboard
//! with a box for every tile and its arrows, and paints the canvas's own
//! overlay over it every frame: frame titles placed among everything in
//! view. Its share of each paint is `overlay_ms`.
//!
//! The folders default to `PM_STORYBOARD_IMAGES` and `PM_STORYBOARD_CLIPS`.
use gpui::{prelude::*, *};
use pm_storyboard_media::{
    Media, host_time as now,
    player::{Player, PlayerOptions},
};
use pm_storyboard as sb;
use pm_storyboard_view::{
    camera::{Camera, Rect},
    media::texture,
    paint,
};
use std::{path::PathBuf, rc::Rc, sync::Arc};

struct Args {
    images: PathBuf,
    clips: PathBuf,
    stills: usize,
    playing: usize,
    seconds: f64,
    warmup: f64,
    motion: String,
    frames: usize,
}

fn args() -> Args {
    let dir = |name: &str| std::env::var_os(name).map(PathBuf::from).unwrap_or_default();
    let mut a = Args {
        images: dir("PM_STORYBOARD_IMAGES"),
        clips: dir("PM_STORYBOARD_CLIPS"),
        stills: 300,
        playing: 6,
        seconds: 12.,
        warmup: 1.,
        motion: "tour".into(),
        frames: 0,
    };
    let v: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i + 1 < v.len() {
        match v[i].as_str() {
            "--images" => a.images = v[i + 1].clone().into(),
            "--clips" => a.clips = v[i + 1].clone().into(),
            "--stills" => a.stills = v[i + 1].parse().unwrap_or(a.stills),
            "--playing" => a.playing = v[i + 1].parse().unwrap_or(a.playing),
            "--seconds" => a.seconds = v[i + 1].parse().unwrap_or(a.seconds),
            "--warmup" => a.warmup = v[i + 1].parse().unwrap_or(a.warmup),
            "--motion" => a.motion = v[i + 1].clone(),
            "--frames" => a.frames = v[i + 1].parse().unwrap_or(a.frames),
            _ => {}
        }
        i += 2;
    }
    a
}

enum Kind {
    Still { image: usize, crop: f64 },
    Clip(usize),
    Note(SharedString, u32),
    Title(SharedString),
    Stroke(Vec<(f64, f64)>),
    Arrow(usize, usize),
}

struct Item {
    rect: Rect,
    kind: Kind,
}

/// A still at the size the board's tiles draw it, as the canvas has it.
fn load(media: &Media, path: &std::path::Path) -> Option<Arc<NativeTexture>> {
    let image = pm_storyboard_media::images::decode(media, path, 512).ok()?;
    texture(&image.picture)
}

/// Masonry columns like the reference board: stills of varied aspect with
/// clips among them, a few titled frames, notes, strokes and arrows.
fn layout(stills: usize, images: usize, clips: usize) -> (Vec<Item>, Rect) {
    const COLUMNS: usize = 14;
    const W: f64 = 240.;
    const GAP: f64 = 16.;
    let aspects = [0.5625, 1.25, 1.0, 1.333, 0.8, 1.5, 0.5625, 1.777];
    let mut tops = [0f64; COLUMNS];
    let mut items = vec![];
    let mut clip = 0;
    for n in 0..stills {
        let column = (0..COLUMNS)
            .min_by(|a, b| tops[*a].total_cmp(&tops[*b]))
            .unwrap_or(0);
        let x = column as f64 * (W + GAP);
        let (kind, h) = if clip < clips && n % 9 == 4 {
            clip += 1;
            (Kind::Clip(clip - 1), W * 9. / 16.)
        } else if n % 23 == 11 {
            (
                Kind::Note(
                    "Open on the skyline, hold two beats, then cut on the downbeat.".into(),
                    0xf6d365,
                ),
                W * 0.8,
            )
        } else {
            let aspect = aspects[n % aspects.len()];
            (
                Kind::Still {
                    image: n % images.max(1),
                    crop: aspect,
                },
                W / aspect,
            )
        };
        items.push(Item {
            rect: Rect::new(x, tops[column], W, h),
            kind,
        });
        tops[column] += h + GAP;
    }
    let height = tops.iter().cloned().fold(0., f64::max);
    let width = COLUMNS as f64 * (W + GAP) - GAP;
    for (i, title) in ["Opening", "The walk", "Night", "Ending"].iter().enumerate().take(if stills > 0 { 4 } else { 0 }) {
        items.push(Item {
            rect: Rect::new(i as f64 * 3. * (W + GAP), -48., W * 2., 28.),
            kind: Kind::Title(SharedString::from(*title)),
        });
    }
    for s in 0..if stills > 0 { 24 } else { 0 } {
        let (ox, oy) = ((s % 6) as f64 * 520. + 40., (s / 6) as f64 * 700. + 120.);
        let points = (0..80)
            .map(|k| {
                let t = k as f64 / 79.;
                (ox + t * 180., oy + (t * 9.).sin() * 30. + t * 40.)
            })
            .collect();
        items.push(Item {
            rect: Rect::new(ox, oy - 40., 180., 120.),
            kind: Kind::Stroke(points),
        });
    }
    for a in 0..if stills > 0 { 40 } else { 0 } {
        let from = (a * 7) % stills;
        let to = (a * 7 + 15) % stills;
        items.push(Item {
            rect: Rect::default(),
            kind: Kind::Arrow(from, to),
        });
    }
    (items, Rect::new(0., -60., width, height + 60.))
}

/// The board as a storyboard for the canvas's overlay: `frames` titled
/// frames in a grid over `content`, a box for every still, clip and note,
/// and an arrow for every arrow between them. None without frames.
fn titled(items: &[Item], content: Rect, frames: usize) -> Option<sb::Document> {
    if frames == 0 {
        return None;
    }
    let mut ops = Vec::new();
    let columns = (frames as f64).sqrt().ceil() as usize;
    let rows = frames.div_ceil(columns);
    let (w, h) = (content.w / columns as f64, content.h / rows as f64);
    for n in 0..frames {
        let (x, y) = (content.x + (n % columns) as f64 * w, content.y + (n / columns) as f64 * h);
        let frame = sb::Kind::Frame(sb::Frame { title: format!("Scene {}", n + 1), ..Default::default() });
        let element = sb::Element::new(sb::Id::random(), x + 24., y + 48., w - 48., h - 72., frame);
        ops.push(sb::Op::Add { element, index: None });
    }
    let boxes: Vec<Option<sb::Id>> = items
        .iter()
        .map(|item| match item.kind {
            Kind::Still { .. } | Kind::Clip(_) | Kind::Note(..) => {
                let id = sb::Id::random();
                let r = item.rect;
                let element = sb::Element::new(id, r.x, r.y, r.w, r.h, sb::Kind::Shape(Default::default()));
                ops.push(sb::Op::Add { element, index: None });
                Some(id)
            }
            _ => None,
        })
        .collect();
    for item in items {
        if let Kind::Arrow(from, to) = item.kind
            && let (Some(from), Some(to)) = (boxes[from], boxes[to])
        {
            let arrow = sb::Arrow { from: sb::End::element(from), to: sb::End::element(to), style: Default::default(), label: None, color: None };
            ops.push(sb::Op::Add { element: sb::Element::new(sb::Id::random(), 0., 0., 0., 0., sb::Kind::Arrow(arrow)), index: None });
        }
    }
    let mut doc = sb::Document::new("Bench");
    doc.apply(&ops).expect("the bench's board is a storyboard");
    Some(doc)
}

#[derive(Default)]
struct Stats {
    starts: Vec<f64>,
    paints: Vec<f64>,
    overlays: Vec<f64>,
}

impl Stats {
    fn report(&self, extra: serde_json::Value) -> String {
        let mut intervals: Vec<f64> = self
            .starts
            .windows(2)
            .map(|w| (w[1] - w[0]) * 1000.)
            .collect();
        let frames = intervals.len();
        let span = self.starts.last().unwrap_or(&0.) - self.starts.first().unwrap_or(&0.);
        let missed = intervals.iter().filter(|i| **i > 12.5).count();
        let worst = intervals.iter().cloned().fold(0., f64::max);
        intervals.sort_by(f64::total_cmp);
        let pct = |v: &Vec<f64>, p: f64| -> f64 {
            if v.is_empty() {
                0.
            } else {
                v[((v.len() - 1) as f64 * p).round() as usize]
            }
        };
        let mut paints = self.paints.clone();
        paints.sort_by(f64::total_cmp);
        let mut overlays = self.overlays.clone();
        overlays.sort_by(f64::total_cmp);
        serde_json::json!({
            "fps": frames as f64 / span.max(1e-9),
            "frames": frames,
            "interval_ms": { "p50": pct(&intervals, 0.5), "p99": pct(&intervals, 0.99), "max": worst },
            "over_12_5ms": missed,
            "paint_ms": { "p50": pct(&paints, 0.5), "p99": pct(&paints, 0.99), "max": paints.last().cloned().unwrap_or(0.) },
            "overlay_ms": { "p50": pct(&overlays, 0.5), "p99": pct(&overlays, 0.99), "max": overlays.last().cloned().unwrap_or(0.) },
            "extra": extra,
        })
        .to_string()
    }
}

struct Board {
    items: Rc<Vec<Item>>,
    images: Rc<Vec<Arc<NativeTexture>>>,
    players: Vec<Player>,
    frames: Vec<Option<Arc<NativeTexture>>>,
    content: Rect,
    camera: Camera,
    began: Option<f64>,
    seconds: f64,
    warmup: f64,
    motion: String,
    stats: Stats,
    shaped: std::collections::HashMap<(SharedString, u32), ShapedLine>,
    /// The board as a storyboard, for the canvas's overlay (`--frames`).
    doc: Option<Rc<sb::Document>>,
    titles: paint::Titles,
}

impl Board {
    fn camera_at(&self, t: f64, width: f64, height: f64) -> Camera {
        let fit = Camera::fit(&self.content, width, height, 48., 1.);
        let cx = self.content.x + self.content.w / 2.;
        let cy = self.content.y + self.content.h / 2.;
        let (zoom, x, y) = match self.motion.as_str() {
            "still" => (fit.zoom * 2.5, cx, cy),
            "whole" => (fit.zoom, cx, cy),
            "pan" => (
                fit.zoom * 3.,
                cx + (t * 0.7).sin() * self.content.w * 0.35,
                cy + (t * 0.53).cos() * self.content.h * 0.35,
            ),
            "zoom" => (fit.zoom * (1. + 7. * (0.5 - 0.5 * (t * 0.9).cos())), cx, cy),
            _ => (
                fit.zoom * (1. + 5. * (0.5 - 0.5 * (t * 0.45).cos())),
                cx + (t * 0.31).sin() * self.content.w * 0.3,
                cy + (t * 0.23).cos() * self.content.h * 0.3,
            ),
        };
        Camera {
            x: x - width / 2. / zoom,
            y: y - height / 2. / zoom,
            zoom,
        }
    }
}

impl Render for Board {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let at = now();
        let began = *self.began.get_or_insert(at);
        let t = at - began;
        let size = window.viewport_size();
        let (w, h) = (f64::from(f32::from(size.width)), f64::from(f32::from(size.height)));
        self.camera = self.camera_at(t, w, h);
        gpui_apple::feel::note_now("bench");
        if t > self.seconds + self.warmup {
            let delivered: Vec<u64> = self.players.iter().map(|p| p.stats().delivered).collect();
            for p in &self.players {
                eprintln!("player frames {} playing {} at {:.2}", p.stats().delivered, p.is_playing(), p.time());
            }
            println!(
                "STORYBOARD_BENCH {}",
                self.stats.report(serde_json::json!({
                    "stills": self.items.iter().filter(|i| matches!(i.kind, Kind::Still { .. })).count(),
                    "playing": self.players.len(),
                    "clip_frames": delivered,
                    "seconds": t,
                    "motion": self.motion,
                    "frames": self.doc.as_ref().map_or(0, |d| d.elements().iter().filter(|e| e.is_frame()).count()),
                    "window": [w, h],
                }))
            );
            cx.quit();
        }
        let measuring = t >= self.warmup;
        if measuring {
            self.stats.starts.push(at);
        }
        for (player, frame) in self.players.iter().zip(self.frames.iter_mut()) {
            if let Some(f) = player.poll(at + 1. / 120.).and_then(|f| texture(&f.picture)) {
                *frame = Some(f);
            }
        }
        let textures = self.frames.clone();
        window.request_animation_frame();
        let items = self.items.clone();
        let images = self.images.clone();
        let camera = self.camera;
        let doc = self.doc.clone();
        let entity = cx.entity();
        div().size_full().bg(rgb(0x0b0b0c)).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let began = now();
                    paint(&items, &images, &textures, camera, bounds, &entity, window, cx);
                    let laid = now();
                    if let Some(doc) = &doc {
                        let scene = paint::Scene { doc, version: Some(1), camera, origin: bounds.origin, size: bounds.size };
                        entity.update(cx, |b, cx| {
                            paint::overlay(&scene, &paint::Look::default(), &mut b.titles, &mut paint::Painted::default(), window, cx)
                        });
                    }
                    let took = (now() - began) * 1000.;
                    let overlay = (now() - laid) * 1000.;
                    if measuring {
                        entity.update(cx, |b, _| {
                            b.stats.paints.push(took);
                            b.stats.overlays.push(overlay);
                        });
                    }
                },
            )
            .size_full(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn paint(
    items: &[Item],
    images: &[Arc<NativeTexture>],
    textures: &[Option<Arc<NativeTexture>>],
    camera: Camera,
    bounds: Bounds<Pixels>,
    board: &Entity<Board>,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = (f64::from(f32::from(bounds.origin.x)), f64::from(f32::from(bounds.origin.y)));
    let view = camera.visible(
        f64::from(f32::from(bounds.size.width)),
        f64::from(f32::from(bounds.size.height)),
    );
    let to_bounds = |r: &Rect| {
        let s = camera.rect_to_screen(r);
        Bounds::new(
            point(px((s.x + origin.0) as f32), px((s.y + origin.1) as f32)),
            size(px(s.w as f32), px(s.h as f32)),
        )
    };
    let zoom = camera.zoom;
    for item in items {
        if !matches!(item.kind, Kind::Arrow(..)) && !item.rect.intersects(&view) {
            continue;
        }
        match &item.kind {
            Kind::Still { image, crop } => {
                let b = to_bounds(&item.rect);
                let img = &images[*image];
                let aspect = img.texture.width() as f64 / (img.texture.height() as f64).max(1.);
                // Cover: the picture fills the tile, cut at its long side.
                let (iw, ih) = if aspect > *crop {
                    (item.rect.h * aspect, item.rect.h)
                } else {
                    (item.rect.w, item.rect.w / aspect)
                };
                let ir = Rect::new(
                    item.rect.x + (item.rect.w - iw) / 2.,
                    item.rect.y + (item.rect.h - ih) / 2.,
                    iw,
                    ih,
                );
                window.with_content_mask(Some(ContentMask { bounds: b, shape: b, ..Default::default() }), |window| {
                    window.paint_texture(to_bounds(&ir), img.clone())
                });
            }
            Kind::Clip(n) => {
                if let Some(Some(texture)) = textures.get(*n) {
                    window.paint_texture(to_bounds(&item.rect), texture.clone());
                }
            }
            Kind::Note(text, color) => {
                let b = to_bounds(&item.rect);
                window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px((6. * zoom) as f32))
                        .background(rgb(*color)),
                );
                let size = (15. * zoom) as f32;
                if size > 3. {
                    let line = shape(board, text.clone(), size, rgb_to_hsla(rgb(0x1c1a14)), window, cx);
                    let _ = line.paint(
                        point(b.origin.x + px((14. * zoom) as f32), b.origin.y + px((14. * zoom) as f32)),
                        px(size * 1.3),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
            Kind::Title(text) => {
                let b = to_bounds(&item.rect);
                let size = (13. * zoom) as f32;
                if size > 3. {
                    let line = shape(board, text.clone(), size, rgb_to_hsla(rgb(0x9a9a9e)), window, cx);
                    let _ = line.paint(b.origin, px(size * 1.3), TextAlign::Left, None, window, cx);
                }
            }
            Kind::Stroke(points) => {
                let mut path = PathBuilder::stroke(px((3. * zoom).max(1.) as f32));
                for (k, (x, y)) in points.iter().enumerate() {
                    let (sx, sy) = camera.to_screen(*x, *y);
                    let p = point(px((sx + origin.0) as f32), px((sy + origin.1) as f32));
                    if k == 0 {
                        path.move_to(p)
                    } else {
                        path.line_to(p)
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(0xf2f2f2));
                }
            }
            Kind::Arrow(from, to) => {
                let (a, b) = (&items[*from].rect, &items[*to].rect);
                if !a.union(b).intersects(&view) {
                    continue;
                }
                let (ax, ay) = camera.to_screen(a.right(), a.y + a.h / 2.);
                let (bx, by) = camera.to_screen(b.x, b.y + b.h / 2.);
                let (ax, ay, bx, by) = (ax + origin.0, ay + origin.1, bx + origin.0, by + origin.1);
                let reach = ((bx - ax).abs() * 0.5).max(40. * zoom);
                let mut path = PathBuilder::stroke(px((2. * zoom).max(1.) as f32));
                path.move_to(point(px(ax as f32), px(ay as f32)));
                path.cubic_bezier_to(
                    point(px(bx as f32), px(by as f32)),
                    point(px((ax + reach) as f32), px(ay as f32)),
                    point(px((bx - reach) as f32), px(by as f32)),
                );
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(0x8a8a90));
                }
            }
        }
    }
}

fn shape(
    board: &Entity<Board>,
    text: SharedString,
    size: f32,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) -> ShapedLine {
    let key = (text.clone(), (size * 4.).round() as u32);
    if let Some(line) = board.read(cx).shaped.get(&key) {
        return line.clone();
    }
    let run = TextRun {
        len: text.len(),
        font: font(".SystemUIFont"),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let line = window.text_system().shape_line(text, px(key.1 as f32 / 4.), &[run]);
    board.update(cx, |b, _| {
        if b.shaped.len() > 4096 {
            b.shaped.clear();
        }
        b.shaped.insert(key, line.clone());
    });
    line
}

fn main() -> anyhow::Result<()> {
    let args = args();
    let device = metal::Device::system_default().ok_or_else(|| anyhow::anyhow!("no Metal device"))?;
    let platform = Rc::new(gpui_macos::MacPlatform::new_with_metal_device(false, device.clone()));
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&args.images)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "jpg" || e == "png"))
        .collect();
    paths.sort();
    let media = Media::new(&device);
    let decoded = std::time::Instant::now();
    let images: Vec<Arc<NativeTexture>> = paths.iter().filter_map(|p| load(&media, p)).collect();
    eprintln!("decoded {} stills in {:?}", images.len(), decoded.elapsed());
    let mut clips: Vec<PathBuf> = std::fs::read_dir(&args.clips)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mov") || e.eq_ignore_ascii_case("mp4")))
        .collect();
    clips.sort();
    Application::with_platform(platform).run(move |cx| {
        cx.open_window(
            WindowOptions::new().window_bounds(Some(WindowBounds::Windowed(Bounds::new(
                point(px(60.), px(60.)),
                size(px(1440.), px(900.)),
            )))),
            move |window, cx| {
                window.set_window_title("Powermove Storyboard · bench");
                let options = PlayerOptions { autoplay: true, muted: true, drawn: 960., ..Default::default() };
                let players: Vec<Player> = (0..args.playing)
                    .filter_map(|n| {
                        let clip = clips.get(n % clips.len().max(1))?;
                        Some(Player::open(&media, clip, options.clone()))
                    })
                    .collect();
                let (items, content) = layout(args.stills, images.len(), players.len());
                let doc = titled(&items, content, args.frames).map(Rc::new);
                cx.new(|_| Board {
                    items: Rc::new(items),
                    images: Rc::new(images),
                    frames: vec![None; players.len()],
                    players,
                    content,
                    camera: Camera::default(),
                    began: None,
                    seconds: args.seconds,
                    warmup: args.warmup,
                    motion: args.motion.clone(),
                    stats: Stats::default(),
                    shaped: Default::default(),
                    doc,
                    titles: Default::default(),
                })
            },
        )
        .unwrap();
        cx.activate(true);
    });
    Ok(())
}
