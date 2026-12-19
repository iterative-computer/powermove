//! Capture the window for the agent (v1's Select part of the screen,
//! PM-399): a crosshair over a window's content. A click takes the whole
//! window; a drag takes the box. The moment the area is chosen its pixels
//! are read from the window server (this app's own window, exactly as shown:
//! the GPUI content with the toolbar and the native controls, no Screen
//! Recording permission) off the main thread, and frozen: the markup step
//! shows that picture under the pen, so playback can't change it. Attach
//! (Return) burns the strokes into that same picture and answers it;
//! Cancel or Escape answers nothing.
//!
//! The area and the strokes are in the window's content, in top-left points.
use crate::glass_bar::{Capsule, Item, MARGIN};
use crate::window_capture::Area;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSData, NSObject, NSPoint, NSRect, NSSize};
use std::cell::{Cell, RefCell};
use image::ImageEncoder as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The pen: the system red, this wide in points.
pub const PEN_RGB: [u8; 3] = [255, 59, 48];
pub const PEN_WIDTH: f64 = 4.;
/// The longest edge a capture is read at: a Retina window reads at one
/// pixel a point past it, and is scaled down to it after that.
pub const MAX_EDGE: u32 = 2048;

/// The picture frozen when the area was chosen: RGBA, `scale` pixels to a
/// point of the window.
#[derive(Clone, Debug, PartialEq)]
pub struct Frozen {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub scale: f64,
}

/// What is attached: the area (the whole content when `whole`) and its
/// frozen picture with the markup burned in.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub rect: (f64, f64, f64, f64),
    pub whole: bool,
    pub image: Frozen,
    /// Whether the person drew on it.
    pub marked: bool,
}

/// A pick's answers, in order: `Chosen` once the area is chosen (when its
/// picture is read, so the caller freezes what it knows then too), then one
/// of the others.
#[derive(Clone, Debug, PartialEq)]
pub enum Picked {
    Chosen {
        rect: (f64, f64, f64, f64),
        whole: bool,
    },
    Attached(Selection),
    Cancelled,
    /// The window's pixels couldn't be read: what to tell the person.
    Failed(String),
}

/// Reads window `number`'s pixels inside `area` (global top-left points),
/// `scale` its backing pixels to a point. Runs off the main thread.
pub type Grabber = fn(number: u32, area: Area, scale: f64) -> Result<Frozen, String>;
static GRABBER: Mutex<Grabber> = Mutex::new(grab_window);

/// Replaces how the window is read (a check's own picture); the previous.
pub fn set_grabber(grabber: Grabber) -> Grabber {
    std::mem::replace(&mut *GRABBER.lock().unwrap(), grabber)
}

fn grab_window(number: u32, area: Area, scale: f64) -> Result<Frozen, String> {
    let unreadable = || "Powermove couldn't read its window. Try Capture Window again.".to_owned();
    if !(area.w > 0. && area.h > 0.) {
        return Err(unreadable());
    }
    // Past the limit at the backing resolution, read one pixel a point:
    // the read itself stays small.
    let nominal = area.w.max(area.h) * scale.max(1.) > f64::from(MAX_EDGE);
    let image = crate::window_capture::capture(number, Some(area), nominal).ok_or_else(unreadable)?;
    let edge = image.width().max(image.height());
    let image = if edge > MAX_EDGE {
        let fit = |v: u32| ((u64::from(v) * u64::from(MAX_EDGE)) / u64::from(edge)).max(1) as u32;
        image::imageops::resize(
            &image,
            fit(image.width()),
            fit(image.height()),
            image::imageops::FilterType::Triangle,
        )
    } else {
        image
    };
    let (width, height) = image.dimensions();
    Ok(Frozen {
        width,
        height,
        scale: f64::from(width) / area.w,
        rgba: image.into_raw(),
    })
}

