//! A panel of floating cards hung from something in the window, as the model
//! picker's: a clear, borderless child of the editor window. It closes on a
//! press outside it, Escape, the app going inactive, and its window moving or
//! resizing.
use super::*;
use objc2::Message;
use objc2_foundation::{NSNotification, NSNotificationCenter};
use objc2_foundation::NSValue;
use objc2_quartz_core::{
    CAAnimationGroup, CABasicAnimation, CALayer, CAMediaTiming, CASpringAnimation, CATransform3D, NSValueCATransform3DAdditions,
    kCAFillModeForwards,
};
use pm_design::motion::Spring;

type Watcher = Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>;
struct Inner {
    window: Retained<PopupWindow>,
    parent: Retained<NSWindow>,
    /// What it hangs from and the room it stays inside, in screen points.
    from: NSRect,
    room: NSRect,
    /// Room round the cards for their shadows.
    shadow: f64,
    /// As wide as it opened: it is about the middle of what it hangs from, and
    /// what comes beside it later moves none of it.
    wide: Cell<Option<f64>>,
    gap: f64,
    motion: pm_design::Motion,
    /// Fades only.
    still: bool,
    watchers: Vec<Watcher>,
    monitor: Option<Retained<AnyObject>>,
    /// `None` once it closed.
    closed: Option<Box<dyn FnOnce()>>,
}
#[derive(Clone)]
pub(super) struct Floating(Rc<RefCell<Inner>>);

/// `room` with `by` left free along its edges.
fn inset(room: NSRect, by: f64) -> NSRect {
    let size = NSSize::new(room.size.width - 2. * by, room.size.height - 2. * by);
    NSRect::new(NSPoint::new(room.origin.x + by, room.origin.y + by), size)
}
/// A development launch for captures (`PM_NATIVE_REVIEW_OPEN`).
fn reviewing() -> bool {
    cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_REVIEW_OPEN").is_some()
}

