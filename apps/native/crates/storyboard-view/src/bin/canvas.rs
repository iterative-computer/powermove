//! The real storyboard canvas in a window of its own: a storyboard file, or
//! a board generated under load (hundreds of stills, clips playing inline,
//! frames, notes, arrows and strokes). With a motion it drives the view on
//! its own every frame for P-FEEL to time (`PM_FEEL_TRACE=<file>`).
//!
//!   storyboard-canvas [--open <file>] [--generate <file>] [--images <dir>]
//!                     [--clips <dir>] [--stills 300] [--footage 12]
//!                     [--motion none|tour|pan|zoom|still] [--seconds 12]
//!                     [--warmup 3] [--control <fifo>] [--background]
//!                     [--profile <dir>] [--working] [--top-inset 52]
//!
//! With `--control` a test drives it as a person would (see `control`);
//! `--background` leaves the app the person is using in front; `--profile`
//! is where the media keep posters, strips and yt-dlp, as the app's
//! profile. The AI here is pretend: a redraw or Generate Image… shows its
//! progress until it is stopped, and `--working` starts every frame's
//! redraw and one image at the board's centre (to time the progress at
//! the display's rate); `--top-inset` is how much of the board's top a bar
//! floating over it covers, as the app's tab bar does (fits and saved
//! views frame the board below it). The folders a generated board takes
//! its stills and clips from default to `PM_STORYBOARD_IMAGES` and
//! `PM_STORYBOARD_CLIPS`.
use gpui::{prelude::*, *};
use pm_storyboard::{
    Arrow, ArrowStyle, Color, Document, Element, End, Footage, Frame, Image, Kind, Media, Note, NoteColor, Op,
    Sketch, Stroke, Text, View,
};
use pm_storyboard_view::{
    Board, Canvas, CanvasEvent, ai,
    camera::{Camera, Rect},
};
use std::path::{Path, PathBuf};

struct Args {
    open: Option<PathBuf>,
    generate: Option<PathBuf>,
    images: PathBuf,
    clips: PathBuf,
    stills: usize,
    footage: usize,
    motion: String,
    seconds: f64,
    warmup: f64,
    control: Option<PathBuf>,
    background: bool,
    profile: Option<PathBuf>,
    working: bool,
    top_inset: f64,
}

fn args() -> Args {
    let dir = |name: &str| std::env::var_os(name).map(PathBuf::from).unwrap_or_default();
    let mut a = Args {
        open: None,
        generate: None,
        images: dir("PM_STORYBOARD_IMAGES"),
        clips: dir("PM_STORYBOARD_CLIPS"),
        stills: 300,
        footage: 12,
        motion: "none".into(),
        seconds: 12.,
        warmup: 3.,
        control: None,
        background: false,
        profile: None,
        working: false,
        top_inset: 0.,
    };
    let mut v: Vec<String> = std::env::args().collect();
    if let Some(at) = v.iter().position(|a| a == "--background") {
        a.background = true;
        v.remove(at);
    }
    if let Some(at) = v.iter().position(|a| a == "--working") {
        a.working = true;
        v.remove(at);
    }
    let mut i = 1;
    while i + 1 < v.len() {
        let value = v[i + 1].clone();
        match v[i].as_str() {
            "--open" => a.open = Some(value.into()),
            "--generate" => a.generate = Some(value.into()),
            "--images" => a.images = value.into(),
            "--clips" => a.clips = value.into(),
            "--stills" => a.stills = value.parse().unwrap_or(a.stills),
            "--footage" => a.footage = value.parse().unwrap_or(a.footage),
            "--motion" => a.motion = value,
            "--seconds" => a.seconds = value.parse().unwrap_or(a.seconds),
            "--warmup" => a.warmup = value.parse().unwrap_or(a.warmup),
            "--control" => a.control = Some(value.into()),
            "--profile" => a.profile = Some(value.into()),
            "--top-inset" => a.top_inset = value.parse().unwrap_or(a.top_inset),
            _ => {}
        }
        i += 2;
    }
    a
}