/// Draws `strokes` (polylines in the picture's pixels) onto it with the
/// markup pen, `radius` pixels round, anti-aliased. Only the strokes' own
/// bounds are visited.
pub fn burn_strokes(image: &mut Frozen, strokes: &[Vec<(f64, f64)>], radius: f64) {
    let (width, height) = (image.width, image.height);
    if width == 0 || height == 0 || image.rgba.len() < width as usize * height as usize * 4 {
        return;
    }
    let points = strokes.iter().flatten();
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in points {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    let pad = radius + 2.;
    let bx0 = (x0 - pad).floor().max(0.);
    let by0 = (y0 - pad).floor().max(0.);
    let bx1 = (x1 + pad).ceil().min(f64::from(width));
    let by1 = (y1 + pad).ceil().min(f64::from(height));
    if !(bx0 < bx1 && by0 < by1) {
        return;
    }
    let (ox, oy) = (bx0 as u32, by0 as u32);
    let (bw, bh) = ((bx1 - bx0) as u32, (by1 - by0) as u32);
    // Coverage per pixel first, so overlapping stamps never darken.
    let mut cover = vec![0f32; bw as usize * bh as usize];
    let mut stamp = |cx: f64, cy: f64| {
        let (sx0, sx1) = ((cx - radius - 1.).floor().max(bx0), (cx + radius + 1.).ceil().min(bx1 - 1.));
        let (sy0, sy1) = ((cy - radius - 1.).floor().max(by0), (cy + radius + 1.).ceil().min(by1 - 1.));
        if sx0 > sx1 || sy0 > sy1 {
            return;
        }
        for y in sy0 as u32..=sy1 as u32 {
            for x in sx0 as u32..=sx1 as u32 {
                let d = ((f64::from(x) + 0.5 - cx).powi(2) + (f64::from(y) + 0.5 - cy).powi(2)).sqrt();
                let a = (radius + 0.5 - d).clamp(0., 1.) as f32;
                let c = &mut cover[(y - oy) as usize * bw as usize + (x - ox) as usize];
                *c = c.max(a);
            }
        }
    };
    for stroke in strokes {
        let Some(&first) = stroke.first() else { continue };
        stamp(first.0, first.1);
        for pair in stroke.windows(2) {
            let ((ax, ay), (bx, by)) = (pair[0], pair[1]);
            let steps = (((bx - ax).hypot(by - ay)) / (radius / 2.).max(0.5)).ceil().max(1.) as usize;
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                stamp(ax + (bx - ax) * t, ay + (by - ay) * t);
            }
        }
    }
    let pen = PEN_RGB.map(f64::from);
    for (i, a) in cover.into_iter().enumerate() {
        if a <= 0. {
            continue;
        }
        let (x, y) = (ox + i as u32 % bw, oy + i as u32 / bw);
        let at = (y as usize * width as usize + x as usize) * 4;
        let a = f64::from(a);
        let px = &mut image.rgba[at..at + 4];
        for c in 0..3 {
            px[c] = (f64::from(px[c]) * (1. - a) + pen[c] * a).round() as u8;
        }
        px[3] = (f64::from(px[3]) * (1. - a) + 255. * a).round() as u8;
    }
}

pub struct Pick {
    tx: async_channel::Sender<Picked>,
    /// This pick, so a late read of an earlier one is ignored.
    token: u64,
    tokens: pm_design::Tokens,
    start: Cell<Option<NSPoint>>,
    end: Cell<Option<NSPoint>>,
    /// The area once chosen: the markup step is on.
    chosen: Cell<Option<NSRect>>,
    whole: Cell<bool>,
    frozen: RefCell<Option<Frozen>>,
    picture: RefCell<Option<Retained<NSImage>>>,
    strokes: RefCell<Vec<Vec<NSPoint>>>,
    done: Cell<bool>,
    overlay: RefCell<Option<Retained<NSPanel>>>,
    parent: RefCell<Option<Retained<NSWindow>>>,
    /// The floating capsule (the hint, then the markup step's actions).
    bar: RefCell<Option<Capsule>>,
}

