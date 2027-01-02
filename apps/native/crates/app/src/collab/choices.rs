//! Pictures to choose one of, in rows: a ring stands round the chosen one, a
//! press or the arrow keys choose another.
use super::arrows::step;
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityRadioButtonRole, NSAccessibilityRadioGroupRole, NSAnimatablePropertyContainer as _,
    NSAnimationContext, NSButton, NSColor, NSEvent, NSImage, NSUserInterfaceItemIdentification as _, NSView,
};
use objc2_foundation::{NSNumber, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::cell::{Cell, OnceCell};

/// The ring, and the room between it and what it stands round.
const RING: f64 = 2.;
const ROOM: f64 = 2.;

pub struct State {
    side: f64,
    gap: f64,
    across: usize,
    still: bool,
    at: Cell<Option<usize>>,
    /// The keys chose last: their ring is there at once.
    keyed: Cell<bool>,
    ring: OnceCell<Retained<NSView>>,
    buttons: OnceCell<Vec<Retained<NSButton>>>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMChoices"]
    #[ivars = State]
    pub struct Choices;
    unsafe impl NSObjectProtocol for Choices {}
    impl Choices {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let state = self.ivars();
            let to = event.charactersIgnoringModifiers().and_then(|key| {
                let key = key.to_string().chars().next()?;
                step(state.at.get(), key, state.across, state.buttons.get()?.len())
            });
            let Some(button) = to.and_then(|to| state.buttons.get()?.get(to)) else {
                return unsafe { msg_send![super(self), keyDown: event] };
            };
            state.keyed.set(true);
            unsafe { button.sendAction_to(button.action(), button.target().as_deref()) };
        }
        #[unsafe(method(updateLayer))]
        fn update_layer(&self) {
            if let Some(layer) = self.ivars().ring.get().and_then(|ring| ring.layer()) {
                layer.setBorderColor(Some(&NSColor::labelColor().CGColor()));
            }
        }
        #[unsafe(method(wantsUpdateLayer))]
        fn wants_update_layer(&self) -> bool {
            true
        }
    }
);

impl Choices {
    /// `all` by their names, `side` points each; pressed, one says `kind:name`.
    pub fn new(
        (kind, label): (&str, &str),
        all: &[&'static str],
        (side, gap): (f64, f64),
        across: usize,
        corner: f64,
        still: bool,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let place = |n: usize| n as f64 * (side + gap);
        let size = NSSize::new(place(across) - gap, place(all.len().div_ceil(across)) - gap);
        let this = Self::alloc(mtm).set_ivars(State {
            side,
            gap,
            across,
            still,
            at: Cell::new(None),
            keyed: Cell::new(false),
            ring: OnceCell::new(),
            buttons: OnceCell::new(),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::new(NSPoint::ZERO, size)] };
        this.setWantsLayer(true);
        this.setAccessibilityElement(true);
        this.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        this.setAccessibilityLabel(Some(&NSString::from_str(label)));
        let round = side + 2. * (RING + ROOM);
        let ring = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, NSSize::new(round, round)));
        ring.setWantsLayer(true);
        if let Some(layer) = ring.layer() {
            layer.setBorderWidth(RING);
            layer.setCornerRadius(corner + RING + ROOM);
        }
        ring.setHidden(true);
        this.addSubview(&ring);
        let _ = this.ivars().ring.set(ring);
        let buttons = all.iter().enumerate().map(|(n, name)| {
            let button = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(""), None, None, mtm) };
            button.setBordered(false);
            button.setFrame(NSRect::new(this.at(n), NSSize::new(side, side)));
            button.setIdentifier(Some(&NSString::from_str(&format!("{kind}:{name}"))));
            button.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
            button.setAccessibilityLabel(Some(&NSString::from_str(name)));
            this.addSubview(&button);
            button
        });
        let buttons = buttons.collect();
        let _ = this.ivars().buttons.set(buttons);
        this
    }
    fn at(&self, n: usize) -> NSPoint {
        let state = self.ivars();
        let step = state.side + state.gap;
        let up = self.frame().size.height - state.side - (n / state.across) as f64 * step;
        NSPoint::new((n % state.across) as f64 * step, up)
    }
    pub fn buttons(&self) -> &[Retained<NSButton>] {
        self.ivars().buttons.get().map_or(&[], Vec::as_slice)
    }
    /// Shows `images`, each as its button would have it, and the ring round
    /// the one at `at`.
    pub fn show(&self, images: impl Iterator<Item = Retained<NSImage>>, at: Option<usize>) {
        let state = self.ivars();
        for (n, (button, image)) in self.buttons().iter().zip(images).enumerate() {
            button.setImage(Some(&image));
            let value = NSNumber::new_bool(at == Some(n));
            unsafe { button.setAccessibilityValue(Some(&value)) };
        }
        let (before, keyed) = (state.at.replace(at), state.keyed.replace(false));
        let Some(ring) = state.ring.get() else { return };
        ring.setHidden(at.is_none());
        let Some(at) = at else { return };
        let to = self.at(at);
        let to = NSPoint::new(to.x - RING - ROOM, to.y - RING - ROOM);
        // It goes over to what was pressed.
        if before.is_none() || keyed || state.still {
            return ring.setFrameOrigin(to);
        }
        NSAnimationContext::beginGrouping();
        NSAnimationContext::currentContext().setDuration(0.18);
        ring.animator().setFrameOrigin(to);
        NSAnimationContext::endGrouping();
    }
}