fn files(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| exts.contains(&e.to_ascii_lowercase().as_str())))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// A board like Jude's reference: masonry columns of stills with clips
/// among them, frames round a few groups, notes, text, arrows and strokes.
fn generate(images: &[PathBuf], clips: &[PathBuf], stills: usize, footage: usize) -> Document {
    const COLUMNS: usize = 14;
    const W: f64 = 240.;
    const GAP: f64 = 16.;
    let mut doc = Document::new("Load test");
    let mut tops = [0f64; COLUMNS];
    let mut ops = Vec::new();
    let mut ids = Vec::new();
    let sizes: Vec<Option<(u32, u32)>> = clips
        .iter()
        .map(|c| pm_storyboard_media::player::info(c).ok().map(|i| (i.width, i.height)))
        .collect();
    let mut clip = 0;
    for n in 0..stills + footage {
        let column = (0..COLUMNS).min_by(|a, b| tops[*a].total_cmp(&tops[*b])).unwrap_or(0);
        let x = column as f64 * (W + GAP);
        let id = doc.fresh_id();
        let (kind, h) = if clip < footage && !clips.is_empty() && n % ((stills + footage) / footage.max(1)).max(1) == 3 {
            let c = clip % clips.len();
            clip += 1;
            let size = sizes[c];
            let mut media = Media::new(clips[c].to_string_lossy());
            media.width = size.map(|s| s.0);
            media.height = size.map(|s| s.1);
            let h = size.map_or(W * 9. / 16., |(w, h)| W * f64::from(h) / f64::from(w));
            (Kind::Footage(Footage { media, ..Default::default() }), h)
        } else if n % 29 == 11 {
            let k = Note { text: "Open on the skyline, hold two beats, then cut on the downbeat.".into(), color: [NoteColor::Yellow, NoteColor::Gray, NoteColor::Blue][n % 3] };
            (Kind::Note(k), W * 0.8)
        } else if images.is_empty() {
            continue;
        } else {
            let path = &images[n % images.len()];
            let size = pm_storyboard_media::images::info(path).ok().map(|i| (i.width, i.height));
            let mut media = Media::new(path.to_string_lossy());
            media.width = size.map(|s| s.0);
            media.height = size.map(|s| s.1);
            let aspect = [0.5625, 1.25, 1.0, 1.333, 0.8, 1.5, 0.5625, 1.777][n % 8];
            (Kind::Image(Image { media, generated: None }), W / aspect)
        };
        ops.push(Op::Add { element: Element::new(id, x, tops[column], W, h, kind), index: None });
        ids.push((id, x, tops[column], h));
        tops[column] += h + GAP;
    }
    doc.apply(&ops).expect("tiles");
    let mut more = Vec::new();
    for (i, f) in [(0usize, "Opening"), (5, "The ride"), (10, "Ending")] {
        let x = i as f64 * (W + GAP) - 24.;
        let id = doc.fresh_id();
        let frame = Element::new(id, x, -24., 3. * (W + GAP) + 32., 900., Kind::Frame(Frame { title: f.into(), ..Default::default() }));
        more.push(Op::Add { element: frame, index: Some(0) });
    }
    for w in ids.windows(2).step_by(37).take(8) {
        let id = doc.fresh_id();
        let k = Kind::Arrow(Arrow { from: End::element(w[0].0), to: End::element(w[1].0), style: ArrowStyle::Curved, label: None, color: None });
        more.push(Op::Add { element: Element::new(id, 0., 0., 0., 0., k), index: None });
    }
    let bottom = tops.iter().copied().fold(0., f64::max);
    for s in 0..6 {
        let id = doc.fresh_id();
        let points: Vec<[f64; 3]> = (0..60).map(|k| {
            let t = k as f64 / 59.;
            [t * 400., 60. + (t * 9. + s as f64).sin() * 50., 0.5]
        }).collect();
        let stroke = Stroke { points, color: Color(0xFFFFFF), width: 2., extra: Default::default() };
        let k = Kind::Sketch(Sketch { strokes: vec![stroke], ..Default::default() });
        more.push(Op::Add { element: Element::new(id, s as f64 * 560., bottom + 80., 400., 120., k), index: None });
    }
    // The heading stands on the first frame's left edge, far enough above
    // the frames that their titles never meet it, even with the whole
    // board in view.
    let id = doc.fresh_id();
    let title = Text { text: "Powermove Storyboard: Ent".into(), size: 40., ..Default::default() };
    more.push(Op::Add { element: Element::new(id, -24., -316., 900., 52., Kind::Text(title)), index: None });
    doc.apply(&more).expect("frames, arrows and strokes");
    // It opens at a working scale: the heading and the first two frames.
    let opening = View { x: 1016., y: 384., zoom: 0.5, ..Default::default() };
    doc.apply(&[Op::View { view: opening }]).expect("the opening view");
    doc
}

struct Driver {
    canvas: Entity<Canvas>,
    content: Rect,
    motion: String,
    seconds: f64,
    warmup: f64,
    began: Option<f64>,
    frames: u64,
}

impl Driver {
    fn camera_at(&self, t: f64, width: f64, height: f64) -> Camera {
        let fit = Camera::fit(&self.content, width, height, 48., 1.);
        let cx = self.content.x + self.content.w / 2.;
        let cy = self.content.y + self.content.h / 2.;
        let (zoom, x, y) = match self.motion.as_str() {
            "still" => (fit.zoom * 2.5, cx, cy),
            "pan" => (fit.zoom * 3., cx + (t * 0.7).sin() * self.content.w * 0.35, cy + (t * 0.53).cos() * self.content.h * 0.35),
            "zoom" => (fit.zoom * (1. + 7. * (0.5 - 0.5 * (t * 0.9).cos())), cx, cy),
            _ => (
                fit.zoom * (1. + 5. * (0.5 - 0.5 * (t * 0.45).cos())),
                cx + (t * 0.31).sin() * self.content.w * 0.3,
                cy + (t * 0.23).cos() * self.content.h * 0.3,
            ),
        };
        Camera { x: x - width / 2. / zoom, y: y - height / 2. / zoom, zoom }
    }
}

impl Render for Driver {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.motion != "none" {
            let at = pm_storyboard_media::host_time();
            let began = *self.began.get_or_insert(at);
            let t = at - began;
            let size = window.viewport_size();
            let camera = self.camera_at(t, f64::from(f32::from(size.width)), f64::from(f32::from(size.height)));
            self.canvas.update(cx, |c, cx| c.set_camera(camera, cx));
            gpui_apple::feel::note_now("bench");
            self.frames += 1;
            if t > self.seconds + self.warmup {
                println!("STORYBOARD_CANVAS frames {} seconds {:.2} motion {}", self.frames, t, self.motion);
                cx.quit();
            }
            window.request_animation_frame();
        }
        div().size_full().child(self.canvas.clone()).children(pictures::offscreen(cx))
    }
}

/// Pictures of the board as an agent gets them (`snapshot`): painted
/// offscreen by the window's next frames until every picture they show is
/// in, as the app paints them, then read back to a file.
mod pictures {
    use gpui::*;
    use pm_storyboard::Document;
    use pm_storyboard_view::{
        camera::Rect,
        snapshot::{self, Pictures, Subject},
    };
    use std::{path::Path, sync::Arc};

    type Reply = async_channel::Sender<anyhow::Result<GpuSnapshot>>;

    #[derive(Default)]
    struct Asks {
        waiting: Vec<(Arc<Document>, Rect, (u32, u32), Reply)>,
        painter: Option<(Entity<Pictures>, Subscription)>,
    }
    impl Global for Asks {}