/// The markup step's actions, by their index in the capsule.
const CLEAR: usize = 0;
const CANCEL: usize = 1;
const ATTACH: usize = 2;

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMRegionPickView"]
    #[ivars = Pick]
    pub struct PickView;
    unsafe impl NSObjectProtocol for PickView {}
    impl PickView {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _: Option<&NSEvent>) -> bool { true }
        #[unsafe(method(resetCursorRects))]
        fn cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::crosshairCursor());
        }
        #[unsafe(method(mouseDown:))]
        fn down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            if let Some(chosen) = self.ivars().chosen.get() {
                // Ink starts only on the picture.
                if at.x >= chosen.origin.x
                    && at.y >= chosen.origin.y
                    && at.x <= chosen.origin.x + chosen.size.width
                    && at.y <= chosen.origin.y + chosen.size.height
                {
                    self.ivars().strokes.borrow_mut().push(vec![at]);
                }
            } else {
                self.ivars().start.set(Some(at));
                self.ivars().end.set(Some(at));
            }
            self.setNeedsDisplay(true);
        }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            if self.ivars().chosen.get().is_some() {
                if let Some(stroke) = self.ivars().strokes.borrow_mut().last_mut() {
                    stroke.push(at);
                }
            } else {
                self.ivars().end.set(Some(at));
            }
            self.setNeedsDisplay(true);
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, event: &NSEvent) {
            if self.ivars().chosen.get().is_some() || self.ivars().start.get().is_none() {
                return;
            }
            self.ivars().end.set(Some(self.convertPoint_fromView(event.locationInWindow(), None)));
            self.choose();
        }
        #[unsafe(method(pmBar:))]
        fn bar_pressed(&self, sender: &AnyObject) {
            let index: isize = unsafe { msg_send![sender, tag] };
            match index as usize {
                CLEAR => {
                    self.ivars().strokes.borrow_mut().clear();
                    self.setNeedsDisplay(true);
                }
                CANCEL => finish(self, Picked::Cancelled),
                ATTACH => self.attach(),
                _ => {}
            }
        }
        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            let state = self.ivars();
            let chosen = state.chosen.get();
            let shown = chosen.or_else(|| self.rect()).filter(|r| r.size.width > 0. && r.size.height > 0.);
            // Dim enough to read over a dark editor as well as a light one,
            // all but the area.
            NSColor::colorWithWhite_alpha(0., 0.35).setFill();
            NSRectFill(self.bounds());
            let Some(r) = shown else { return };
            NSRectFillUsingOperation(r, NSCompositingOperation::Clear);
            // The frozen picture stands in for the live window under the pen.
            if let Some(picture) = state.picture.borrow().as_ref() {
                unsafe {
                    picture.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                        r,
                        NSRect::ZERO,
                        NSCompositingOperation::Copy,
                        1.,
                        true,
                        None,
                    )
                };
            }
            if !state.whole.get() {
                NSColor::colorWithWhite_alpha(1., 0.9).setStroke();
                let edge = NSBezierPath::bezierPathWithRect(NSRect::new(
                    NSPoint::new(r.origin.x + 0.5, r.origin.y + 0.5),
                    NSSize::new(r.size.width - 1., r.size.height - 1.),
                ));
                edge.setLineWidth(1.);
                edge.stroke();
            }
            // Ink outside the area isn't attached, so it isn't shown.
            NSGraphicsContext::saveGraphicsState_class();
            NSBezierPath::clipRect(r);
            let [red, green, blue] = PEN_RGB.map(|c| f64::from(c) / 255.);
            NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.).setStroke();
            for stroke in state.strokes.borrow().iter() {
                let Some(first) = stroke.first() else { continue };
                let path = NSBezierPath::bezierPath();
                path.setLineWidth(PEN_WIDTH);
                path.setLineCapStyle(NSLineCapStyle::Round);
                path.setLineJoinStyle(NSLineJoinStyle::Round);
                path.moveToPoint(*first);
                if stroke.len() == 1 {
                    path.lineToPoint(*first);
                }
                for p in &stroke[1..] {
                    path.lineToPoint(*p);
                }
                path.stroke();
            }
            NSGraphicsContext::restoreGraphicsState_class();
        }
    }
);

