//! A button that is held down: it fills from left to right and does what it
//! says once it is full; let go before that, it empties again. What presses it
//! without holding it (Return, VoiceOver) is asked first.
use super::{*, versions::{Plain, at}};
use objc2::{Message, runtime::Sel};
use objc2_quartz_core::{CADisplayLink, kCACornerCurveContinuous};

/// How long it takes to fill, and to empty.
const FILLS: f64 = 0.9;
const EMPTIES: f64 = 0.2;

pub(super) struct Holding {
    /// What it is filled with, over it, and its words again on that.
    over: Retained<Plain>,
    fill: Retained<Plain>,
    says: Retained<NSTextField>,
    share: Cell<f64>,
    /// It is pressed, and the pointer is on it.
    down: Cell<bool>,
    /// It was full, and did it.
    done: Cell<bool>,
    /// It isn't to be held yet: a press says what it waits for.
    at_once: Cell<bool>,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    last: Cell<Option<f64>>,
}
define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMHoldButton"]
    #[ivars = std::cell::OnceCell<Holding>]
    pub(super) struct Hold;
    impl Hold {
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &NSEvent) {
            if self.holding().at_once.get() {
                unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
            } else if self.isEnabled() {
                self.press();
            }
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let on = self.mouse_inRect(self.convertPoint_fromView(event.locationInWindow(), None), self.bounds());
            if self.holding().done.get() || self.holding().at_once.get() || !self.isEnabled() || on == self.holding().down.get() {
                return;
            }
            if on { self.press() } else { self.let_go() }
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            self.let_go();
        }
        #[unsafe(method(viewDidMoveToWindow))]
        fn moved_to_window(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidMoveToWindow]; }
            if self.window().is_none() && self.ivars().get().is_some() {
                self.rest();
            }
        }
        #[unsafe(method(layout))]
        fn laid_out(&self) {
            unsafe { let _: () = msg_send![super(self), layout]; }
            self.show();
        }
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let now = link.targetTimestamp();
            let dt: f64 = self.holding().last.replace(Some(now)).map_or(1. / 120., |last| now - last);
            if self.go_on(dt.clamp(0., 1. / 30.)) {
                self.rest();
            }
        }
    }
    unsafe impl NSObjectProtocol for Hold {}
);
impl Hold {
    /// `does` is what it is called by who hears it.
    pub(super) fn new(does: &str, target: &AnyObject, action: Sel, mtm: MainThreadMarker) -> Retained<Self> {
        let title = NSString::from_str(&format!("Hold to {does}"));
        let button: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(Default::default())), initWithFrame: NSRect::ZERO] };
        button.setTitle(&title);
        button.setBezelStyle(NSBezelStyle::Push);
        button.setAccessibilityLabel(Some(&NSString::from_str(does)));
        unsafe {
            button.setTarget(Some(target));
            button.setAction(Some(action));
        }
        let (over, fill) = (Plain::new(NSRect::ZERO, mtm), Plain::new(NSRect::ZERO, mtm));
        for view in [&over, &fill] {
            view.setWantsLayer(true);
            view.setClipsToBounds(true);
        }
        over.setHidden(true);
        let says = NSTextField::labelWithString(&title, mtm);
        says.setAlignment(NSTextAlignment::Center);
        says.setTextColor(Some(&NSColor::whiteColor()));
        says.setAccessibilityElement(false);
        fill.addSubview(&says);
        over.addSubview(&fill);
        button.addSubview(&over);
        let holding = Holding { over, fill, says, share: Cell::default(), down: Cell::default(), done: Cell::default(), at_once: Cell::default(), link: RefCell::default(), last: Cell::default() };
        let _ = button.ivars().set(holding);
        button
    }
    /// What it is filled with.
    pub(super) fn fills(&self, with: &NSColor) {
        if let Some(layer) = self.holding().fill.layer() {
            layer.setBackgroundColor(Some(&with.CGColor()));
        }
    }
    pub(super) fn at_once(&self) {
        self.holding().at_once.set(true);
    }
    /// It was held until it was full, not only pressed.
    pub(super) fn full(&self) -> bool {
        self.holding().done.get()
    }
    fn holding(&self) -> &Holding {
        self.ivars().get().expect("made whole")
    }
    pub(super) fn press(&self) {
        self.holding().down.set(true);
        self.highlight(true);
        self.run();
    }
    pub(super) fn let_go(&self) {
        self.holding().down.set(false);
        self.holding().done.set(false);
        self.highlight(false);
        self.run();
    }
    /// `dt` later; whether nothing moves any more.
    pub(super) fn go_on(&self, dt: f64) -> bool {
        let Holding { share, down, done, .. } = self.holding();
        let held = down.get();
        share.set((share.get() + if held { dt / FILLS } else { -dt / EMPTIES }).clamp(0., 1.));
        self.show();
        if held && share.get() == 1. && !done.replace(true) {
            NSHapticFeedbackManager::defaultPerformer()
                .performFeedbackPattern_performanceTime(NSHapticFeedbackPattern::LevelChange, NSHapticFeedbackPerformanceTime::Now);
            unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
        }
        share.get() == if held { 1. } else { 0. }
    }
    fn show(&self) {
        let Some(Holding { over, fill, says, share, .. }) = self.ivars().get() else { return };
        let (size, share) = (self.bounds().size, share.get());
        over.setHidden(share == 0.);
        over.setFrame(self.bounds());
        if let Some(layer) = over.layer() {
            layer.setCornerRadius(size.height / 2.);
            layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        }
        fill.setFrame(at(0., 0., size.width * share, size.height));
        // On the very words of the button.
        says.setFont(self.font().as_deref());
        let high = says.fittingSize().height;
        says.setFrame(at(0., (size.height - high) / 2., size.width, high));
    }
    fn run(&self) {
        let Holding { link, last, .. } = self.holding();
        if link.borrow().is_some() || self.window().is_none() {
            return;
        }
        // SAFETY: the button takes `tick:` with the link.
        let made = unsafe { self.displayLinkWithTarget_selector(self, sel!(tick:)) };
        unsafe { made.addToRunLoop_forMode(&objc2_foundation::NSRunLoop::mainRunLoop(), objc2_foundation::NSRunLoopCommonModes) };
        last.set(None);
        link.replace(Some(made));
    }
    fn rest(&self) {
        if let Some(link) = self.holding().link.take() {
            link.invalidate();
        }
    }
}
/// The one in `view`.
pub(super) fn in_view(view: &NSView) -> Option<Retained<Hold>> {
    view.retain().downcast::<Hold>().ok().or_else(|| view.subviews().iter().find_map(|view| in_view(&view)))
}
