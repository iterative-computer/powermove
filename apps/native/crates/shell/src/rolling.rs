//! Words that become others letter by letter, and the toolbar's pill that
//! says them: the system draws both (`rolling.swift`, and the toolbar's own
//! glass), and here the pill's width follows its words.
use objc2::{
    DefinedClass, Message, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::AnyObject,
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CADisplayLink, CAGradientLayer, CATransaction};
use pm_design::motion::{Animated, POINT_PRECISION, Spring};
use std::{
    cell::{Cell, RefCell},
    ffi::{CString, c_char, c_void},
};

unsafe extern "C" {
    fn pm_rolling_new() -> *mut NSView;
    fn pm_rolling_look(view: *const NSView, size: f64, weight: f64, ink: *const NSColor, dims: bool, even: bool);
    fn pm_rolling_say(view: *const NSView, text: *const c_char, picture: *const NSImage, which: *const c_char, share: f64, seconds: f64) -> f64;
}
const _: () = assert!(size_of::<*const c_void>() == size_of::<*const NSView>());

/// How long the letters take.
pub(crate) const TAKES: f64 = 0.4;
/// What an AppKit label keeps clear before its first letter.
const EDGE: f64 = 2.;
/// What leads the words.
#[derive(Clone, Debug, Default)]
pub(crate) enum Lead {
    #[default]
    None,
    /// A picture and its name: another name takes its place.
    Picture(Retained<NSImage>, String),
    /// A ring with this share done, 0 to 1.
    Ring(f64),
}
impl PartialEq for Lead {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::Picture(_, one), Self::Picture(_, other)) => one == other,
            (Self::Ring(one), Self::Ring(other)) => one == other,
            _ => false,
        }
    }
}
/// One line of words that rolls over into the next one.
#[derive(Clone)]
pub(crate) struct Rolling(Retained<NSView>);
impl std::ops::Deref for Rolling {
    type Target = NSView;
    fn deref(&self) -> &NSView {
        &self.0
    }
}
impl Rolling {
    pub(crate) fn new(size: f64, weight: NSFontWeight, ink: &NSColor, _: MainThreadMarker) -> Self {
        // SAFETY: on the main thread; it comes owned.
        let words = Self(unsafe { Retained::from_raw(pm_rolling_new()) }.expect("a view"));
        words.look(size, weight, ink);
        words
    }
    pub(crate) fn look(&self, size: f64, weight: NSFontWeight, ink: &NSColor) {
        unsafe { pm_rolling_look(&*self.0, size, weight as f64, ink, false, false) }
    }
    /// For a count that goes on: every digit is as wide as the others. On the
    /// bar (`dims`) it is quieter in a window that isn't in front.
    pub(crate) fn count(&self, size: f64, ink: &NSColor, dims: bool) {
        unsafe { pm_rolling_look(&*self.0, size, NSFontWeightRegular as f64, ink, dims, true) }
    }
    /// Stands where `label` stands: its letters begin [`EDGE`] in.
    pub(crate) fn stand_for(&self, label: &NSTextField) {
        let on = label.frame();
        self.0.setFrame(NSRect::new(NSPoint::new(on.origin.x + EDGE, on.origin.y), NSSize::new((on.size.width - EDGE).max(0.), on.size.height)));
    }
    /// Lets the words run out where a glass `wide` wide ends: a pill grows
    /// narrow before the longer words in it are gone.
    pub(crate) fn end_in(&self, wide: f64) {
        /// As long as any glass gets, and how much of its end the words fade over.
        const LONG: f64 = 2000.;
        const OVER: f64 = 9.;
        self.0.setWantsLayer(true);
        let Some(layer) = self.0.layer() else { return };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // SAFETY: a mask of this view's own; its colours are what it wants.
        let mask = unsafe { layer.mask() }.unwrap_or_else(|| {
            let mask = CAGradientLayer::new();
            let ink = crate::native::mask_stop(&NSColor::blackColor());
            unsafe { mask.setColors(Some(&NSArray::from_retained_slice(&[ink.clone(), ink, crate::native::mask_stop(&NSColor::clearColor())]))) };
            mask.setLocations(Some(&NSArray::from_retained_slice(&[0., 1. - OVER / LONG, 1.].map(NSNumber::new_f64))));
            mask.setStartPoint(NSPoint::new(0., 0.5));
            mask.setEndPoint(NSPoint::new(1., 0.5));
            let mask = mask.into_super();
            unsafe { layer.setMask(Some(&mask)) };
            mask
        });
        mask.setFrame(NSRect::new(NSPoint::new(wide - PAD - 1. - LONG, -100.), NSSize::new(LONG, 300.)));
        CATransaction::commit();
    }
    /// Says `text` from now on, and how wide that is.
    pub(crate) fn say(&self, text: &str, lead: &Lead, rolls: bool) -> f64 {
        let c = |text: &str| CString::new(text.replace('\0', "")).unwrap_or_default();
        let (picture, which, share) = match lead {
            Lead::None => (std::ptr::null(), "", -1.),
            Lead::Picture(image, name) => (Retained::as_ptr(image), name.as_str(), -1.),
            Lead::Ring(share) => (std::ptr::null(), "", share.clamp(0., 1.)),
        };
        let (text, which) = (c(text), c(which));
        unsafe { pm_rolling_say(&*self.0, text.as_ptr(), picture, which.as_ptr(), share, if rolls { TAKES } else { 0. }) }
    }
}