impl PickView {
    /// The area is chosen: tell the caller, read the window's pixels off
    /// the main thread, and start the markup step.
    fn choose(&self) {
        let Some(mut rect) = self.rect() else { return };
        let whole = rect.size.width <= 0. || rect.size.height <= 0.;
        if whole {
            rect = self.bounds();
        }
        let state = self.ivars();
        state.chosen.set(Some(rect));
        state.whole.set(whole);
        let _ = state.tx.try_send(Picked::Chosen {
            rect: (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height),
            whole,
        });
        self.show_bar(rect);
        self.setNeedsDisplay(true);
        let (Some(parent), Some(overlay)) =
            (state.parent.borrow().clone(), state.overlay.borrow().clone())
        else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else { return };
        // The window server's space: global points from the primary
        // screen's top-left.
        let top = NSScreen::screens(mtm)
            .firstObject()
            .map_or(0., |screen| screen.frame().size.height);
        let frame = overlay.frame();
        let area = Area {
            x: frame.origin.x + rect.origin.x,
            y: top - (frame.origin.y + frame.size.height) + rect.origin.y,
            w: rect.size.width,
            h: rect.size.height,
        };
        let (number, scale) = (parent.windowNumber() as u32, parent.backingScaleFactor());
        let token = state.token;
        let grabber = *GRABBER.lock().unwrap();
        std::thread::spawn(move || {
            let read = grabber(number, area, scale).and_then(|frozen| {
                // The markup step shows it: encoded here, decoded by AppKit.
                let mut png = Vec::new();
                image::codecs::png::PngEncoder::new_with_quality(
                    &mut png,
                    image::codecs::png::CompressionType::Fast,
                    image::codecs::png::FilterType::NoFilter,
                )
                .write_image(&frozen.rgba, frozen.width, frozen.height, image::ExtendedColorType::Rgba8)
                .map_err(|_| "Powermove couldn't read its window. Try Capture Window again.".to_owned())?;
                Ok((frozen, png))
            });
            let read = Mutex::new(Some(read));
            let arrive = block2::RcBlock::new(move || {
                if let Some(read) = read.lock().unwrap().take() {
                    arrived(token, read);
                }
            });
            unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&arrive) };
        });
    }

    /// The picture the area froze: shown under the pen; Attach is ready.
    fn freeze(&self, frozen: Frozen, png: Vec<u8>) {
        let data = NSData::with_bytes(&png);
        *self.ivars().picture.borrow_mut() = NSImage::initWithData(NSImage::alloc(), &data);
        *self.ivars().frozen.borrow_mut() = Some(frozen);
        if let Some(bar) = self.ivars().bar.borrow().as_ref() {
            if let Some(attach) = bar.button(ATTACH) {
                attach.setEnabled(true);
            }
        }
        if let Some(rect) = self.ivars().chosen.get() {
            self.show_bar(rect);
        }
        self.setNeedsDisplay(true);
    }

    /// Attach: the frozen picture with the strokes burned in (once it has
    /// been read).
    fn attach(&self) {
        let state = self.ivars();
        let (Some(r), Some(mut image)) = (state.chosen.get(), state.frozen.borrow().clone()) else {
            return;
        };
        let strokes: Vec<Vec<(f64, f64)>> = state
            .strokes
            .borrow()
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.iter()
                    .map(|p| ((p.x - r.origin.x) * image.scale, (p.y - r.origin.y) * image.scale))
                    .collect()
            })
            .collect();
        let marked = !strokes.is_empty();
        if marked {
            let radius = (PEN_WIDTH / 2. * image.scale).max(1.);
            burn_strokes(&mut image, &strokes, radius);
        }
        finish(
            self,
            Picked::Attached(Selection {
                rect: (r.origin.x, r.origin.y, r.size.width, r.size.height),
                whole: state.whole.get(),
                image,
                marked,
            }),
        );
    }

    /// The floating capsule, in the toolbar's glass: the hint before the
    /// area is chosen; then Clear, Cancel and Attach under the area (over
    /// its foot when there is no room, at the window's foot for the whole
    /// window).
    fn show_bar(&self, rect: NSRect) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let state = self.ivars();
        let markup = state.chosen.get().is_some();
        let had_actions = state
            .bar
            .borrow()
            .as_ref()
            .is_some_and(|bar| bar.button(ATTACH).is_some());
        if markup != had_actions {
            if let Some(old) = state.bar.borrow_mut().take() {
                old.root.removeFromSuperview();
            }
        }
        if state.bar.borrow().is_none() {
            let target: &AnyObject = self.as_ref();
            let items: &[Item<'_>] = if markup {
                &[Item::Text("Clear"), Item::Text("Cancel"), Item::Text("Attach")]
            } else {
                &[]
            };
            let bar = Capsule::new(items, "region-pick", &state.tokens, target, sel!(pmBar:), mtm);
            if let Some(attach) = bar.button(ATTACH) {
                attach.setKeyEquivalent(&objc2_foundation::NSString::from_str("\r"));
                attach.setEnabled(state.frozen.borrow().is_some());
            }
            self.addSubview(&bar.root);
            *state.bar.borrow_mut() = Some(bar);
        }
        let bar = state.bar.borrow();
        let Some(bar) = bar.as_ref() else { return };
        let label = if !markup {
            "Click to capture the window, or drag over part of it"
        } else if state.frozen.borrow().is_none() {
            "Capturing…"
        } else {
            "Draw to mark it up"
        };
        let (w, h) = bar.set_lines(label, "", None, f64::MAX);
        let (w, h) = (w + 2. * MARGIN, h + 2. * MARGIN);
        let bounds = self.bounds();
        let (x, y) = if !markup {
            ((bounds.size.width - w) / 2., 24. - MARGIN)
        } else if state.whole.get() {
            ((bounds.size.width - w) / 2., bounds.size.height - h - 24. + MARGIN)
        } else {
            let below = rect.origin.y + rect.size.height + 8. - MARGIN;
            let y = if below + h > bounds.size.height {
                (rect.origin.y + rect.size.height - h - 8. + MARGIN).max(0.)
            } else {
                below
            };
            (rect.origin.x + rect.size.width - w + MARGIN, y)
        };
        let x = x.clamp(0., (bounds.size.width - w).max(0.));
        bar.root.setFrameOrigin(NSPoint::new(x, y));
        if let Some(window) = self.window() {
            window.invalidateCursorRectsForView(self);
        }
    }

    fn rect(&self) -> Option<NSRect> {
        let (a, b) = (self.ivars().start.get()?, self.ivars().end.get()?);
        let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
        let (w, h) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        // A click, not a drag: a box of no size where it was.
        Some(if w < 3. && h < 3. {
            NSRect::new(NSPoint::new(a.x, a.y), NSSize::new(0., 0.))
        } else {
            NSRect::new(NSPoint::new(x0, y0), NSSize::new(w, h))
        })
    }
}