    /// A picture of all of `doc`, `width` pixels wide, once it is painted.
    pub fn ask(doc: Arc<Document>, width: u32, cx: &mut App) -> async_channel::Receiver<anyhow::Result<GpuSnapshot>> {
        let rect = snapshot::subject(&doc, &Subject::Board).unwrap_or(Rect::new(0., 0., 1000., 1000.));
        let pixels = snapshot::pixels(&rect, width);
        let (reply, rx) = async_channel::bounded(1);
        cx.default_global::<Asks>().waiting.push((doc, rect, pixels, reply));
        cx.refresh_windows();
        rx
    }

    /// What paints the pictures asked for, while any wait.
    pub fn offscreen(cx: &App) -> Option<AnyElement> {
        cx.try_global::<Asks>().is_some_and(|a| !a.waiting.is_empty()).then(|| {
            canvas(|_, _, _| (), |_, _, window, cx| paint(window, cx))
                .absolute()
                .size(px(1.))
                .into_any_element()
        })
    }

    fn paint(window: &mut Window, cx: &mut App) {
        let asks = std::mem::take(&mut cx.default_global::<Asks>().waiting);
        let painter = match cx.global::<Asks>().painter.as_ref() {
            Some((painter, _)) => painter.clone(),
            None => {
                let painter = cx.new(|_| Pictures::default());
                let watch = cx.observe(&painter, |_, cx| cx.refresh_windows());
                cx.global_mut::<Asks>().painter = Some((painter.clone(), watch));
                painter
            }
        };
        let mut waiting = Vec::new();
        for (doc, rect, pixels, reply) in asks {
            match painter.update(cx, |p, cx| p.paint(&doc, &rect, pixels, window, cx)) {
                Ok(None) => waiting.push((doc, rect, pixels, reply)),
                Ok(Some((picture, _))) => {
                    let _ = reply.try_send(Ok(picture));
                }
                Err(e) => {
                    let _ = reply.try_send(Err(e));
                }
            }
        }
        cx.global_mut::<Asks>().waiting.extend(waiting);
    }

    /// Writes `picture` to `path` as a PPM once the GPU has drawn it; its
    /// size in pixels.
    pub fn write(picture: &GpuSnapshot, path: &Path) -> anyhow::Result<(u64, u64)> {
        let texture = &picture.texture;
        let (w, h) = (texture.width(), texture.height());
        let row = w * 4;
        let device = texture.device();
        let queue = device.new_command_queue();
        let command = queue.new_command_buffer();
        command.encode_wait_for_event(&picture.event, picture.value);
        let buffer = device.new_buffer(row * h, metal::MTLResourceOptions::StorageModeShared);
        let blit = command.new_blit_command_encoder();
        blit.copy_from_texture_to_buffer(
            texture,
            0,
            0,
            metal::MTLOrigin { x: 0, y: 0, z: 0 },
            metal::MTLSize { width: w, height: h, depth: 1 },
            &buffer,
            0,
            row,
            row * h,
            metal::MTLBlitOption::empty(),
        );
        blit.end_encoding();
        command.commit();
        command.wait_until_completed();
        // SAFETY: a shared buffer of `row * h` bytes the GPU is done with.
        let bgra = unsafe { std::slice::from_raw_parts(buffer.contents() as *const u8, (row * h) as usize) };
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in bgra.chunks_exact(4) {
            ppm.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        std::fs::write(path, ppm)?;
        Ok((w, h))
    }
}

/// A test's input, a line at a time from a FIFO, sent through AppKit to the
/// window as the system sends a person's. Points are the window's, top-down
/// as GPUI's; `mods` are `shift`, `alt`, `cmd` and `ctrl` joined by `+`.
///
///   click x y [mods]    double x y [mods]    drag x1 y1 x2 y2 [mods] [steps]
///   down x y [mods]     move x y             up x y
///   key cmd+shift+z     keydown space        keyup space      type some text
///   wait ms             shot file.png [sheet|panel]           state          windows
///   insert files|youtube                     press Insert     sync token     quit
///   picture file.ppm [width]                 post down|right|return|escape
///   style color pink|size 40|weight bold     resolved on|off   pick Title
///   drop x y file…                           glide x1 y1 x2 y2 ms [mods]
///   scroll x y dx dy ms                      pinch x y by ms   idle ms
///   camera x y zoom     menu x y             retry id          rebind id file
///
/// `drop` lands files (paths without spaces) at a point as a drop from
/// Finder does. `glide` drags with the pointer moving every 4 ms (a 240 Hz
/// trackpad, so every frame the display shows has an input to answer),
/// `scroll` pans with two-finger scrolls at the same rate, `dx` and `dy`
/// over `ms`, and `pinch` zooms by the factor `by` about (`x`, `y`):
/// what P-FEEL times while the board is dragged, panned or zoomed. `idle`
/// times the frames with no input at all (clips playing). `camera` puts
/// the view's centre at canvas point (`x`, `y`) at `zoom`.
///
/// `menu` answers what a secondary click at a point offers (the element
/// whose file couldn't be shown, and its fixes) without opening the menu;
/// `retry` is its Try Again, and `rebind` puts a file in an element's
/// place as Locate… does once a file is chosen.
///
/// `down x y ctrl` is a secondary click (the style menu opens); `post`
/// puts a key on the app's queue, where an open menu takes it; `shot …
/// menu` takes the menu on screen; `pick` chooses an item of the open
/// style menu as a click on it does; `style` gives the selection a style
/// as the menu does; `resolved` is the comment tool's Show Resolved
/// Comments.
/// `shot … sheet` takes the sheet on the window, `shot … panel` Quick
/// Look's panel; `windows` lists the app's windows on screen; `press`
/// clicks the sheet's button with that title; `picture` writes the board
/// as an agent's picture of it shows it, and answers how long it took.
///
/// Each line is answered on stdout as `CONTROL <line> -> <result>`.
mod control {
    use gpui::*;
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSApplication, NSButton, NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWindow};
    use objc2_foundation::{NSPoint, NSProcessInfo, NSString};
    use pm_storyboard_view::{Canvas, import::Insert, style::Style};
    use std::io::BufRead;
    use std::path::Path;
    use std::time::Duration;

