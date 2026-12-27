//! Glass that grows out of a titlebar button into a panel, and back into it:
//! one shape on one spring, from the button's own capsule to the panel's
//! rounded square, so that it may turn round at any moment. The button's words
//! give way to the panel's content on the way, and come back with it.
//!
//! It hangs from the button's trailing top corner, and covers it. What words in
//! the bar open has no glass to grow out of ([`Home::Words`]): it pours out
//! from under them, and their arrow turns over. Either closes as a menu does: on a press outside it, Escape, the app going inactive, and its
//! window moving or resizing.
use super::{versions::{Plain, at}, *};
use objc2::Message;
use objc2_foundation::{NSNotification, NSNotificationCenter};
use objc2_quartz_core::{CADisplayLink, CALayer, CATransaction, CATransform3D, kCACornerCurveContinuous};
use pm_design::motion::{Animated, POINT_PRECISION, Spring};

type Watcher = Retained<ProtocolObject<dyn NSObjectProtocol>>;
/// Room round the glass for its shadow, and for going a little too far.
const ROOM: f64 = 56.;
/// Over it there is less: the window server keeps windows under the menu bar,
/// and a button is no further than this from its window's top.
const OVER: f64 = 8.;
/// How much of the panel's own colour lies in the glass, for words to be read
/// over footage.
const BODY: f64 = 0.82;

/// What stands in the panel: laid out for the time since the last frame, and
/// whether something in it still moves.
type Follows = Box<dyn Fn(f32) -> bool>;

/// What it comes out of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Home {
    /// A button of the toolbar, on glass of its own.
    Glass,
    /// Words in the bar, which stay: it hangs under them. The branch's own
    /// arrow `turns`, and a press on it puts the panel away; the project's
    /// name is for its menu.
    Words { turns: bool },
}
impl Home {
    fn under(self) -> bool {
        self != Self::Glass
    }
}
/// How long a window that is new takes to be on the screen.
const SHOWN: f64 = 0.05;
/// How wide and how high what comes from under words is at first, of what it
/// becomes: it spreads out from their middle, and pours down as it does.
const SPOUT: [f64; 2] = [0.42, 0.14];
/// As far under them as the project's menu is under its name.
const UNDER: f64 = 4.;

struct Shape {
    /// How far it is from the button to the panel: the one clock its width, its
    /// height, how round it is and what stands in it all go by.
    grown: Animated,
    /// How wide the button is, which may change as it goes back into it.
    from: Animated,
    /// How high the panel is.
    tall: Animated,
    /// How much of one that only appears is there.
    there: Animated,
    opens: bool,
    last: Option<f64>,
    /// When it had its first frame.
    since: Option<f64>,
}
struct Inner {
    window: Retained<Pane>,
    parent: Retained<NSWindow>,
    home: Home,
    /// The button's own glass, which isn't seen meanwhile.
    button: Retained<NSView>,
    canvas: Retained<Canvas>,
    glass: Retained<NSGlassEffectView>,
    /// Cuts what stands on the glass to that, and rounds it as that is.
    cut: Retained<CALayer>,
    fill: Retained<NSBox>,
    words: Retained<Plain>,
    /// What the pill says, there.
    said: RefCell<Option<crate::rolling::Rolling>>,
    body: Retained<NSView>,
    /// The capsule it comes from and the panel it becomes.
    from: Cell<NSSize>,
    to: Cell<NSSize>,
    radius: f64,
    shape: RefCell<Shape>,
    follows: Follows,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    still: bool,
    watchers: RefCell<Vec<Watcher>>,
    monitor: RefCell<Option<Retained<AnyObject>>>,
    /// `None` once it closes.
    closed: RefCell<Option<Box<dyn FnOnce()>>>,
}
#[derive(Clone)]
pub(super) struct Morph(Rc<Inner>);
/// The morph for what stands in it, which it holds itself.
pub(super) struct Within(std::rc::Weak<Inner>);
impl Within {
    pub(super) fn get(&self) -> Option<Morph> {
        self.0.upgrade().map(Morph)
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMMorphCanvas"]
    #[ivars = RefCell<std::rc::Weak<Inner>>]
    struct Canvas;
    impl Canvas {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let inner = self.ivars().borrow().upgrade();
            if let Some(inner) = inner {
                Morph(inner).tick(link.targetTimestamp());
            }
        }
    }
    unsafe impl NSObjectProtocol for Canvas {}
);