/// A read of the window arrived on the main thread: for the pick still in
/// progress (`token`), freeze it, or end the pick with the failure.
fn arrived(token: u64, read: Result<(Frozen, Vec<u8>), String>) {
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else { return };
    if view.ivars().token != token || view.ivars().done.get() {
        return;
    }
    match read {
        Ok((frozen, png)) => view.freeze(frozen, png),
        Err(message) => finish(&view, Picked::Failed(message)),
    }
}

fn finish(view: &PickView, picked: Picked) {
    let state = view.ivars();
    if state.done.replace(true) {
        return;
    }
    // Keep the responder alive through teardown and clear the active entry
    // before AppKit calls back into the application.
    let active = PICKING.with(|p| p.borrow_mut().take());
    let overlay = state.overlay.borrow_mut().take();
    let parent = state.parent.borrow_mut().take();
    if let Some(overlay) = overlay {
        if let Some(parent) = parent.filter(|parent| {
            overlay.parentWindow().is_some_and(|attached| std::ptr::eq(&*attached, &**parent))
        }) {
            parent.removeChildWindow(&overlay);
        }
        overlay.orderOut(None);
    }
    let _ = state.tx.try_send(picked);
    drop(active);
}

thread_local! {
    /// The pick in progress (one at a time), kept until it answers.
    static PICKING: RefCell<Option<Retained<PickView>>> = const { RefCell::new(None) };
}
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// A key while a pick is in progress: a plain, non-repeating Escape cancels
/// it and Return or Enter attaches it once its picture is frozen, only from
/// the window it was started over. Whether the key was the pick's.
pub fn key(event: &NSEvent) -> bool {
    if event.r#type() != NSEventType::KeyDown {
        return false;
    }
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else {
        return false;
    };
    let state = view.ivars();
    let owned = state
        .parent
        .borrow()
        .as_ref()
        .is_some_and(|parent| parent.windowNumber() == event.windowNumber())
        || state
            .overlay
            .borrow()
            .as_ref()
            .is_some_and(|overlay| overlay.windowNumber() == event.windowNumber());
    let modifiers = event.modifierFlags()
        & (NSEventModifierFlags::Command
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Shift);
    if !owned || event.isARepeat() || !modifiers.is_empty() {
        return false;
    }
    match event.keyCode() {
        53 => {
            finish(&view, Picked::Cancelled);
            true
        }
        36 | 76 if state.chosen.get().is_some() => {
            // Before the picture is frozen, Return waits for it.
            view.attach();
            true
        }
        _ => false,
    }
}

/// Cancels the pick in progress; whether there was one.
pub fn cancel() -> bool {
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else {
        return false;
    };
    finish(&view, Picked::Cancelled);
    true
}

/// Cancels the pick over `window`, if one is in progress there, on the next
/// turn of the run loop: the caller may be inside a GPUI update (an editor
/// closing or replacing its project), and ordering the overlay out calls
/// AppKit back synchronously. A pick started meanwhile is not affected.
pub fn cancel_over(window: &NSWindow) -> bool {
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else {
        return false;
    };
    if !view.ivars().parent.borrow().as_ref().is_some_and(|parent| std::ptr::eq(&**parent, window)) {
        return false;
    }
    let block = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSTimer>| {
        finish(&view, Picked::Cancelled)
    });
    let timer = unsafe {
        objc2_foundation::NSTimer::timerWithTimeInterval_repeats_block(0., false, &block)
    };
    unsafe {
        objc2_foundation::NSRunLoop::mainRunLoop()
            .addTimer_forMode(&timer, objc2_foundation::NSRunLoopCommonModes)
    };
    true
}

