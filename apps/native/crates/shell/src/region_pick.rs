//! Select part of the screen for the agent (v1's composer, PM-399): a
//! crosshair over a window's content; dragging draws the box over a light
//! wash. Releasing it starts the markup step: the person can draw on the
//! picture with a red pen, then Attach (Return) answers the box and the
//! strokes; Cancel or Escape answers nothing. A click without a drag
//! answers a box of no size at that point (the composition or panel there).
//!
//! The box and the strokes are in the window's content, in top-left points.
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, RefCell};

/// What the person selected: the box, and the strokes drawn over it (each a
/// polyline), all in the window's content in top-left points.
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub rect: (f64, f64, f64, f64),
    pub strokes: Vec<Vec<(f64, f64)>>,
}

/// The selection, or `None` (Escape or Cancel).
pub type Picked = Option<Selection>;

/// The pen: the system red, this wide in points.
pub const PEN_RGB: [u8; 3] = [255, 59, 48];
pub const PEN_WIDTH: f64 = 4.;

pub struct Pick {
    tx: async_channel::Sender<Picked>,
    start: Cell<Option<NSPoint>>,
    end: Cell<Option<NSPoint>>,
    /// The box once released: the markup step is on.
    chosen: Cell<Option<NSRect>>,
    strokes: RefCell<Vec<Vec<NSPoint>>>,
    done: Cell<bool>,
    overlay: RefCell<Option<Retained<NSPanel>>>,
    parent: RefCell<Option<Retained<NSWindow>>>,
}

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
            if self.ivars().chosen.get().is_some() {
                self.ivars().strokes.borrow_mut().push(vec![at]);
            } else {
                // The opening hint gives way to the box.
                for view in self.subviews().iter() {
                    view.removeFromSuperview();
                }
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
            if self.ivars().chosen.get().is_some() {
                return;
            }
            self.ivars().end.set(Some(self.convertPoint_fromView(event.locationInWindow(), None)));
            if let Some(rect) = self.rect() {
                self.ivars().chosen.set(Some(rect));
                self.show_markup_bar(rect);
            }
            self.setNeedsDisplay(true);
        }
        #[unsafe(method(pmAttach:))]
        fn attach_clicked(&self, _: Option<&AnyObject>) {
            self.attach();
        }
        #[unsafe(method(pmCancel:))]
        fn cancel_clicked(&self, _: Option<&AnyObject>) {
            finish(self, None);
        }
        #[unsafe(method(pmClear:))]
        fn clear_clicked(&self, _: Option<&AnyObject>) {
            self.ivars().strokes.borrow_mut().clear();
            self.setNeedsDisplay(true);
        }
        #[unsafe(method(drawRect:))]
        fn draw(&self, _: NSRect) {
            // Dim enough to read over a dark editor as well as a light one.
            // A click (a box of no size) marks up the whole window: no wash.
            let chosen = self.ivars().chosen.get();
            let whole = chosen.is_some_and(|r| r.size.width <= 0. || r.size.height <= 0.);
            if !whole {
                NSColor::colorWithWhite_alpha(0., 0.35).setFill();
                NSRectFill(self.bounds());
            }
            if let Some(r) = chosen.or_else(|| self.rect()).filter(|r| r.size.width > 0. && r.size.height > 0.) {
                NSRectFillUsingOperation(r, NSCompositingOperation::Clear);
                NSColor::colorWithWhite_alpha(1., 0.9).setStroke();
                let path = NSBezierPath::bezierPathWithRect(NSRect::new(
                    NSPoint::new(r.origin.x + 0.5, r.origin.y + 0.5),
                    NSSize::new((r.size.width - 1.).max(0.), (r.size.height - 1.).max(0.)),
                ));
                path.setLineWidth(1.);
                path.stroke();
            }
            let [r, g, b] = PEN_RGB.map(|c| f64::from(c) / 255.);
            NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.).setStroke();
            for stroke in self.ivars().strokes.borrow().iter() {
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
        }
    }
);