define_class!(
    /// Its glass looks as its parent's does all the while: a window that is
    /// neither key nor main any more has flat glass, and the button it goes
    /// back into doesn't.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMMorphWindow"]
    struct Pane;
    impl Pane {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_key(&self) -> bool {
            true
        }
        #[unsafe(method(canBecomeMainWindow))]
        fn can_main(&self) -> bool {
            false
        }
        #[unsafe(method(_hasActiveAppearance))]
        fn has_active_appearance(&self) -> bool {
            self.active()
        }
        #[unsafe(method(_hasActiveAppearanceIgnoringKeyFocus))]
        fn has_active_appearance_ignoring_key_focus(&self) -> bool {
            self.active()
        }
        #[unsafe(method(_hasMainAppearance))]
        fn has_main_appearance(&self) -> bool {
            self.active()
        }
        #[unsafe(method(hasMainAppearance))]
        fn main_appearance(&self) -> bool {
            self.active()
        }
        #[unsafe(method(_hasKeyAppearance))]
        fn has_key_appearance(&self) -> bool {
            self.active()
        }
        #[unsafe(method(hasKeyAppearance))]
        fn key_appearance(&self) -> bool {
            self.active()
        }
    }
);
impl Pane {
    fn active(&self) -> bool {
        self.parentWindow().is_none_or(|parent| {
            !parent.respondsToSelector(sel!(_hasActiveAppearance)) || unsafe { msg_send![&parent, _hasActiveAppearance] }
        })
    }
}

/// 0 up to `from`, 1 past `to`, and gently between.
pub(super) fn ease(at: f64, from: f64, to: f64) -> f64 {
    let x = ((at - from) / (to - from)).clamp(0., 1.);
    x * x * (3. - 2. * x)
}
/// What becomes something larger is lively, and goes a point or two too far;
/// what goes back just arrives.
pub(super) fn becomes(larger: bool) -> Spring {
    if larger { Spring::perceptual(0.42, 0.16) } else { Spring::perceptual(0.36, 0.) }
}
/// How far something is from one shape to another, as [`becomes`] has it go:
/// at rest within a tenth of a pixel, for nothing to jump there.
pub(super) fn way(at: f32) -> Animated {
    Animated::new([at], Spring::SNAP, 0.0003)
}
pub(super) fn between(from: f64, to: f64, way: f64) -> f64 {
    from + (to - from) * way
}
/// A panel that becomes taller or shorter while it is open.
pub(super) fn grows() -> Spring {
    Spring::perceptual(0.38, 0.1)
}
/// As quick as a menu, which is there almost at once and takes a little longer
/// to go.
fn appears(opens: bool) -> Spring {
    Spring::perceptual(if opens { 0.12 } else { 0.2 }, 0.)
}
/// Out from under words, and back: lively, for as small a thing.
fn pours(opens: bool) -> Spring {
    if opens { Spring::perceptual(0.36, 0.2) } else { Spring::perceptual(0.26, 0.) }
}
fn reviewing() -> bool {
    cfg!(debug_assertions) && std::env::var_os("PM_NATIVE_REVIEW_OPEN").is_some()
}