/// Starts a pick over `window`'s content; the receiver gets `Chosen`, then
/// the answer. A pick already in progress is cancelled first.
pub fn pick(window: &NSWindow, tokens: &pm_design::Tokens) -> async_channel::Receiver<Picked> {
    let (tx, rx) = async_channel::bounded(2);
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = tx.try_send(Picked::Cancelled);
        return rx;
    };
    let frame = window.contentRectForFrameRect(window.frame());
    if !window.isVisible() || window.contentView().is_none()
        || ![frame.origin.x, frame.origin.y, frame.size.width, frame.size.height]
            .into_iter().all(f64::is_finite)
        || frame.size.width <= 0. || frame.size.height <= 0.
    {
        let _ = tx.try_send(Picked::Cancelled);
        return rx;
    }
    cancel();
    let overlay = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        frame,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    unsafe { overlay.setReleasedWhenClosed(false) };
    overlay.setOpaque(false);
    overlay.setBackgroundColor(Some(&NSColor::clearColor()));
    overlay.setHasShadow(false);
    overlay.setIgnoresMouseEvents(false);
    let view = PickView::alloc(mtm).set_ivars(Pick {
        tx,
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        tokens: tokens.clone(),
        start: Cell::new(None),
        end: Cell::new(None),
        chosen: Cell::new(None),
        whole: Cell::new(false),
        frozen: RefCell::new(None),
        picture: RefCell::new(None),
        strokes: RefCell::new(Vec::new()),
        done: Cell::new(false),
        overlay: RefCell::new(Some(overlay.clone())),
        parent: RefCell::new(Some(window.retain())),
        bar: RefCell::new(None),
    });
    let view: Retained<PickView> = unsafe {
        msg_send![super(view), initWithFrame: NSRect::new(NSPoint::new(0., 0.), frame.size)]
    };
    overlay.setContentView(Some(&view));
    view.show_bar(NSRect::ZERO);
    // Escape and Return reach the pick through the shell's key monitor
    // (`key`): the editor keeps the keyboard, the overlay never becomes key.
    PICKING.with(|p| *p.borrow_mut() = Some(view.clone()));
    unsafe { window.addChildWindow_ordered(&overlay, NSWindowOrderingMode::Above) };
    if !view.ivars().done.get() {
        if overlay.parentWindow().is_some() {
            overlay.invalidateCursorRectsForView(&view);
        } else {
            finish(&view, Picked::Cancelled);
        }
    }
    rx
}