/// Has `view` come to its place from `by` beside it, as long as words take to
/// become others.
pub(crate) fn glide(view: &NSView, by: f64) {
    if by.abs() < 0.5 {
        return;
    }
    let to = view.frame().origin;
    view.setFrameOrigin(NSPoint::new(to.x + by, to.y));
    NSAnimationContext::beginGrouping();
    let now = NSAnimationContext::currentContext();
    now.setDuration(TAKES);
    now.setTimingFunction(Some(&objc2_quartz_core::CAMediaTimingFunction::functionWithControlPoints(0.2, 0.9, 0.3, 1.)));
    let glides: Retained<NSView> = unsafe { msg_send![view, animator] };
    glides.setFrameOrigin(to);
    NSAnimationContext::endGrouping();
}

/// Has `view` come up where it is, or go.
pub(crate) fn fade(view: &NSView, comes: bool) {
    let (from, to) = if comes { (0., 1.) } else { (1., 0.) };
    view.setAlphaValue(from);
    NSAnimationContext::beginGrouping();
    NSAnimationContext::currentContext().setDuration(TAKES);
    let fades: Retained<NSView> = unsafe { msg_send![view, animator] };
    fades.setAlphaValue(to);
    NSAnimationContext::endGrouping();
}

/// The room before the words and after them, as in the system's own.
const PAD: f64 = 13.;
const PAD_END: f64 = 11.;
/// What a pill says.
#[derive(Clone, Debug, Default, PartialEq)]
struct Says {
    title: String,
    lead: Lead,
}
#[derive(Default)]
pub(crate) struct Kept {
    pill: std::cell::OnceCell<PillState>,
    /// The toolbar item's title and image.
    item: RefCell<(String, Option<Retained<NSImage>>)>,
}
pub(crate) struct PillState {
    words: Rolling,
    size: Cell<f64>,
    width: Retained<NSLayoutConstraint>,
    wide: RefCell<Animated>,
    says: RefCell<Says>,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    last: Cell<Option<f64>>,
    menu: RefCell<Option<Retained<NSMenu>>>,
}
define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMToolbarPill"]
    #[ivars = Kept]
    pub(crate) struct Pill;
    impl Pill {
        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let state = self.state();
            let now = link.targetTimestamp();
            let dt = state.last.replace(Some(now)).map_or(1. / 120., |last| now - last).clamp(0., 1. / 30.);
            let (moves, wide) = {
                let mut wide = state.wide.borrow_mut();
                (wide.step(dt as f32), f64::from(wide.get()))
            };
            self.widen(wide);
            if !moves {
                self.rest();
            }
        }
        // A toolbar item keeps its title and image in its view, which would
        // draw them under its own words.
        #[unsafe(method(setTitle:))]
        fn set_title(&self, title: &NSString) {
            self.ivars().item.borrow_mut().0 = title.to_string();
        }
        #[unsafe(method_id(title))]
        fn title(&self) -> Retained<NSString> {
            NSString::from_str(&self.ivars().item.borrow().0)
        }
        #[unsafe(method(setImage:))]
        fn set_image(&self, image: Option<&NSImage>) {
            self.ivars().item.borrow_mut().1 = image.map(Message::retain);
        }
        #[unsafe(method_id(image))]
        fn image(&self) -> Option<Retained<NSImage>> {
            self.ivars().item.borrow().1.clone()
        }
        /// A pill with a menu has it drop from its foot.
        #[unsafe(method(drops:))]
        fn drops(&self, _: Option<&AnyObject>) {
            if let Some(menu) = &*self.state().menu.borrow() {
                let foot = if self.isFlipped() { self.bounds().size.height + 6. } else { -6. };
                menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0., foot), Some(self));
            }
        }
        #[unsafe(method(viewDidMoveToWindow))]
        fn moved(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            if self.window().is_none() && let Some(state) = self.ivars().pill.get() {
                let to = state.wide.borrow().target;
                state.wide.borrow_mut().snap(to);
                self.widen(to[0].into());
                self.rest();
            }
        }
    }
);
impl Pill {
    /// A toolbar item's view: the bar puts its own glass under it.
    pub(crate) fn new(ink: &NSColor, size: f64, mtm: MainThreadMarker) -> Retained<Self> {
        let pill: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(Default::default())), initWithFrame: NSRect::ZERO] };
        let _: () = unsafe { msg_send![super(&*pill), setTitle: &*NSString::from_str("")] };
        pill.setBezelStyle(NSBezelStyle::Toolbar);
        pill.setControlSize(NSControlSize::Large);
        pill.setTranslatesAutoresizingMaskIntoConstraints(false);
        let words = Rolling::new(size, unsafe { NSFontWeightRegular }, ink, mtm);
        words.count(size, ink, true);
        words.setTranslatesAutoresizingMaskIntoConstraints(false);
        pill.addSubview(&words);
        let width = pill.widthAnchor().constraintEqualToConstant(2. * PAD);
        // What rolls out may be longer than the pill by then, and is cut by its glass.
        let all = [
            width.clone(),
            words.leadingAnchor().constraintEqualToAnchor_constant(&pill.leadingAnchor(), PAD),
            words.widthAnchor().constraintEqualToConstant(400.),
            words.topAnchor().constraintEqualToAnchor(&pill.topAnchor()),
            words.bottomAnchor().constraintEqualToAnchor(&pill.bottomAnchor()),
        ];
        all.iter().for_each(|one| one.setActive(true));
        let wide = Animated::new([(2. * PAD) as f32], Spring::SNAP, POINT_PRECISION);
        let _ = pill.ivars().pill.set(PillState { words, size: Cell::new(size), width, wide: RefCell::new(wide), says: RefCell::default(), link: RefCell::default(), last: Cell::default(), menu: RefCell::default() });
        pill
    }
    fn widen(&self, wide: f64) {
        self.state().width.setConstant(wide);
        self.state().words.end_in(wide);
    }
    fn state(&self) -> &PillState {
        self.ivars().pill.get().expect("made whole")
    }
    /// Has a press drop `menu`.
    pub(crate) fn drop_menu(&self, menu: &NSMenu) {
        self.state().menu.replace(Some(menu.retain()));
        unsafe {
            self.setTarget(Some(self));
            self.setAction(Some(sel!(drops:)));
        }
    }
    pub(crate) fn ink(&self, ink: &NSColor, size: f64) {
        self.state().size.set(size);
        self.state().words.count(size, ink, true);
    }
    /// Says `title` after `lead`, rolling over to it and as wide as it needs;
    /// at once where nobody sees it change, or nothing is to move.
    pub(crate) fn say(&self, title: &str, lead: Lead, still: bool) {
        let state = self.state();
        let says = Says { title: title.into(), lead };
        if *state.says.borrow() == says {
            return;
        }
        let first = state.says.replace(says) == Says::default();
        let says = state.says.borrow();
        let rolls = !still && !first && !self.isHiddenOrHasHiddenAncestor() && self.window().is_some_and(|window| window.isVisible());
        let wide = (PAD + PAD_END + state.words.say(&says.title, &says.lead, rolls)) as f32;
        if rolls {
            state.wide.borrow_mut().to(wide, Spring::perceptual(TAKES, 0.12));
            self.run();
        } else {
            state.wide.borrow_mut().snap([wide]);
            self.widen(wide.into());
        }
    }
    /// Its picture as it is now, while the pill says the same.
    pub(crate) fn redraw(&self, image: &NSImage) {
        let state = self.state();
        let mut says = state.says.borrow_mut();
        if let Lead::Picture(shown, _) = &mut says.lead {
            *shown = image.retain();
            state.words.say(&says.title, &says.lead, false);
        }
    }
    /// The same words without the glass, `rolls` if they stood there saying
    /// something else.
    pub(crate) fn copy_to(&self, words: &Rolling, rolls: bool) {
        let says = self.state().says.borrow();
        words.say(&says.title, &says.lead, rolls);
    }
    pub(crate) fn words_alone(&self) -> Rolling {
        let size = self.state().size.get();
        let copy = Rolling::new(size, unsafe { NSFontWeightRegular }, &NSColor::labelColor(), self.mtm());
        copy.count(size, &NSColor::labelColor(), false);
        copy.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        copy
    }
    /// Can it be pressed: its words are as quiet as the system's own if not.
    pub(crate) fn enable(&self, enabled: bool) {
        self.setEnabled(enabled);
        self.state().words.setAlphaValue(if enabled { 1. } else { 0.4 });
    }
    pub(crate) const PAD: f64 = PAD;
    fn run(&self) {
        let state = self.state();
        if state.link.borrow().is_some() {
            return;
        }
        // The window's: the pill itself may be hidden for its panel.
        let Some(window) = self.window() else { return };
        // SAFETY: the pill takes `tick:` with the link.
        let link = unsafe { window.displayLinkWithTarget_selector(self, sel!(tick:)) };
        unsafe { link.addToRunLoop_forMode(&objc2_foundation::NSRunLoop::mainRunLoop(), objc2_foundation::NSRunLoopCommonModes) };
        state.last.set(None);
        state.link.replace(Some(link));
    }
    fn rest(&self) {
        if let Some(link) = self.state().link.take() {
            link.invalidate();
        }
    }
}
/// The pill in a toolbar item, or in the view of one.
pub(crate) fn pill_in(view: &NSView) -> Option<Retained<Pill>> {
    view.downcast_ref::<Pill>().map(|pill| pill.retain()).or_else(|| view.subviews().iter().find_map(|view| pill_in(&view)))
}