impl PickView {
    /// Attach: the box and the strokes.
    fn attach(&self) {
        let Some(r) = self.ivars().chosen.get() else { return };
        let strokes = self
            .ivars()
            .strokes
            .borrow()
            .iter()
            .map(|s| s.iter().map(|p| (p.x, p.y)).collect())
            .collect();
        finish(
            self,
            Some(Selection {
                rect: (r.origin.x, r.origin.y, r.size.width, r.size.height),
                strokes,
            }),
        );
    }
    /// Shown as soon as the pick starts, so the click visibly did something.
    fn show_hint(&self) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let label = NSTextField::labelWithString(
            &NSString::from_str("Click to capture the window, or drag over part of it · Esc to cancel"),
            mtm,
        );
        label.setTextColor(Some(&NSColor::whiteColor()));
        self.addSubview(&self.pill(&[&label], 24., mtm));
    }
    /// A dark rounded strip holding `items` in a row, centred at `top`
    /// (from the view's top edge).
    fn pill(&self, items: &[&NSView], top: f64, mtm: MainThreadMarker) -> Retained<NSView> {
        let gap = 8.;
        let sizes: Vec<NSSize> = items.iter().map(|v| v.fittingSize()).collect();
        let width: f64 = sizes.iter().map(|s| s.width).sum::<f64>()
            + gap * (items.len().max(1) - 1) as f64 + 24.;
        let height = sizes.iter().map(|s| s.height).fold(0., f64::max) + 16.;
        let x = ((self.bounds().size.width - width) / 2.).max(8.);
        let bar = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(x, top), NSSize::new(width, height)),
        );
        bar.setWantsLayer(true);
        if let Some(layer) = bar.layer() {
            let fill = NSColor::colorWithWhite_alpha(0.12, 0.92);
            layer.setBackgroundColor(Some(&fill.CGColor()));
            layer.setCornerRadius(height / 2.);
        }
        let mut cursor = 12.;
        for (view, size) in items.iter().zip(&sizes) {
            view.setFrame(NSRect::new(NSPoint::new(cursor, (height - size.height) / 2.), *size));
            bar.addSubview(view);
            cursor += size.width + gap;
        }
        bar
    }
    /// The markup step's bar: a hint, Clear, Cancel and Attach, under the
    /// box (over its foot when there is no room, at the window's foot for a
    /// whole-window pick).
    fn show_markup_bar(&self, rect: NSRect) {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let target: &AnyObject = self.as_ref();
        let button = |title: &str, action, key: &str| {
            let b = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(target),
                    Some(action),
                    mtm,
                )
            };
            b.setKeyEquivalent(&NSString::from_str(key));
            b
        };
        let hint = NSTextField::labelWithString(&NSString::from_str("Draw to mark it up"), mtm);
        hint.setTextColor(Some(&NSColor::whiteColor()));
        let clear = button("Clear", sel!(pmClear:), "");
        let cancel = button("Cancel", sel!(pmCancel:), "");
        let attach = button("Attach", sel!(pmAttach:), "\r");
        let items: [&NSView; 4] = [&hint, &clear, &cancel, &attach];
        let bar = self.pill(&items, 0., mtm);
        let NSSize { width, height } = bar.frame().size;
        let bounds = self.bounds();
        let whole = rect.size.width <= 0. || rect.size.height <= 0.;
        let (right, below) = if whole {
            (bounds.size.width / 2. + width / 2., bounds.size.height - height - 24.)
        } else {
            (rect.origin.x + rect.size.width, rect.origin.y + rect.size.height + 8.)
        };
        let y = if below + height > bounds.size.height - 8. {
            (rect.origin.y + rect.size.height - height - 8.).max(8.)
        } else {
            below
        };
        let x = (right - width).clamp(8., (bounds.size.width - width - 8.).max(8.));
        bar.setFrameOrigin(NSPoint::new(x, y));
        self.addSubview(&bar);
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

/// Attaches the pick in its markup step (Return); whether there was one.
pub fn confirm() -> bool {
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else {
        return false;
    };
    if view.ivars().chosen.get().is_none() {
        return false;
    }
    view.attach();
    true
}

/// Cancels the pick in progress (Escape); whether there was one.
pub fn cancel() -> bool {
    let Some(view) = PICKING.with(|p| p.borrow().clone()) else {
        return false;
    };
    finish(&view, None);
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
        finish(&view, None)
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

/// Starts a pick over `window`'s content; the receiver gets the box once.
/// A pick already in progress is cancelled first.
pub fn pick(window: &NSWindow) -> async_channel::Receiver<Picked> {
    let (tx, rx) = async_channel::bounded(1);
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = tx.try_send(None);
        return rx;
    };
    let frame = window.contentRectForFrameRect(window.frame());
    if !window.isVisible() || window.contentView().is_none()
        || ![frame.origin.x, frame.origin.y, frame.size.width, frame.size.height]
            .into_iter().all(f64::is_finite)
        || frame.size.width <= 0. || frame.size.height <= 0.
    {
        let _ = tx.try_send(None);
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
        start: Cell::new(None),
        end: Cell::new(None),
        chosen: Cell::new(None),
        strokes: RefCell::new(Vec::new()),
        done: Cell::new(false),
        overlay: RefCell::new(Some(overlay.clone())),
        parent: RefCell::new(Some(window.retain())),
    });
    let view: Retained<PickView> = unsafe {
        msg_send![super(view), initWithFrame: NSRect::new(NSPoint::new(0., 0.), frame.size)]
    };
    overlay.setContentView(Some(&view));
    view.show_hint();
    // Escape cancels through the shell's key monitor (`cancel`): the
    // editor keeps the keyboard, the overlay never becomes key.
    PICKING.with(|p| *p.borrow_mut() = Some(view.clone()));
    unsafe { window.addChildWindow_ordered(&overlay, NSWindowOrderingMode::Above) };
    if !view.ivars().done.get() {
        if overlay.parentWindow().is_some() {
            overlay.invalidateCursorRectsForView(&view);
        } else {
            finish(&view, None);
        }
    }
    rx
}

/// Main-thread AppKit check (`tests/region_pick.rs`): a pick over an editor
/// ends when the editor closes or its project is replaced, without a run of
/// AppKit inside the caller, and a fresh pick then works.
pub fn check_region_pick() {
    let mtm = MainThreadMarker::new().unwrap();
    let _app = NSApplication::sharedApplication(mtm);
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
    let closed = pick(&editor);
    assert_eq!(children(&editor), 1, "the overlay is over the editor");
    assert!(!cancel_over(&other), "another editor's teardown leaves it");
    assert!(cancel_over(&editor));
    assert!(closed.try_recv().is_err(), "nothing runs inside the caller");
    assert_eq!(children(&editor), 1);
    turn();
    assert_eq!(closed.try_recv(), Ok(None));
    assert_eq!(children(&editor), 0);
    assert!(!cancel(), "no pick is left");

    // The project is replaced, and a fresh pick starts before the deferred
    // cancel runs: the fresh one survives it.
    let replaced = pick(&editor);
    assert!(cancel_over(&editor));
    let fresh = pick(&editor);
    assert_eq!(replaced.try_recv(), Ok(None));
    turn();
    assert!(fresh.try_recv().is_err(), "the fresh pick still waits");
    assert_eq!(children(&editor), 1);
    assert!(cancel());
    assert_eq!(fresh.try_recv(), Ok(None));
    assert_eq!(children(&editor), 0);
    editor.close();
    other.close();
    println!("region_pick: ok");
}