/// Main-thread AppKit check (`tests/region_pick.rs`): a pick over an editor
/// ends when the editor closes or its project is replaced, without a run of
/// AppKit inside the caller, and a fresh pick then works. Then real mouse
/// and key events: a drag chooses a box, its picture is frozen, a stroke is
/// drawn, Return and Escape from another window (or held, or with a
/// modifier) are refused, and Return attaches exactly the box's pixels with
/// the stroke burned in; a click takes the whole window, and Cancel ends it.
#[cfg(any(debug_assertions, feature = "test-support"))]
pub fn check_region_pick() {
    use std::sync::atomic::AtomicBool;
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
    let tokens = pm_design::Tokens::new(pm_design::Scheme::Light, pm_design::Accessibility::default());
    let window = |x: f64| {
        let w = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(x, -20000.), NSSize::new(320., 200.)),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { w.setReleasedWhenClosed(false) };
        // Off screen and behind everything: never in front of anyone.
        w.orderBack(None);
        w
    };
    let turn = || {
        objc2_foundation::NSRunLoop::currentRunLoop().runUntilDate(
            &objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.05),
        )
    };
    let children = |w: &NSWindow| w.childWindows().map_or(0, |c| c.count());
    let (editor, other) = (window(-20000.), window(-19000.));
    assert!(editor.isVisible(), "the editor is ordered in");

    // The editor closes while the pick waits.
    let closed = pick(&editor, &tokens);
    assert_eq!(children(&editor), 1, "the overlay is over the editor");
    assert!(!cancel_over(&other), "another editor's teardown leaves it");
    assert!(cancel_over(&editor));
    assert!(closed.try_recv().is_err(), "nothing runs inside the caller");
    assert_eq!(children(&editor), 1);
    turn();
    assert_eq!(closed.try_recv(), Ok(Picked::Cancelled));
    assert_eq!(children(&editor), 0);
    assert!(!cancel(), "no pick is left");

    // The project is replaced, and a fresh pick starts before the deferred
    // cancel runs: the fresh one survives it.
    let replaced = pick(&editor, &tokens);
    assert!(cancel_over(&editor));
    let fresh = pick(&editor, &tokens);
    assert_eq!(replaced.try_recv(), Ok(Picked::Cancelled));
    turn();
    assert!(fresh.try_recv().is_err(), "the fresh pick still waits");
    assert_eq!(children(&editor), 1);
    assert!(cancel());
    assert_eq!(fresh.try_recv(), Ok(Picked::Cancelled));
    assert_eq!(children(&editor), 0);

    // The window's pixels: a known picture at two pixels a point.
    static AREA: Mutex<Option<(u32, Area)>> = Mutex::new(None);
    static OFF_MAIN: AtomicBool = AtomicBool::new(false);
    fn picture(number: u32, area: Area, _: f64) -> Result<Frozen, String> {
        let scale = 2.;
        OFF_MAIN.store(MainThreadMarker::new().is_none(), Ordering::SeqCst);
        *AREA.lock().unwrap() = Some((number, area));
        let (w, h) = ((area.w * scale) as u32, (area.h * scale) as u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                rgba.extend([(x % 256) as u8, (y % 256) as u8, 7, 255]);
            }
        }
        Ok(Frozen { width: w, height: h, rgba, scale })
    }
    let previous = set_grabber(picture);
    let active = || PICKING.with(|p| p.borrow().clone()).expect("a pick in progress");
    let overlay = |view: &PickView| view.ivars().overlay.borrow().clone().expect("its overlay");
    // A mouse event at `at` (the view's top-left points) on the overlay.
    let mouse = |kind: NSEventType, at: (f64, f64)| {
        let view = active();
        let overlay = overlay(&view);
        let height = view.bounds().size.height;
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            NSPoint::new(at.0, height - at.1),
            NSEventModifierFlags::empty(),
            0.,
            overlay.windowNumber(),
            None,
            0,
            1,
            1.,
        )
        .expect("a mouse event");
        overlay.sendEvent(&event);
    };
    let key = |window: &NSWindow, code: u16, flags: NSEventModifierFlags, repeat: bool| {
        let text = objc2_foundation::NSString::from_str(if code == 53 { "\u{1b}" } else { "\r" });
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0., 0.),
            flags,
            0.,
            window.windowNumber(),
            None,
            &text,
            &text,
            repeat,
            code,
        )
        .expect("a key event");
        super::region_pick::key(&event)
    };
    let settle = |view: &PickView| {
        for _ in 0..40 {
            if view.ivars().frozen.borrow().is_some() {
                return;
            }
            turn();
        }
        panic!("the picture was never frozen");
    };

    // A drag over a box, then a stroke across it.
    let marked = pick(&editor, &tokens);
    mouse(NSEventType::LeftMouseDown, (40., 30.));
    mouse(NSEventType::LeftMouseDragged, (140., 80.));
    mouse(NSEventType::LeftMouseUp, (240., 130.));
    assert_eq!(
        marked.try_recv(),
        Ok(Picked::Chosen { rect: (40., 30., 200., 100.), whole: false }),
        "choosing the box is told at once"
    );
    let view = active();
    settle(&view);
    assert!(OFF_MAIN.load(Ordering::SeqCst), "the window is read off the main thread");
    let frame = overlay(&view).frame();
    let top = NSScreen::screens(mtm).firstObject().map_or(0., |s| s.frame().size.height);
    assert_eq!(
        *AREA.lock().unwrap(),
        Some((
            editor.windowNumber() as u32,
            Area { x: frame.origin.x + 40., y: top - (frame.origin.y + frame.size.height) + 30., w: 200., h: 100. }
        )),
        "only the box is read, from the editor's own window"
    );
    assert!(
        view.ivars().bar.borrow().as_ref().and_then(|b| b.button(ATTACH)).is_some_and(|b| b.isEnabled()),
        "Attach is ready once the picture is frozen"
    );
    mouse(NSEventType::LeftMouseDown, (60., 50.));
    mouse(NSEventType::LeftMouseDragged, (100., 50.));
    mouse(NSEventType::LeftMouseDragged, (140., 50.));
    mouse(NSEventType::LeftMouseUp, (140., 50.));
    // A stroke started off the picture isn't ink.
    mouse(NSEventType::LeftMouseDown, (300., 190.));
    mouse(NSEventType::LeftMouseUp, (310., 190.));
    assert_eq!(view.ivars().strokes.borrow().len(), 1);
    // A still of the markup step, for review (never in a test's output).
    if let Some(path) = std::env::var_os("PM_REGION_PICK_STILL") {
        view.displayIfNeeded();
        if let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(view.bounds()) {
            view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &rep);
            if let Some(png) = unsafe {
                rep.representationUsingType_properties(
                    NSBitmapImageFileType::PNG,
                    &objc2_foundation::NSDictionary::new(),
                )
            } {
                let _ = std::fs::write(path, png.to_vec());
            }
        }
    }

    // Only a plain Return or Escape from the editor itself counts.
    assert!(!key(&other, 36, NSEventModifierFlags::empty(), false), "Return in another window");
    assert!(!key(&other, 53, NSEventModifierFlags::empty(), false), "Escape in another window");
    assert!(!key(&editor, 36, NSEventModifierFlags::empty(), true), "a held Return");
    assert!(!key(&editor, 36, NSEventModifierFlags::Command, false), "⌘Return");
    assert!(marked.try_recv().is_err(), "the pick still waits");
    assert_eq!(children(&editor), 1);
    assert!(key(&editor, 36, NSEventModifierFlags::empty(), false), "Return attaches");
    let Ok(Picked::Attached(selection)) = marked.try_recv() else {
        panic!("Return attached the box");
    };
    assert_eq!(selection.rect, (40., 30., 200., 100.));
    assert!(!selection.whole && selection.marked);
    let image = &selection.image;
    assert_eq!((image.width, image.height), (400, 200), "the box at two pixels a point");
    let at = |x: u32, y: u32| {
        let i = ((y * image.width + x) * 4) as usize;
        [image.rgba[i], image.rgba[i + 1], image.rgba[i + 2], image.rgba[i + 3]]
    };
    let [r, g, b] = PEN_RGB;
    assert_eq!(at(100, 40), [r, g, b, 255], "the stroke, burned in where it was drawn");
    assert_eq!(at(160, 40), [r, g, b, 255]);
    assert_eq!(at(100, 150), [100, 150, 7, 255], "elsewhere, the frozen picture itself");
    assert_eq!(at(399, 199), [(399 % 256) as u8, 199, 7, 255]);
    assert_eq!(at(20, 40), [20, 40, 7, 255], "before the stroke starts");
    assert_eq!(children(&editor), 0);

    // A click takes the whole window; Cancel answers nothing.
    let clicked = pick(&editor, &tokens);
    mouse(NSEventType::LeftMouseDown, (100., 100.));
    mouse(NSEventType::LeftMouseUp, (100., 100.));
    assert_eq!(
        clicked.try_recv(),
        Ok(Picked::Chosen { rect: (0., 0., 320., 200.), whole: true })
    );
    let view = active();
    settle(&view);
    let cancel_button = view.ivars().bar.borrow().as_ref().and_then(|b| b.button(CANCEL)).expect("Cancel");
    unsafe { cancel_button.performClick(None) };
    assert_eq!(clicked.try_recv(), Ok(Picked::Cancelled));
    assert_eq!(children(&editor), 0);

    // A failed read ends the pick with what to tell the person.
    fn unreadable(_: u32, _: Area, _: f64) -> Result<Frozen, String> {
        Err("unreadable".into())
    }
    set_grabber(unreadable);
    let failed = pick(&editor, &tokens);
    mouse(NSEventType::LeftMouseDown, (100., 100.));
    mouse(NSEventType::LeftMouseUp, (100., 100.));
    assert!(matches!(failed.try_recv(), Ok(Picked::Chosen { .. })));
    for _ in 0..40 {
        if !failed.is_empty() {
            break;
        }
        turn();
    }
    assert_eq!(failed.try_recv(), Ok(Picked::Failed("unreadable".into())));
    assert_eq!(children(&editor), 0);

    set_grabber(previous);
    editor.close();
    other.close();
    println!("region_pick: ok");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_strokes_are_burned_in_the_pen_colour_and_stay_inside_the_picture() {
        let (w, h) = (20u32, 10u32);
        let mut image = Frozen { width: w, height: h, rgba: vec![0u8; (w * h * 4) as usize], scale: 1. };
        // A stroke across the middle, running off the right edge.
        burn_strokes(&mut image, &[vec![(2., 5.), (30., 5.)]], 1.5);
        let at = |image: &Frozen, x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [image.rgba[i], image.rgba[i + 1], image.rgba[i + 2], image.rgba[i + 3]]
        };
        let [r, g, b] = PEN_RGB;
        assert_eq!(at(&image, 10, 5), [r, g, b, 255], "on the line: the pen");
        assert_eq!(at(&image, 19, 5), [r, g, b, 255], "to the picture's edge");
        assert_eq!(at(&image, 10, 0), [0, 0, 0, 0], "far off it: untouched");
        assert_eq!(at(&image, 0, 9), [0, 0, 0, 0]);
        // An empty stroke, or one wholly outside: nothing changes.
        let before = image.clone();
        burn_strokes(&mut image, &[vec![]], 1.5);
        burn_strokes(&mut image, &[vec![(100., 100.), (120., 100.)]], 1.5);
        assert_eq!(image, before);
    }
}