    /// The window GPUI draws into.
    pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return None };
        let view: Retained<NSView> = unsafe { Retained::retain(handle.ns_view.as_ptr().cast())? };
        view.window()
    }

    /// Lines written to the FIFO at `path`, from every writer in turn.
    pub fn listen(path: &Path) -> async_channel::Receiver<String> {
        let _ = std::fs::remove_file(path);
        if !std::process::Command::new("/usr/bin/mkfifo").arg(path).status().is_ok_and(|s| s.success()) {
            eprintln!("couldn't make the FIFO {}", path.display());
        }
        let (tx, rx) = async_channel::unbounded();
        let path = path.to_owned();
        std::thread::spawn(move || {
            while let Ok(file) = std::fs::File::open(&path) {
                for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
                    if tx.send_blocking(line).is_err() {
                        return;
                    }
                }
            }
        });
        rx
    }

    fn flags(words: &[&str]) -> NSEventModifierFlags {
        let mut f = NSEventModifierFlags::empty();
        for w in words.iter().flat_map(|w| w.split('+')) {
            match w {
                "shift" => f |= NSEventModifierFlags::Shift,
                "cmd" => f |= NSEventModifierFlags::Command,
                "alt" => f |= NSEventModifierFlags::Option,
                "ctrl" => f |= NSEventModifierFlags::Control,
                _ => {}
            }
        }
        f
    }

    fn now() -> f64 {
        NSProcessInfo::processInfo().systemUptime()
    }

    /// A mouse event at window point (`x`, `y`), posted to the app's queue
    /// as the system posts a person's.
    fn mouse(window: &NSWindow, kind: NSEventType, x: f64, y: f64, flags: NSEventModifierFlags, clicks: isize) {
        let Some(height) = window.contentView().map(|v| v.frame().size.height) else { return };
        let pressure = if matches!(kind, NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged) { 1. } else { 0. };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            NSPoint::new(x, height - y),
            flags,
            now(),
            window.windowNumber(),
            None,
            0,
            clicks,
            pressure,
        );
        if let Some(event) = event {
            window.postEvent_atStart(&event, false);
        }
    }

    /// A key's code on an ANSI keyboard and what it types.
    fn code(name: &str) -> Option<(u16, String)> {
        const KEYS: [(&str, u16); 47] = [
            ("a", 0), ("s", 1), ("d", 2), ("f", 3), ("h", 4), ("g", 5), ("z", 6), ("x", 7), ("c", 8), ("v", 9),
            ("b", 11), ("q", 12), ("w", 13), ("e", 14), ("r", 15), ("y", 16), ("t", 17), ("1", 18), ("2", 19),
            ("3", 20), ("4", 21), ("6", 22), ("5", 23), ("=", 24), ("9", 25), ("7", 26), ("-", 27), ("8", 28),
            ("0", 29), ("]", 30), ("o", 31), ("u", 32), ("[", 33), ("i", 34), ("p", 35), ("l", 37), ("j", 38),
            ("'", 39), ("k", 40), (";", 41), ("\\", 42), (",", 43), ("/", 44), ("n", 45), ("m", 46), (".", 47),
            ("`", 50),
        ];
        let named = |c: u32| char::from_u32(c).map(String::from);
        if let Some((k, c)) = KEYS.iter().find(|(k, _)| *k == name) {
            return Some((*c, (*k).to_owned()));
        }
        match name {
            "enter" | "return" => Some((36, "\r".into())),
            "tab" => Some((48, "\t".into())),
            "space" => Some((49, " ".into())),
            "backspace" => Some((51, named(0x7f)?)),
            "escape" => Some((53, named(0x1b)?)),
            "delete" => Some((117, named(0xF728)?)),
            "left" => Some((123, named(0xF702)?)),
            "right" => Some((124, named(0xF703)?)),
            "down" => Some((125, named(0xF701)?)),
            "up" => Some((126, named(0xF700)?)),
            _ => None,
        }
    }

    fn shifted(c: &str) -> String {
        const PAIRS: [(&str, &str); 21] = [
            ("1", "!"), ("2", "@"), ("3", "#"), ("4", "$"), ("5", "%"), ("6", "^"), ("7", "&"), ("8", "*"),
            ("9", "("), ("0", ")"), ("-", "_"), ("=", "+"), ("[", "{"), ("]", "}"), (";", ":"), ("'", "\""),
            (",", "<"), (".", ">"), ("/", "?"), ("`", "~"), ("\\", "|"),
        ];
        PAIRS.iter().find(|(k, _)| *k == c).map_or_else(|| c.to_uppercase(), |(_, s)| (*s).to_owned())
    }

    /// Presses or releases `chord` in `window` as AppKit hands the person's:
    /// a Command chord is offered as a key equivalent first, and so is any
    /// key in a sheet (Return presses its default button).
    fn key(window: &NSWindow, chord: &str, kinds: &[NSEventType]) -> Result<bool, String> {
        let chord = chord.to_ascii_lowercase();
        let parts: Vec<&str> = chord.split('+').collect();
        let (name, mods) = parts.split_last().ok_or("no key")?;
        let mut flags = flags(mods);
        let (code, plain) = code(name).ok_or_else(|| format!("unknown key {name}"))?;
        let typed = if flags.contains(NSEventModifierFlags::Shift) { shifted(&plain) } else { plain };
        if typed.chars().next().is_some_and(|c| ('\u{F700}'..='\u{F8FF}').contains(&c)) {
            flags |= NSEventModifierFlags::Function;
            if (123..=126).contains(&code) {
                flags |= NSEventModifierFlags::NumericPad;
            }
        }
        let chars = NSString::from_str(&typed);
        let mut taken = false;
        for &kind in kinds {
            let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, flags, now(), window.windowNumber(), None, &chars, &chars, false, code,
            ) else {
                continue;
            };
            let equivalent = flags.contains(NSEventModifierFlags::Command) || window.isSheet();
            if kind == NSEventType::KeyDown && equivalent && window.performKeyEquivalent(&event) {
                taken = true;
                continue;
            }
            if !(taken && kind == NSEventType::KeyUp) {
                window.sendEvent(&event);
            }
        }
        Ok(taken)
    }

    /// Types `text` a character at a time into what holds the keyboard.
    fn type_text(window: &NSWindow, text: &str) {
        for ch in text.chars() {
            let s = ch.to_string();
            let lower = s.to_lowercase();
            let code = code(&lower).map_or(0, |c| c.0);
            let flags = if ch.is_uppercase() { NSEventModifierFlags::Shift } else { NSEventModifierFlags::empty() };
            let chars = NSString::from_str(&s);
            for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
                if let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    kind, NSPoint::ZERO, flags, now(), window.windowNumber(), None, &chars, &chars, false, code,
                ) {
                    window.sendEvent(&event);
                }
            }
        }
    }

    fn state(canvas: &Entity<Canvas>, cx: &App) -> serde_json::Value {
        let c = canvas.read(cx);
        let board = c.board().read(cx);
        let doc = board.doc();
        let cam = c.camera();
        let selected: Vec<serde_json::Value> = c
            .selection()
            .iter()
            .filter_map(|id| doc.element(*id))
            .map(|e| {
                let style = match &e.kind {
                    pm_storyboard::Kind::Note(n) => serde_json::json!({ "color": n.color.name() }),
                    pm_storyboard::Kind::Text(t) => serde_json::json!({ "size": t.size, "weight": t.weight.name() }),
                    _ => serde_json::Value::Null,
                };
                serde_json::json!({ "id": e.id.to_string(), "kind": e.kind.name(), "x": e.x, "y": e.y, "w": e.w, "h": e.h, "frame": e.frame.map(|f| f.to_string()), "style": style })
            })
            .collect();
        serde_json::json!({
            "tool": format!("{:?}", c.tool()),
            "elements": doc.elements().len(),
            "selected": selected,
            "camera": [cam.x, cam.y, cam.zoom],
            "editing": c.editing().map(|(id, text)| serde_json::json!({ "id": id.to_string(), "text": text })),
            "composing": c.composing(),
            "open_thread": c.open_thread_id().map(|id| id.to_string()),
            "show_resolved": c.shows_resolved(),
            "comments": doc
                .comments()
                .iter()
                .map(|t| serde_json::json!({ "id": t.id.to_string(), "resolved": t.resolved, "messages": t.messages.len(), "on": serde_json::to_value(&t.on).unwrap_or_default() }))
                .collect::<Vec<_>>(),
            "undo": board.can_undo(),
            "redo": board.can_redo(),
            "copies": board.copies(),
            "saved": board.save_error().is_none(),
            "playing": c.playing().iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            "heard": c.heard().map(|id| id.to_string()),
            "live": c.live_page().map(|id| id.to_string()),
            "videos": doc
                .elements()
                .iter()
                .filter_map(|e| match &e.kind {
                    pm_storyboard::Kind::Youtube(k) => Some(serde_json::json!({
                        "id": e.id.to_string(),
                        "download": k.download,
                        "title": k.title,
                        "thumbnail": k.thumbnail,
                        "media": k.media.as_ref().map(|m| &m.path),
                    })),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        })
    }

    /// The app's windows on screen, each with its class and title.
    fn on_screen() -> Vec<Retained<NSWindow>> {
        let Some(mtm) = MainThreadMarker::new() else { return Vec::new() };
        NSApplication::sharedApplication(mtm).windows().iter().filter(|w| w.isVisible()).collect()
    }

    /// The button titled `title` in `view` or a view inside it.
    fn button_in(view: &NSView, title: &str) -> Option<Retained<NSButton>> {
        view.subviews().iter().find_map(|v| match v.clone().downcast::<NSButton>() {
            Ok(button) if button.title().to_string() == title => Some(button),
            _ => button_in(&v, title),
        })
    }

    fn class_name(window: &NSWindow) -> String {
        window.class().name().to_string_lossy().into_owned()
    }

    async fn pause(cx: &mut AsyncApp, ms: u64) {
        cx.background_executor().timer(Duration::from_millis(ms)).await;
    }

    pub async fn run(
        rx: async_channel::Receiver<String>,
        window: Retained<NSWindow>,
        handle: AnyWindowHandle,
        canvas: Entity<Canvas>,
        cx: &mut AsyncApp,
    ) {
        while let Ok(line) = rx.recv().await {
            let w: Vec<&str> = line.split_whitespace().collect();
            let n = |i: usize| w.get(i).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.);
            let rest = |i: usize| w.get(i..).unwrap_or(&[]).to_vec();
            // Keys go to a sheet while one is open on the window.
            let keys = window.attachedSheet().unwrap_or_else(|| window.clone());
            let out: Result<String, String> = match w.first().copied().unwrap_or("") {
                "click" | "double" => {
                    let f = flags(&rest(3));
                    for clicks in 1..=if w[0] == "double" { 2 } else { 1 } {
                        mouse(&window, NSEventType::LeftMouseDown, n(1), n(2), f, clicks);
                        mouse(&window, NSEventType::LeftMouseUp, n(1), n(2), f, clicks);
                        pause(cx, 40).await;
                    }
                    pause(cx, 60).await;
                    Ok("ok".into())
                }
                "down" => {
                    mouse(&window, NSEventType::LeftMouseDown, n(1), n(2), flags(&rest(3)), 1);
                    pause(cx, 30).await;
                    Ok("ok".into())
                }
                "move" => {
                    mouse(&window, NSEventType::LeftMouseDragged, n(1), n(2), flags(&rest(3)), 1);
                    pause(cx, 16).await;
                    Ok("ok".into())
                }
                "hover" => {
                    mouse(&window, NSEventType::MouseMoved, n(1), n(2), flags(&rest(3)), 0);
                    pause(cx, 30).await;
                    Ok("ok".into())
                }
                "pick" => {
                    let title = rest(1).join(" ");
                    let picked = cx.update(|cx| canvas.read(cx).pick_style(&title));
                    pause(cx, 300).await;
                    if picked { Ok("ok".into()) } else { Err(format!("no “{title}” in an open style menu")) }
                }
                "post" => match code(w.get(1).copied().unwrap_or("")) {
                    None => Err("post a key: down, right, return, escape …".into()),
                    Some((code, typed)) => {
                        let mut f = NSEventModifierFlags::empty();
                        if typed.chars().next().is_some_and(|c| ('\u{F700}'..='\u{F8FF}').contains(&c)) {
                            f |= NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad;
                        }
                        let chars = NSString::from_str(&typed);
                        if let Some(mtm) = MainThreadMarker::new() {
                            for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
                                if let Some(event) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                                    kind, NSPoint::ZERO, f, now(), window.windowNumber(), None, &chars, &chars, false, code,
                                ) {
                                    NSApplication::sharedApplication(mtm).postEvent_atStart(&event, false);
                                }
                            }
                        }
                        pause(cx, 150).await;
                        Ok("ok".into())
                    }
                },
                "style" => {
                    let value = w.get(2).copied().unwrap_or("");
                    let style = match w.get(1).copied() {
                        Some("color") => pm_storyboard_view::style::COLORS.iter().find(|c| c.name() == value).map(|c| Style::Color(*c)),
                        Some("size") => value.parse().ok().map(Style::Size),
                        Some("weight") => pm_storyboard_view::style::WEIGHTS.iter().find(|x| x.name() == value).map(|x| Style::Weight(*x)),
                        _ => None,
                    };
                    match style {
                        None => Err("style color pink|size 40|weight bold".into()),
                        Some(style) => {
                            let canvas = canvas.clone();
                            let done = cx.update_window(handle, |_, window, cx| canvas.update(cx, |c, cx| c.give_style(style, window, cx)));
                            pause(cx, 100).await;
                            done.map(|()| "ok".into()).map_err(|e| e.to_string())
                        }
                    }
                }
                "resolved" => {
                    let show = w.get(1).copied() == Some("on");
                    cx.update(|cx| canvas.update(cx, |c, cx| c.set_show_resolved(show, cx)));
                    pause(cx, 60).await;
                    Ok("ok".into())
                }
                "up" => {
                    mouse(&window, NSEventType::LeftMouseUp, n(1), n(2), flags(&rest(3)), 1);
                    pause(cx, 60).await;
                    Ok("ok".into())
                }
                "glide" => {
                    let f = flags(&rest(6));
                    let (x1, y1, x2, y2, ms) = (n(1), n(2), n(3), n(4), n(5).max(1.));
                    mouse(&window, NSEventType::LeftMouseDown, x1, y1, f, 1);
                    pause(cx, 30).await;
                    let start = now();
                    let mut moves = 0;
                    loop {
                        let t = ((now() - start) * 1000. / ms).min(1.);
                        mouse(&window, NSEventType::LeftMouseDragged, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t, f, 1);
                        moves += 1;
                        if t >= 1. {
                            break;
                        }
                        pause(cx, 4).await;
                    }
                    pause(cx, 30).await;
                    mouse(&window, NSEventType::LeftMouseUp, x2, y2, f, 1);
                    pause(cx, 80).await;
                    Ok(format!("{moves} moves"))
                }
                "scroll" => {
                    let (x, y, dx, dy, ms) = (n(1), n(2), n(3), n(4), n(5).max(1.));
                    let start = now();
                    let (mut done, mut events) = (0., 0);
                    loop {
                        let t = ((now() - start) * 1000. / ms).min(1.);
                        let step = t - done;
                        done = t;
                        let event = ScrollWheelEvent {
                            position: point(px(x as f32), px(y as f32)),
                            delta: ScrollDelta::Pixels(point(px((dx * step) as f32), px((dy * step) as f32))),
                            touch_phase: if events == 0 { TouchPhase::Started } else { TouchPhase::Moved },
                            ..Default::default()
                        };
                        gpui_apple::feel::note_now("scroll");
                        let _ = cx.update_window(handle, |_, window, cx| window.dispatch_event(PlatformInput::ScrollWheel(event), cx));
                        events += 1;
                        if t >= 1. {
                            break;
                        }
                        pause(cx, 4).await;
                    }
                    pause(cx, 60).await;
                    Ok(format!("{events} scrolls"))
                }
                "pinch" => {
                    let (x, y, by, ms) = (n(1), n(2), n(3).max(0.01), n(4).max(1.));
                    let start = now();
                    let (mut done, mut events) = (0., 0);
                    loop {
                        let t = ((now() - start) * 1000. / ms).min(1.);
                        let event = PinchEvent {
                            position: point(px(x as f32), px(y as f32)),
                            delta: (by.powf(t - done) - 1.) as f32,
                            phase: if events == 0 { TouchPhase::Started } else { TouchPhase::Moved },
                            ..Default::default()
                        };
                        done = t;
                        gpui_apple::feel::note_now("pinch");
                        let _ = cx.update_window(handle, |_, window, cx| window.dispatch_event(PlatformInput::Pinch(event), cx));
                        events += 1;
                        if t >= 1. {
                            break;
                        }
                        pause(cx, 4).await;
                    }
                    pause(cx, 60).await;
                    Ok(format!("{events} pinches"))
                }
                "idle" => {
                    // No input: notes each frame for `ms`, so the trace shows
                    // what playback alone presents.
                    let (ms, start) = (n(1).max(1.), now());
                    let mut notes = 0;
                    while (now() - start) * 1000. < ms {
                        gpui_apple::feel::note_now("idle");
                        notes += 1;
                        pause(cx, 4).await;
                    }
                    Ok(format!("{notes} notes"))
                }
                "camera" => {
                    let canvas = canvas.clone();
                    let (x, y, zoom) = (n(1), n(2), n(3).max(0.01));
                    let done = cx.update_window(handle, |_, window, cx| {
                        let size = window.viewport_size();
                        let (w, h) = (f64::from(f32::from(size.width)), f64::from(f32::from(size.height)));
                        canvas.update(cx, |c, cx| c.set_camera(pm_storyboard_view::camera::Camera { x: x - w / 2. / zoom, y: y - h / 2. / zoom, zoom }, cx))
                    });
                    pause(cx, 50).await;
                    done.map(|()| "ok".into()).map_err(|e| e.to_string())
                }
                "menu" => {
                    let at = point(px(n(1) as f32), px(n(2) as f32));
                    let offers = cx.update_window(handle, |_, _, cx| canvas.read(cx).element_menu_offers(at, cx));
                    offers
                        .map(|offers| match offers {
                            Some((id, fixes)) => {
                                format!("{id}: {}", fixes.iter().map(|f| f.title()).collect::<Vec<_>>().join(", "))
                            }
                            None => "none".into(),
                        })
                        .map_err(|e| e.to_string())
                }
                "retry" | "rebind" => match w.get(1).and_then(|s| pm_storyboard::Id::parse(s)) {
                    Some(id) => {
                        let file = w.get(2).map(std::path::PathBuf::from);
                        let canvas = canvas.clone();
                        let done = cx.update_window(handle, |_, _, cx| {
                            canvas.update(cx, |c, cx| match &file {
                                Some(file) => c.rebind(id, file, cx),
                                None => c.try_again(id, cx),
                            })
                        });
                        pause(cx, 300).await;
                        done.map(|()| "ok".into()).map_err(|e| e.to_string())
                    }
                    None => Err("an element id".into()),
                },
                "drop" => {
                    let paths: Vec<std::path::PathBuf> = rest(3).iter().map(std::path::PathBuf::from).collect();
                    let at = point(px(n(1) as f32), px(n(2) as f32));
                    let canvas = canvas.clone();
                    let done = cx.update_window(handle, |_, window, cx| canvas.update(cx, |c, cx| c.drop_files(&paths, at, window, cx)));
                    pause(cx, 100).await;
                    done.map(|()| format!("{} files", paths.len())).map_err(|e| e.to_string())
                }
                "drag" => {
                    let f = flags(&rest(5));
                    let steps = w.iter().skip(5).find_map(|s| s.parse::<usize>().ok()).unwrap_or(16).max(1);
                    let (x1, y1, x2, y2) = (n(1), n(2), n(3), n(4));
                    mouse(&window, NSEventType::LeftMouseDown, x1, y1, f, 1);
                    pause(cx, 30).await;
                    for i in 1..=steps {
                        let t = i as f64 / steps as f64;
                        mouse(&window, NSEventType::LeftMouseDragged, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t, f, 1);
                        pause(cx, 12).await;
                    }
                    mouse(&window, NSEventType::LeftMouseUp, x2, y2, f, 1);
                    pause(cx, 80).await;
                    Ok("ok".into())
                }
                "key" => {
                    let r = key(&keys, w.get(1).copied().unwrap_or(""), &[NSEventType::KeyDown, NSEventType::KeyUp]);
                    pause(cx, 50).await;
                    r.map(|taken| if taken { "equivalent".into() } else { "ok".into() })
                }
                "keydown" => key(&keys, w.get(1).copied().unwrap_or(""), &[NSEventType::KeyDown]).map(|_| "ok".into()),
                "keyup" => key(&keys, w.get(1).copied().unwrap_or(""), &[NSEventType::KeyUp]).map(|_| "ok".into()),
                "type" => {
                    type_text(&keys, line.trim_start().strip_prefix("type").unwrap_or("").strip_prefix(' ').unwrap_or(""));
                    pause(cx, 50).await;
                    Ok("ok".into())
                }
                "wait" => {
                    pause(cx, n(1) as u64).await;
                    Ok("ok".into())
                }
                "shot" => {
                    let target = match w.get(2).copied() {
                        Some("sheet") => window.attachedSheet(),
                        Some("panel") => on_screen().into_iter().find(|w| class_name(w).contains("QLPreviewPanel")),
                        Some("menu") => on_screen().into_iter().filter(|w| class_name(w).contains("Menu")).last(),
                        _ => Some(window.clone()),
                    };
                    match target.map(|t| t.windowNumber()) {
                        None => Err("no such window on screen".into()),
                        Some(number) => {
                            let path = w.get(1).map(|s| (*s).to_owned()).unwrap_or_default();
                            cx.background_executor()
                                .spawn(async move {
                                    std::process::Command::new("/usr/sbin/screencapture")
                                        .args(["-x", "-o", &format!("-l{number}"), &path])
                                        .status()
                                        .map_err(|e| e.to_string())
                                        .map(|s| format!("{s}"))
                                })
                                .await
                        }
                    }
                }
                "press" => {
                    let title = rest(1).join(" ");
                    let button = window.attachedSheet().and_then(|s| s.contentView()).and_then(|v| button_in(&v, &title));
                    match button {
                        Some(button) => {
                            // SAFETY: a button in the sheet, on the main thread.
                            unsafe { button.performClick(None) };
                            pause(cx, 300).await;
                            Ok("ok".into())
                        }
                        None => Err(format!("no button “{title}” in a sheet")),
                    }
                }
                "windows" => Ok(on_screen()
                    .iter()
                    .map(|w| format!("{} \"{}\"", class_name(w), w.title()))
                    .collect::<Vec<_>>()
                    .join(", ")),
                "insert" => {
                    let item = match w.get(1).copied() {
                        Some("files") => Some(Insert::Files),
                        Some("youtube") => Some(Insert::YouTube),
                        _ => None,
                    };
                    match item {
                        None => Err("insert files or insert youtube".into()),
                        Some(item) => {
                            let canvas = canvas.clone();
                            let done = cx.update_window(handle, |_, window, cx| canvas.update(cx, |c, cx| c.insert(item, window, cx)));
                            pause(cx, 400).await;
                            done.map(|()| "ok".into()).map_err(|e| e.to_string())
                        }
                    }
                }
                "picture" => {
                    let path = w.get(1).map(|s| (*s).to_owned()).unwrap_or_default();
                    let width = w.get(2).and_then(|s| s.parse().ok()).unwrap_or(pm_storyboard_view::snapshot::WIDTH);
                    let asked = std::time::Instant::now();
                    let rx = cx.update(|cx| crate::pictures::ask(canvas.read(cx).board().read(cx).shared(), width, cx));
                    match rx.recv().await {
                        Ok(Ok(picture)) => {
                            let took = asked.elapsed().as_secs_f64() * 1000.;
                            cx.background_executor()
                                .spawn(async move { crate::pictures::write(&picture, Path::new(&path)) })
                                .await
                                .map(|(w, h)| format!("{w}x{h} in {took:.0} ms"))
                                .map_err(|e| e.to_string())
                        }
                        Ok(Err(e)) => Err(e.to_string()),
                        Err(e) => Err(e.to_string()),
                    }
                }
                "state" => Ok(cx.update(|cx| state(&canvas, cx)).to_string()),
                "sync" => Ok(w.get(1).copied().unwrap_or("").to_owned()),
                "quit" => {
                    cx.update(|cx| cx.quit());
                    Ok("bye".into())
                }
                other => Err(format!("unknown command {other}")),
            };
            match out {
                Ok(s) => println!("CONTROL {line} -> {s}"),
                Err(e) => println!("CONTROL {line} -> error: {e}"),
            }
        }
    }
}