impl Morph {
    /// Out of `button`, a view in `parent`, which `home` says more of; into `body`, `to` large and never taller than `most`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        parent: &NSWindow,
        (button, home): (&NSView, Home),
        title: &str,
        body: &NSView,
        (to, most): (NSSize, f64),
        radius: f64,
        t: &Tokens,
        follows: impl Fn(f32) -> bool + 'static,
        closed: impl FnOnce() + 'static,
    ) -> Self {
        let mtm = parent.mtm();
        let stands = parent.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
        let from = stands.size;
        let room = NSSize::new(to.width.max(from.width) + 2. * ROOM, most + OVER + ROOM);
        let (left, top) = match home {
            Home::Glass => (stands.origin.x + stands.size.width + ROOM - room.width, stands.origin.y + stands.size.height),
            Home::Words { .. } => (stands.origin.x - ROOM, stands.origin.y - UNDER),
        };
        let top = top + OVER;
        let frame = NSRect::new(NSPoint::new(left, top - room.height), room);
        let window: Retained<Pane> = unsafe {
            msg_send![Pane::alloc(mtm),initWithContentRect:frame,styleMask:NSWindowStyleMask::Borderless,backing:NSBackingStoreType::Buffered,defer:false]
        };
        unsafe { window.setReleasedWhenClosed(false) };
        gpui_macos::child_window::apply(&window);
        window.setTitle(&NSString::from_str(title));
        window.setOpaque(false);
        window.setHasShadow(false);
        // The button is there as it goes: a fade would show both.
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        appearance(&window, t);
        let canvas: Retained<Canvas> = unsafe {
            msg_send![super(Canvas::alloc(mtm).set_ivars(RefCell::default())), initWithFrame: NSRect::new(NSPoint::ZERO, room)]
        };
        let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), NSRect::ZERO);
        // As large as the glass ever gets: AppKit draws no words where it takes
        // them to be cut off.
        let clip = Plain::new(at(ROOM, OVER, room.width - 2. * ROOM, room.height - OVER), mtm);
        clip.setWantsLayer(true);
        let cut = CALayer::new();
        cut.setBackgroundColor(Some(&NSColor::blackColor().CGColor()));
        cut.setCornerCurve(unsafe { kCACornerCurveContinuous });
        if let Some(layer) = clip.layer() {
            unsafe { layer.setMask(Some(&cut)) };
        }
        let words = Plain::new(NSRect::new(NSPoint::ZERO, from), mtm);
        let fill = filled_box(mtm, NSRect::ZERO, &native_color(t.colors.floating));
        // How much of it there is may be said once, before the window shows.
        fill.setWantsLayer(true);
        fill.setAlphaValue(0.);
        clip.addSubview(&fill);
        body.setWantsLayer(true);
        body.setAlphaValue(0.);
        clip.addSubview(body);
        clip.addSubview(&words);
        canvas.addSubview(&glass);
        // On the glass, not in it: controls in glass are drawn as part of it,
        // and these look as they do in every other panel.
        canvas.addSubview(&clip);
        let point = |value: f64| Animated::new([value as f32], Spring::SNAP, POINT_PRECISION);
        let grown = way(0.);
        let shape = Shape { grown, from: point(from.width), tall: point(to.height), there: Animated::unit(0.), opens: true, last: None, since: None };
        let morph = Self(Rc::new(Inner {
            window,
            parent: parent.retain(),
            home,
            button: button.retain(),
            canvas,
            glass,
            cut,
            fill,
            words,
            said: RefCell::default(),
            body: body.retain(),
            from: Cell::new(from),
            to: Cell::new(to),
            radius,
            shape: RefCell::new(shape),
            follows: Box::new(follows),
            link: RefCell::default(),
            still: t.accessibility.reduce_motion,
            watchers: RefCell::default(),
            monitor: RefCell::default(),
            closed: RefCell::new(Some(Box::new(closed))),
        }));
        *morph.0.canvas.ivars().borrow_mut() = Rc::downgrade(&morph.0);
        morph.watch();
        morph
    }
    /// Stands the button's words where the button itself has them: they are the
    /// same control without its ground, so nothing moves when one gives way to
    /// the other.
    pub(super) fn say(&self) {
        fn control(view: &NSView) -> Option<Retained<NSButton>> {
            view.subviews().iter().find_map(|view| view.clone().downcast::<NSButton>().ok().or_else(|| control(&view)))
        }
        if self.0.home.under() {
            return;
        }
        let words = &self.0.words;
        if let Some(pill) = crate::rolling::pill_in(&self.0.button) {
            let mut said = self.0.said.borrow_mut();
            let rolls = said.is_some() && !self.0.still;
            let copy = said.get_or_insert_with(|| {
                let copy = pill.words_alone();
                copy.setFrame(at(crate::rolling::Pill::PAD, 0., 400., words.bounds().size.height));
                words.addSubview(&copy);
                copy
            });
            pill.copy_to(copy, rolls);
            return;
        }
        let Some(real) = control(&self.0.button) else { return };
        let copy = NSButton::initWithFrame(NSButton::alloc(words.mtm()), words.bounds());
        copy.setBordered(false);
        copy.setControlSize(real.controlSize());
        copy.setFont(real.font().as_deref());
        copy.setTitle(&real.title());
        copy.setImage(real.image().as_deref());
        copy.setImagePosition(real.imagePosition());
        copy.setImageHugsTitle(true);
        copy.setImageScaling(real.imageScaling());
        copy.setSymbolConfiguration(real.symbolConfiguration().as_deref());
        copy.setContentTintColor(Some(&NSColor::textColor()));
        copy.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        copy.setAccessibilityElement(false);
        words.addSubview(&copy);
    }
    pub(super) fn show(&self) {
        let inner = &self.0;
        self.lay();
        inner.window.setContentView(Some(&inner.canvas));
        gpui_macos::child_window::attach(&inner.window, &inner.parent);
        gpui_macos::child_window::show(&inner.window, true);
        if reviewing() {
            inner.window.setHidesOnDeactivate(false);
        }
        inner.window.makeFirstResponder(Some(&inner.body));
        self.head(true);
    }
    /// Becomes `high`, which what stands in it follows on [`grows`].
    pub(super) fn fit(&self, high: f64) {
        let inner = &self.0;
        let to = NSSize::new(inner.to.get().width, high);
        if inner.to.replace(to) == to || !inner.shape.borrow().opens {
            return;
        }
        let spring = if inner.still { Spring::SNAP } else { grows() };
        inner.shape.borrow_mut().tall.to(high as f32, spring);
        self.run();
    }
    /// Is `high` at once: what stands in it moves, and says how high that is.
    pub(super) fn stretch(&self, high: f64) {
        let inner = &self.0;
        inner.to.set(NSSize::new(inner.to.get().width, high));
        inner.shape.borrow_mut().tall.snap([high as f32]);
    }
    /// Has what stands in it move.
    pub(super) fn run(&self) {
        let inner = &self.0;
        if inner.link.borrow().is_some() {
            return;
        }
        // SAFETY: the canvas takes `tick:` with the link.
        let link = unsafe { inner.canvas.displayLinkWithTarget_selector(&inner.canvas, sel!(tick:)) };
        unsafe { link.addToRunLoop_forMode(&objc2_foundation::NSRunLoop::mainRunLoop(), objc2_foundation::NSRunLoopCommonModes) };
        inner.shape.borrow_mut().last = None;
        *inner.link.borrow_mut() = Some(link);
    }
    fn head(&self, opens: bool) {
        let inner = &self.0;
        {
            let mut shape = inner.shape.borrow_mut();
            shape.opens = opens;
            let to = if opens { 1. } else { 0. };
            let under = inner.home.under();
            shape.there.to(to, if inner.still { Spring::SNAP } else { appears(opens) });
            shape.grown.to(to, match (inner.still, under) {
                (true, _) => Spring::SNAP,
                (_, true) => pours(opens),
                _ => becomes(opens),
            });
        }
        self.run();
    }
    fn tick(&self, now: f64) {
        let inner = &self.0;
        let dt = {
            let mut shape = inner.shape.borrow_mut();
            // The glass is on the screen in the button's place before that goes.
            if inner.home == Home::Glass && shape.opens && shape.grown.get() > 0. && !inner.button.isHidden() {
                inner.button.setHidden(true);
            }
            // The first frame is one frame on, not none.
            // What takes longer than a frame has it wait, not leap: the first
            // ones, while the glass is made, are the ones that show what
            // becomes what.
            let dt = shape.last.replace(now).map_or(1. / 120., |last| now - last).clamp(0., 1. / 58.) as f32;
            // It starts once it is seen: until the glass is on the screen the
            // button stands for it.
            let since = *shape.since.get_or_insert(now);
            let dt = if shape.opens && shape.grown.get() == 0. && now - since < SHOWN { 0. } else { dt };
            if inner.home == Home::Glass && !shape.opens {
                // What it says may have changed meanwhile, and its width.
                let size = inner.button.frame().size;
                if inner.from.replace(size) != size {
                    shape.from.to(size.width as f32, becomes(false));
                }
            }
            dt
        };
        // First what stands in it, which may say how high it is.
        let follows = (inner.follows)(dt);
        let (moving, opens) = {
            let mut shape = inner.shape.borrow_mut();
            let moves = [shape.grown.step(dt), shape.from.step(dt), shape.tall.step(dt), shape.there.step(dt)];
            (follows || moves.contains(&true), shape.opens)
        };
        self.lay();
        if !moving {
            if let Some(link) = inner.link.borrow_mut().take() {
                link.invalidate();
            }
            if !opens {
                self.gone();
            }
        }
    }
    fn lay(&self) {
        let inner = &self.0;
        let (from, to) = (inner.from.get(), inner.to.get());
        let (grown, w, h) = {
            let shape = inner.shape.borrow();
            let (grown, tall) = (f64::from(shape.grown.get()), f64::from(shape.tall.get()));
            if inner.home.under() {
                let [w, h] = SPOUT;
                (grown, to.width * between(w, 1., grown), tall * between(h, 1., grown))
            } else {
                (grown, between(shape.from.get().into(), to.width, grown), between(from.height, tall, grown))
            }
        };
        // It may go too far, but nothing is more than there.
        let way = grown.clamp(0., 1.);
        let all = inner.canvas.frame().size;
        let start = from.height / 2.;
        let under = inner.home.under();
        let radius = if under { inner.radius * between(0.6, 1., way) } else { start + (inner.radius - start) * way }.min(w.min(h) / 2.);
        // From the middle of the words, or their corner.
        let stands = at(if under { ROOM + from.width / 2. * (1. - w / to.width) } else { all.width - ROOM - w }, OVER, w, h);
        inner.glass.setFrame(stands);
        if under {
            inner.window.setAlphaValue(f64::from(inner.shape.borrow().there.get()).clamp(0., 1.));
        }
        if inner.home == (Home::Words { turns: true }) {
            turn_branch(&inner.parent, way);
        }
        inner.glass.setCornerRadius(radius);
        // The same in there.
        let left = stands.origin.x - ROOM;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        inner.cut.setFrame(at(left, 0., w, h));
        inner.cut.setCornerRadius(radius);
        CATransaction::commit();
        inner.fill.setFrame(at(left, 0., w, h));
        inner.fill.setAlphaValue(if under { BODY } else { BODY * way });
        // The panel's content is as wide as the glass at any moment, so none of
        // it is ever cut; the button's words stay where they are.
        inner.body.setFrameOrigin(NSPoint::new(left, 0.));
        if let Some(layer) = inner.body.layer() {
            let scale = w / to.width;
            layer.setTransform(CATransform3D::new_scale(scale, scale, 1.));
        }
        // They begin where the pill does, while it gets longer or shorter.
        let long = f64::from(inner.shape.borrow().from.get());
        inner.words.setFrame(at(left + w - long, 0., long, from.height));
        if let Some(said) = &*inner.said.borrow() {
            said.end_in(long);
        }
        inner.body.setAlphaValue(if under { ease(way, 0., 0.5) } else { ease(way, 0.12, 0.6) });
        let said = 1. - ease(way, 0., 0.3);
        inner.words.setAlphaValue(said);
        inner.words.setHidden(said == 0.);
    }
    fn watch(&self) {
        let inner = &self.0;
        let number = inner.window.windowNumber();
        let app = NSApplication::sharedApplication(inner.parent.mtm());
        let center = NSNotificationCenter::defaultCenter();
        let watched: [(&NSString, &AnyObject); 3] = unsafe {
            [
                (NSApplicationDidResignActiveNotification, &app),
                (NSWindowDidMoveNotification, &inner.parent),
                (NSWindowDidResizeNotification, &inner.parent),
            ]
        };
        // A review launch is looked at from behind other apps' windows.
        for (name, object) in watched.into_iter().skip(usize::from(reviewing())) {
            let weak = Rc::downgrade(inner);
            let close = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
                if let Some(inner) = weak.upgrade() {
                    Self(inner).close();
                }
            });
            let watcher = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), Some(object), None, &close) };
            inner.watchers.borrow_mut().push(watcher);
        }
        let weak = Rc::downgrade(inner);
        let pressed = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            let Some(inner) = weak.upgrade() else { return event.as_ptr() };
            let sent = unsafe { event.as_ref() };
            let own = sent.windowNumber() == number;
            if own {
                let on = inner.canvas.convertPoint_fromView(sent.locationInWindow(), None);
                if inner.canvas.mouse_inRect(on, inner.glass.frame()) {
                    return event.as_ptr();
                }
            }
            // A second press on the words puts it away, and doesn't open it again.
            let again = inner.home == (Home::Words { turns: true })
                && sent.windowNumber() == inner.parent.windowNumber()
                && inner.button.window().is_some()
                && inner.button.mouse_inRect(inner.button.convertPoint_fromView(sent.locationInWindow(), None), inner.button.bounds());
            Self(inner).close();
            if own || again { std::ptr::null_mut() } else { event.as_ptr() }
        });
        let presses = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        *inner.monitor.borrow_mut() = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(presses, &pressed) };
    }
    pub(super) fn within(&self) -> Within {
        Within(Rc::downgrade(&self.0))
    }
    pub(super) fn is_open(&self) -> bool {
        self.0.closed.borrow().is_some()
    }
    /// Whether `event` was sent to it.
    pub(super) fn owns(&self, event: &NSEvent) -> bool {
        self.is_open() && self.0.window.windowNumber() == event.windowNumber()
    }
    /// Goes back into the button, from wherever it is.
    pub(super) fn close(&self) {
        let inner = &self.0;
        let Some(closed) = inner.closed.borrow_mut().take() else { return };
        let center = NSNotificationCenter::defaultCenter();
        for watcher in inner.watchers.take() {
            unsafe { center.removeObserver(watcher.as_ref()) };
        }
        if let Some(monitor) = inner.monitor.take() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        gpui_macos::child_window::leave(&inner.window);
        inner.window.setIgnoresMouseEvents(true);
        closed();
        // Behind another app nobody sees it go, and no frame comes.
        let active = NSApplication::sharedApplication(inner.window.mtm()).isActive() || reviewing();
        let seen = inner.window.occlusionState().contains(NSWindowOcclusionState::Visible);
        if active && seen { self.head(false) } else { self.gone() }
    }
    /// The button is itself again.
    pub(super) fn gone(&self) {
        let inner = &self.0;
        if let Some(link) = inner.link.borrow_mut().take() {
            link.invalidate();
        }
        inner.button.setHidden(false);
        if inner.home == (Home::Words { turns: true }) {
            turn_branch(&inner.parent, 0.);
        }
        inner.parent.removeChildWindow(&inner.window);
        inner.window.orderOut(None);
        inner.window.close();
    }
}