impl Floating {
    /// Hung from `from`, in `parent`'s screen points, not shown yet.
    pub(super) fn new(parent: &NSWindow, title: &str, from: NSRect, t: &Tokens, closed: impl FnOnce() + 'static) -> Self {
        let mtm = parent.mtm();
        let window: Retained<PopupWindow> = unsafe {
            msg_send![PopupWindow::alloc(mtm),initWithContentRect:NSRect::new(NSPoint::ZERO, NSSize::new(1., 1.)),styleMask:NSWindowStyleMask::Borderless,backing:NSBackingStoreType::Buffered,defer:false]
        };
        unsafe { window.setReleasedWhenClosed(false) };
        gpui_macos::child_window::apply(&window);
        window.setTitle(&NSString::from_str(title));
        window.setOpaque(false);
        window.setHasShadow(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        appearance(&window, t);
        let shape = agent_chooser::Shape::new(t);
        let visible = parent.screen().map_or(parent.frame(), |screen| screen.visibleFrame());
        let panel = Self(Rc::new(RefCell::new(Inner {
            window,
            parent: parent.retain(),
            from,
            room: inset(agent_chooser::intersection(parent.frame(), visible), shape.gap),
            shadow: shape.shadow,
            wide: Cell::new(None),
            gap: shape.offset,
            motion: t.motion,
            still: t.accessibility.reduce_motion,
            watchers: vec![],
            monitor: None,
            closed: Some(Box::new(closed)),
        })));
        panel.watch();
        panel
    }
    fn watch(&self) {
        let (parent, number) = {
            let inner = self.0.borrow();
            (inner.parent.clone(), inner.window.windowNumber())
        };
        let app = NSApplication::sharedApplication(parent.mtm());
        let center = NSNotificationCenter::defaultCenter();
        let watched: [(&NSString, &AnyObject); 3] = unsafe {
            [
                (NSApplicationDidResignActiveNotification, &app),
                (NSWindowDidMoveNotification, &parent),
                (NSWindowDidResizeNotification, &parent),
            ]
        };
        // A review launch is looked at from behind other apps' windows.
        for (name, object) in watched.into_iter().skip(usize::from(reviewing())) {
            let weak = Rc::downgrade(&self.0);
            let close = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).close();
                }
            });
            let watcher =
                unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), Some(object), None, &close) };
            self.0.borrow_mut().watchers.push(watcher);
        }
        let weak = Rc::downgrade(&self.0);
        let pressed = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            let Some(inner) = weak.upgrade() else { return event.as_ptr() };
            if unsafe { event.as_ref() }.windowNumber() == number {
                return event.as_ptr();
            }
            let (from, at) = (inner.borrow().from, NSEvent::mouseLocation());
            Self(inner).close();
            // What it hangs from toggles it: that press goes no further.
            let on = at.x >= from.origin.x
                && at.x < from.origin.x + from.size.width
                && at.y >= from.origin.y
                && at.y < from.origin.y + from.size.height;
            if on { std::ptr::null_mut() } else { event.as_ptr() }
        });
        let presses = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        self.0.borrow_mut().monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(presses, &pressed) };
    }
    /// Grows out of what it hangs from, or goes back into it: `view`'s layer
    /// from where it is on screen now, so a press may turn it round.
    fn grow(&self, view: &NSView, opens: bool) -> f64 {
        let inner = self.0.borrow();
        view.setWantsLayer(true);
        // Opened from the keyboard it is there at once.
        let app = NSApplication::sharedApplication(view.mtm());
        let keys = app.currentEvent().is_some_and(|event| event.r#type() == NSEventType::KeyDown);
        let Some(layer) = view.layer().filter(|_| !keys) else { return 0. };
        let (motion, frame) = (inner.motion, inner.window.frame());
        let from = inner.from;
        let x = from.origin.x + from.size.width / 2. - frame.origin.x;
        let up = from.origin.y - frame.origin.y;
        let y = if layer.isGeometryFlipped() { frame.size.height - up } else { up };
        let least = if inner.still { 1. } else { motion.start_scale };
        // SAFETY: a copy of the layer's state, read at once.
        let now = unsafe { layer.presentationLayer() }.filter(|_| !opens);
        let whole = CATransform3D::new_scale(1., 1., 1.);
        let small = CATransform3D { m41: x * (1. - least), m42: y * (1. - least), ..CATransform3D::new_scale(least, least, 1.) };
        let (scale, shown) = now.map_or((small, 0.), |now: Retained<CALayer>| (now.transform(), now.opacity()));
        let (to, end) = if opens { (whole, 1.) } else { (small, 0.) };
        let fade = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
        let spring = Spring::perceptual(motion.enter, 0.);
        let turn = CASpringAnimation::animationWithKeyPath(Some(&NSString::from_str("transform")));
        turn.setMass(1.);
        turn.setStiffness(spring.stiffness.into());
        turn.setDamping(spring.damping.into());
        // SAFETY: numbers and transforms for the key paths that take them.
        unsafe {
            fade.setFromValue(Some(&NSNumber::new_f32(shown)));
            fade.setToValue(Some(&NSNumber::new_f32(end)));
            turn.setFromValue(Some(&NSValue::valueWithCATransform3D(scale)));
            turn.setToValue(Some(&NSValue::valueWithCATransform3D(to)));
            fade.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(kCAMediaTimingFunctionEaseOut)));
        }
        let seconds = if opens { turn.settlingDuration() } else { motion.exit };
        fade.setDuration(motion.exit);
        turn.setDuration(seconds);
        let both = CAAnimationGroup::animation();
        both.setAnimations(Some(&NSArray::from_retained_slice(&[Retained::into_super(Retained::into_super(fade)), {
            let turn: Retained<CABasicAnimation> = Retained::into_super(turn);
            Retained::into_super(Retained::into_super(turn))
        }])));
        both.setDuration(seconds);
        if !opens {
            unsafe { both.setFillMode(kCAFillModeForwards) };
            both.setRemovedOnCompletion(false);
        }
        layer.addAnimation_forKey(&both, Some(&NSString::from_str("grow")));
        seconds
    }
    /// Shows `view`, whose cards stand `shadow` in from each edge.
    pub(super) fn show(&self, view: &NSView) {
        let (window, parent) = {
            let inner = self.0.borrow();
            (inner.window.clone(), inner.parent.clone())
        };
        // The window makes its content its own size, so the view's is read first.
        let size = view.frame().size;
        window.setContentView(Some(view));
        self.fit(size);
        gpui_macos::child_window::attach(&window, &parent);
        self.grow(view, true);
        gpui_macos::child_window::show(&window, true);
        if reviewing() {
            window.setHidesOnDeactivate(false);
        }
        window.makeFirstResponder(Some(view));
    }
    /// Stands under what it hangs from, about its middle, for a view of `size`.
    pub(super) fn fit(&self, size: NSSize) {
        let inner = self.0.borrow();
        let cards = NSSize::new(size.width - 2. * inner.shadow, size.height - 2. * inner.shadow);
        let wide = inner.wide.get().unwrap_or(cards.width);
        inner.wide.set(Some(wide));
        let lead = (wide - inner.from.size.width) / 2.;
        let at = agent_chooser::placement(cards, inner.from, lead, inner.room, inner.gap);
        let origin = NSPoint::new((at.origin.x - inner.shadow).round(), (at.origin.y - inner.shadow).round());
        inner.window.setFrame_display(NSRect::new(origin, size), true);
    }
    pub(super) fn is_open(&self) -> bool {
        self.0.borrow().closed.is_some()
    }
    /// Whether `event` was sent to it.
    pub(super) fn owns(&self, event: &NSEvent) -> bool {
        self.is_open() && self.0.borrow().window.windowNumber() == event.windowNumber()
    }
    pub(super) fn close(&self) {
        let (window, watchers, monitor, closed) = {
            let mut inner = self.0.borrow_mut();
            let Some(closed) = inner.closed.take() else { return };
            let watchers = std::mem::take(&mut inner.watchers);
            (inner.window.clone(), watchers, inner.monitor.take(), closed)
        };
        let center = NSNotificationCenter::defaultCenter();
        for watcher in watchers {
            unsafe { center.removeObserver(watcher.as_ref()) };
        }
        if let Some(monitor) = monitor {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        // Gone at once to the pointer; ordered out once it has faded, never in
        // the event that closed it, as the chooser is.
        gpui_macos::child_window::leave(&window);
        window.setIgnoresMouseEvents(true);
        let active = NSApplication::sharedApplication(window.mtm()).isActive();
        let seconds = window.contentView().filter(|_| active || reviewing()).map_or(0., |view| self.grow(&view, false));
        if seconds == 0. {
            window.setAlphaValue(0.);
        }
        let out = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSTimer>| {
            window.orderOut(None);
            window.setContentView(None);
        });
        unsafe { objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(seconds, false, &out) };
        closed();
    }
}