fn main() -> anyhow::Result<()> {
    let args = args();
    let path = match (&args.open, &args.generate) {
        (Some(open), _) => open.clone(),
        (None, out) => {
            let images = files(&args.images, &["jpg", "jpeg", "png"]);
            let clips = files(&args.clips, &["mov", "mp4", "m4v"]);
            let mut doc = generate(&images, &clips, args.stills, args.footage);
            let path = out.clone().unwrap_or_else(|| std::env::temp_dir().join("storyboard-load.pmstoryboard"));
            doc.save(&path)?;
            eprintln!("generated {} elements in {}", doc.elements().len(), path.display());
            path
        }
    };
    if let Some(profile) = &args.profile {
        pm_storyboard_view::media::configure(profile);
    }
    let device = metal::Device::system_default().ok_or_else(|| anyhow::anyhow!("no Metal device"))?;
    let platform = std::rc::Rc::new(gpui_macos::MacPlatform::new_with_metal_device(false, device));
    Application::with_platform(platform).run(move |cx| {
        let board = match Board::open(&path) {
            Ok(board) => cx.new(|_| board),
            Err(e) => {
                eprintln!("couldn't open {}: {e}", path.display());
                cx.quit();
                return;
            }
        };
        let content = pm_storyboard_view::geometry::content(board.read(cx).doc()).unwrap_or(Rect::new(0., 0., 1000., 1000.));
        let motion = args.motion.clone();
        let (seconds, warmup) = (args.seconds, args.warmup);
        let control = args.control.clone();
        let working = args.working;
        let top_inset = args.top_inset;
        cx.open_window(
            WindowOptions::new().window_bounds(Some(WindowBounds::Windowed(Bounds::new(point(px(60.), px(60.)), size(px(1440.), px(900.)))))),
            move |window, cx| {
                window.set_window_title("Powermove Storyboard");
                let tokens = pm_shell::tokens();
                let canvas = cx.new(|cx| Canvas::new(board.clone(), tokens, window, cx));
                canvas.update(cx, |c, _| c.set_top_inset(top_inset));
                cx.subscribe(&canvas, |canvas, event: &CanvasEvent, cx| {
                    eprintln!("canvas: {event:?}");
                    canvas.update(cx, |c, cx| match event {
                        CanvasEvent::Redraw(id) => c.start_working(*id, None, "", cx),
                        CanvasEvent::Generate { at, prompt } => {
                            let id = c.board().read(cx).doc().fresh_id();
                            c.start_working(id, Some(ai::landing(*at, (16., 9.))), prompt, cx);
                        }
                        CanvasEvent::Stop(id) => c.stop_working(*id, None, cx),
                        _ => {}
                    });
                })
                .detach();
                if working {
                    canvas.update(cx, |c, cx| {
                        let doc = c.board().read(cx).shared();
                        for frame in doc.elements().iter().filter(|e| e.is_frame()) {
                            c.start_working(frame.id, None, "", cx);
                        }
                        let at = (content.x + content.w / 2., content.y + content.h / 2.);
                        c.start_working(doc.fresh_id(), Some(ai::landing(at, (16., 9.))), "A rider crossing the bridge at dusk", cx);
                    });
                }
                window.focus(&canvas.focus_handle(cx), cx);
                if let (Some(path), Some(ns)) = (control.as_deref(), control::ns_window(window)) {
                    let rx = control::listen(path);
                    let canvas = canvas.clone();
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| control::run(rx, ns, handle, canvas, cx).await).detach();
                }
                cx.new(|_| Driver { canvas, content, motion, seconds, warmup, began: None, frames: 0 })
            },
        )
        .unwrap();
        if !args.background {
            cx.activate(true);
        }
    });
    Ok(())
}
