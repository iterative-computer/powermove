//! What a push sends or a pull brings, as the titlebar's button becomes it
//! ([`Morph`]): how the project will look, who did what, and the button that
//! does it. One person's changes are a line that opens; pressing one of them
//! shows it in the picture.
//!
//! The branch's name in the bar opens the same panel, and the project's its
//! history: first the list of them ([`branch_list`]), and one of them once it
//! is pressed.
use super::{
    agent_chooser::{mark, soft_ends},
    morph::{Home, Morph, Within, ease, grows, way},
    versions::{Group, Kind, Picture, Plain, Row, Shown, Side, Spec, Waits, at, come_up, go_out, image, lane, line_of, long, place},
    *,
};
#[path = "branch_list.rs"]
mod branch_list;
#[path = "film_bar.rs"]
mod film_bar;
#[path = "hold.rs"]
mod hold;
#[path = "note_card.rs"]
pub mod note_card;
#[path = "note_switch.rs"]
pub mod note_switch;
use branch_list::{Flight, List};
use film_bar::{Bar, Screen};
use hold::Hold;
pub use film_bar::play_changes;
use crate::{avatar::Person, native_control::SegmentedControl};
use objc2::Message;
use objc2::runtime::Bool;
use objc2_foundation::{NSNotification, NSNotificationCenter, ns_string};
use objc2_quartz_core::kCACornerCurveContinuous;
use pm_design::motion::Animated;

/// The panel's width. Everything else follows from the button it comes from:
/// what stands `INSET` in is as round as that is.
const WIDE: f64 = 360.;
const INSET: f64 = 10.;
const ROUND: f64 = 18.;
/// From a row's edge to what is on it.
const PAD: f64 = 8.;
const FACE: f64 = 32.;
const PERSON: f64 = 48.;
const CHANGE: f64 = 28.;
const MARK: f64 = 14.;
/// Under a picture that turns, for the control that turns it.
const TURN: f64 = 38.;
/// A clip as it was and as it is, where that is what changed.
const LANE: f64 = 52.;
/// Over one branch: which it is, the way back, and what else can be done.
const BAR: f64 = 44.;
const ROUND_BUTTON: f64 = 30.;
/// Over the changes that are of one kind.
const HEADING: f64 = 26.;

#[derive(Default)]
struct Pressed {
    under: RefCell<Option<(Retained<NSBox>, Retained<NSColor>)>>,
    lit: Cell<bool>,
    over: Cell<bool>,
    held: Cell<bool>,
    /// What moves under the pointer isn't pointed at.
    blind: Cell<bool>,
}
define_class!(
    /// A row that answers the pointer: its ground comes up under it.
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSyncPanelRow"]
    #[ivars = Pressed]
    struct Press;
    impl Press {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            retrack_pointer(self, NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways);
            unsafe { let _: () = msg_send![super(self), updateTrackingAreas]; }
            self.ivars().over.set(self.pointed_at());
            self.show();
        }
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.ivars().over.set(!self.ivars().blind.get());
            self.show();
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.ivars().over.set(false);
            self.show();
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _: &NSEvent) {
            // It answers as it is pressed.
            self.ivars().held.set(true);
            self.show();
            self.until_let_go();
            unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            self.ivars().held.set(false);
            self.show();
        }
    }
    unsafe impl NSObjectProtocol for Press {}
);
impl Press {
    fn new(target: &NSView, frame: NSRect, tag: usize, action: objc2::runtime::Sel, says: &str) -> Retained<Self> {
        let mtm = target.mtm();
        let press: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(Pressed::default())), initWithFrame: frame] };
        press.setClipsToBounds(true);
        press.setTitle(ns_string!(""));
        press.setBordered(false);
        press.setTransparent(true);
        press.setTag(tag as isize);
        press.setAccessibilityLabel(Some(&NSString::from_str(says)));
        unsafe {
            press.setTarget(Some(target));
            press.setAction(Some(action));
        }
        press
    }
    fn show(&self) {
        let Pressed { under, lit, over, held, .. } = self.ivars();
        let share = if held.get() { 0.12 } else if lit.get() { 0.09 } else if over.get() { 0.05 } else { 0. };
        if let Some((under, ink)) = &*under.borrow() {
            under.setHidden(share == 0.);
            under.setFillColor(&ink.colorWithAlphaComponent(share));
        }
    }
    /// Its release may be told to nobody, where what it did hides it: so it looks
    /// itself whether the button is still down.
    fn until_let_go(&self) {
        let press = objc2::rc::Weak::from_retained(&objc2::Message::retain(self));
        let look = block2::RcBlock::new(move |timer: std::ptr::NonNull<objc2_foundation::NSTimer>| {
            let press = press.load();
            let down = NSEvent::pressedMouseButtons() & 1 == 1;
            if let Some(press) = press.as_ref().filter(|press| press.ivars().held.get()) {
                if down {
                    return;
                }
                press.ivars().held.set(false);
                press.show();
            }
            unsafe { timer.as_ref() }.invalidate();
        });
        unsafe { objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.1, true, &look) };
    }
    /// Whether the pointer is on it, as it stands now.
    fn pointed_at(&self) -> bool {
        !self.ivars().blind.get()
            && !self.isHiddenOrHasHiddenAncestor()
            && self.window().is_some_and(|window| {
                let on = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
                self.mouse_inRect(on, self.visibleRect())
            })
    }
    /// Has it answer the pointer from here on, or not while it moves. What it
    /// was told before may be old by then: neither a pointer that left nor a
    /// press that ended is said to what isn't seen.
    fn heed(&self, heeds: bool, held: bool) {
        let state = self.ivars();
        if !heeds && state.blind.get() && (held || !state.held.get()) {
            return;
        }
        state.blind.set(!heeds);
        state.held.set(held && state.held.get());
        state.over.set(self.pointed_at());
        self.show();
    }
    fn light(&self, lit: bool) {
        self.ivars().lit.set(lit);
        self.setAccessibilitySelected(lit);
        self.show();
    }
}

/// One person's part of it.
struct Section {
    head: Retained<Plain>,
    chevron: Option<Retained<NSImageView>>,
    /// Its changes, as much of them as is open.
    rows: Retained<Plain>,
    tall: f64,
    open: Cell<Animated>,
    /// The first of its changes, counted through everybody's.
    first: usize,
    presses: Vec<Retained<Press>>,
}
struct Parts {
    picture: Option<Retained<Plain>>,
    /// Under the picture, which of the two it is.
    toggle: Option<Retained<SegmentedControl>>,
    list: Retained<NSScrollView>,
    all: Retained<Plain>,
    sections: Vec<Section>,
    /// Under the list: the button, or why there is none.
    foot: Option<Retained<NSView>>,
    /// While it comes out of the list's row, or goes back into it.
    flight: Option<Flight>,
}
struct State {
    /// What was asked for last, and what stands on `page`: of a list the one
    /// that was looked at, while the list is there again.
    asked: RefCell<Spec>,
    spec: RefCell<Spec>,
    page: Retained<Plain>,
    /// Of branches and versions: the list, and how far one is from it to one
    /// of them.
    list: RefCell<Option<List>>,
    into: Cell<Animated>,
    /// Where the arrows are in it.
    cursor: Cell<Option<usize>>,
    /// Where they got to in the changes, while the last of them isn't shown yet.
    ahead: Cell<Option<usize>>,
    /// Where a name is being written.
    field: RefCell<Option<Retained<NSTextField>>>,
    tokens: RefCell<Tokens>,
    parts: RefCell<Option<Parts>>,
    /// What plays the picture, under it, and the film once it is seen
    /// itself. Both outlive a page that is made anew.
    bar: RefCell<Option<Bar>>,
    screen: RefCell<Option<Screen>>,
    /// The next one, until something is drawn on it.
    coming: RefCell<Option<Screen>>,
    morph: RefCell<Option<Within>>,
    /// Which of the two pictures shows.
    after: Cell<bool>,
    /// Whose changes are open.
    open: Cell<Option<usize>>,
    most: f64,
    sender: async_channel::Sender<Command>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMSyncPanel"]
    #[ivars = Rc<State>]
    struct View;
    impl View {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let (lists, picks) = (self.lists(), self.ivars().spec.borrow().sides.iter().any(|side| side.kept.is_some()));
            match chord(event).as_str() {
                "up" if lists => self.point(-1),
                "down" if lists => self.point(1),
                "enter" | "right" if lists => {
                    if let Some(at) = self.ivars().cursor.get() {
                        self.send("pick", at);
                    }
                }
                "left" if lists => {}
                "up" => self.step(-1),
                "down" => self.step(1),
                side @ ("left" | "right") if picks => self.send("keep", usize::from(side == "right")),
                "left" => self.turn(false),
                "right" => self.turn(true),
                "space" if !lists => self.play_or_pause(),
                "escape" if self.ivars().list.borrow().is_some() && !lists => self.send("list", 0),
                "escape" => self.close(),
                "enter" => {
                    if let Some(window) = self.window() {
                        window.performKeyEquivalent(event);
                    }
                }
                _ => {}
            }
        }
        #[unsafe(method(whose:))]
        fn whose(&self, sender: &NSControl) {
            let at = sender.tag() as usize;
            let next = (self.ivars().open.get() != Some(at)).then_some(at);
            self.ivars().ahead.take();
            self.unfold(next);
            // The picture isn't of a change that is folded away.
            let shut = {
                let spec = self.ivars().spec.borrow();
                let own = next.map(|next| {
                    let first: usize = spec.groups.iter().take(next).map(|group| group.rows.len()).sum();
                    first..first + spec.groups[next].rows.len()
                });
                spec.lit.is_some_and(|lit| own.is_none_or(|own| !own.contains(&lit)))
            };
            if shut {
                self.send("away", 0);
            }
        }
        #[unsafe(method(look:))]
        fn look(&self, sender: &NSControl) {
            let at = sender.tag() as usize;
            self.ivars().ahead.take();
            // Pressed again, a branch shows as a whole again.
            let again = self.ivars().list.borrow().is_some() && self.ivars().spec.borrow().lit == Some(at);
            self.send(if again { "away" } else { "look" }, at);
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSControl) {
            self.send("pick", sender.tag() as usize);
        }
        #[unsafe(method(list:))]
        fn list(&self, _: &NSControl) {
            self.send("list", 0);
        }
        #[unsafe(method(more:))]
        fn more(&self, _: &NSControl) {
            self.send("more", 0);
        }
        #[unsafe(method(menu:))]
        fn menu(&self, sender: &NSControl) {
            self.send("menu", sender.tag() as usize);
        }
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if let Some(at) = self.row_at(event) {
                self.send("menu", at);
            }
        }
        #[unsafe(method(keep:))]
        fn keep(&self, sender: &NSControl) {
            self.send("keep", sender.tag() as usize);
        }
        #[unsafe(method(other:))]
        fn other(&self, from: &NSControl) {
            self.does("other", from);
        }
        #[unsafe(method(undecided:))]
        fn undecided(&self, _: &NSControl) {
            self.send("undecided", self.which());
        }
        #[unsafe(method(name:))]
        fn name(&self, _: &NSControl) {
            self.named();
        }
        #[unsafe(method(side:))]
        fn side(&self, sender: &NSSegmentedControl) {
            self.turn(sender.selectedSegment() == 1);
        }
        #[unsafe(method(play:))]
        fn play(&self, _: &NSControl) {
            self.play_or_pause();
        }
        #[unsafe(method(go:))]
        fn go(&self, from: &NSControl) {
            self.does("go", from);
        }
        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            if let Some(parts) = &*self.ivars().parts.borrow() {
                soft_ends(&parts.list, 20.);
            }
            if let Some(list) = &*self.ivars().list.borrow() {
                soft_ends(&list.scroll, 20.);
            }
            self.make_rows();
        }
    }
    unsafe impl NSObjectProtocol for View {}
    unsafe impl NSTextFieldDelegate for View {}
    unsafe impl NSControlTextEditingDelegate for View {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _: &NSControl, _: &NSTextView, command: objc2::runtime::Sel) -> Bool {
            match command.name().to_bytes() {
                b"insertNewline:" => self.named(),
                b"cancelOperation:" => self.send("unnamed", 0),
                _ => return Bool::NO,
            }
            Bool::YES
        }
    }
);

fn words(text: &str, size: f64, weight: NSFontWeight, ink: &NSColor, mtm: MainThreadMarker) -> Retained<NSTextField> {
    let label = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    label.setTextColor(Some(ink));
    label.setAccessibilityElement(false);
    label
}
fn glyph(name: &str, points: f64, ink: &NSColor, mtm: MainThreadMarker) -> Retained<NSImageView> {
    let view = mark(name, points, 0, mtm);
    view.setContentTintColor(Some(ink));
    view
}
fn regular() -> NSFontWeight {
    unsafe { NSFontWeightRegular }
}
fn round(view: &NSView, radius: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setMasksToBounds(true);
        layer.setCornerRadius(radius);
        layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
    }
}
fn ground(frame: NSRect, radius: f64, mtm: MainThreadMarker) -> Retained<NSBox> {
    let ground = filled_box(mtm, frame, &NSColor::clearColor());
    ground.setCornerRadius(radius);
    ground.setAccessibilityElement(false);
    ground
}

/// How large a picture of `spec` is, and how high it stands with what is under it.
fn stands(spec: &Spec) -> (NSSize, f64) {
    let w = WIDE - 2. * INSET;
    let h = (w / spec.ratio()).clamp(120., 240.).round();
    let plays = if spec.film.is_some() { film_bar::ROOM } else { 0. };
    let turns = if spec.sides.len() == 2 || spec.film.is_some() { TURN } else { 0. };
    (NSSize::new(w, h), h + plays + turns)
}

/// The middle of `size`, in the shape of a picture.
fn fitted(ratio: f64, size: NSSize) -> NSRect {
    let w = (size.height * ratio).min(size.width);
    let h = (w / ratio).min(size.height);
    // A hair of its ground at an edge would read as a line.
    let near = |one: f64, all: f64| if (all - one).abs() < 2. { all } else { one };
    let (w, h) = (near(w, size.width), near(h, size.height));
    at((size.width - w) / 2., (size.height - h) / 2., w, h)
}

/// What is drawn for it: how wide a clip's stretch is and a frame in it, in
/// points, and the longer side of a picture, in pixels.
pub(super) fn room(spec: &Spec) -> ((f64, f64), u32) {
    let (size, _) = stands(spec);
    let film = (LANE - 21.) * 16. / 9.;
    ((size.width - 28., film), (2. * size.width.max(size.height)) as u32)
}

impl View {
    fn send(&self, action: &str, with: usize) {
        self.say(action, with.into());
    }
    fn say(&self, action: &str, with: serde_json::Value) {
        let name = self.ivars().asked.borrow().kind.command().into();
        let command = Command { name, args: vec![serde_json::json!(action), with], token: None };
        if !crate::synthetic_click::refuses(&command) {
            let _ = self.ivars().sender.try_send(command);
        }
    }
    /// What one of its buttons does; pressed and not held where it is to be
    /// held, the person is asked first.
    fn does(&self, action: &str, from: &NSControl) {
        let deletes = self.ivars().spec.borrow().deletes;
        let action = match from.downcast_ref::<Hold>() {
            None => action,
            Some(held) if held.full() => if deletes { "delete" } else { action },
            Some(_) => if deletes { "remove" } else { "merge" },
        };
        self.send(action, self.which());
    }
    /// Which branch its buttons are for.
    fn which(&self) -> usize {
        self.ivars().spec.borrow().at
    }
    /// It is of a list, and one of that stands on the page.
    fn of_one(&self) -> bool {
        self.ivars().spec.borrow().kind.listed()
    }
    /// All of its changes are there, under what each few of them are: one that
    /// is asked can't be folded away.
    fn flat(&self) -> bool {
        self.of_one() || self.ivars().spec.borrow().choices
    }
    /// Where the picture begins.
    fn top(&self) -> f64 {
        if self.of_one() { INSET + BAR + 8. } else { INSET }
    }
    fn close(&self) {
        if let Some(morph) = self.morph() {
            morph.close();
        }
    }
    fn morph(&self) -> Option<Morph> {
        self.ivars().morph.borrow().as_ref()?.get()
    }
    /// To the change `by` steps on, whoever's it is.
    fn step(&self, by: isize) {
        let (next, whose) = {
            let spec = self.ivars().spec.borrow();
            let Some(last) = spec.rows().checked_sub(1) else { return };
            let open = self.ivars().open.get().is_some() || spec.groups.len() < 2 || self.flat();
            let from = self.ivars().ahead.get().or(spec.lit).filter(|_| open);
            let next = from.map_or(0, |from| from.saturating_add_signed(by).min(last));
            let mut before = 0;
            let whose = spec.groups.iter().position(|group| {
                before += group.rows.len();
                next < before
            });
            if from == Some(next) {
                return;
            }
            (next, whose)
        };
        self.ivars().ahead.set(Some(next));
        if self.ivars().spec.borrow().groups.len() > 1 && !self.flat() {
            self.unfold(whose);
        }
        self.send("look", next);
    }
    /// Opens the changes of one, and closes the others'.
    fn unfold(&self, whose: Option<usize>) {
        let state = self.ivars();
        state.open.set(whose);
        let still = state.tokens.borrow().accessibility.reduce_motion;
        let spring = if still { pm_design::motion::Spring::SNAP } else { grows() };
        if let Some(parts) = &*state.parts.borrow() {
            for (n, section) in parts.sections.iter().enumerate() {
                let mut open = section.open.get();
                open.to(if whose == Some(n) { 1. } else { 0. }, spring);
                section.open.set(open);
                section.head.setAccessibilityExpanded(whose == Some(n));
            }
        }
        if still {
            // No frame does it: they are open at once.
            self.arrange(|section| f64::from(section.open.get().get()), true);
            self.reveal();
        }
        let high = self.high();
        if let Some(morph) = self.morph() {
            morph.fit(high);
            morph.run();
        }
    }
    /// How high it stands once nothing moves.
    fn high(&self) -> f64 {
        if let Some(list) = self.ivars().list.borrow().as_ref().filter(|_| self.lists()) {
            return list.high;
        }
        self.arrange(|section| f64::from(section.open.get().target[0]), false)
    }
    /// Has everything stand where it does with as much of each section open as
    /// `open` says; how high that is.
    fn arrange(&self, open: impl Fn(&Section) -> f64, set: bool) -> f64 {
        let state = self.ivars();
        let parts = state.parts.borrow();
        let Some(parts) = &*parts else { return 0. };
        let mut y = self.top();
        if parts.picture.is_some() {
            y += stands(&state.spec.borrow()).1 + 6.;
        }
        let mut inner = 0.;
        for section in &parts.sections {
            let (head, share) = (section.head.frame().size.height, open(section));
            if set {
                section.head.setFrameOrigin(NSPoint::new(0., inner));
                section.rows.setFrame(at(0., inner + head, WIDE, section.tall * share.clamp(0., 1.1)));
                section.rows.setAlphaValue(share.clamp(0., 1.));
                if let Some(chevron) = &section.chevron {
                    chevron.setFrameCenterRotation(-90. * share);
                }
            }
            inner += head + section.tall * share;
        }
        let foot = parts.foot.as_ref().map(|foot| foot.frame().size.height);
        let under = foot.map_or(INSET - 4., |foot| 6. + foot + INSET);
        let shown = inner.min((state.most - y - under).max(2. * PERSON));
        if set {
            parts.all.setFrameSize(NSSize::new(WIDE, inner.max(shown)));
            parts.list.setFrame(at(0., y, WIDE, shown));
            parts.list.setHasVerticalScroller(inner > shown + 0.5);
            soft_ends(&parts.list, 20.);
            if let Some(view) = &parts.foot {
                let frame = view.frame();
                view.setFrameOrigin(NSPoint::new(frame.origin.x, y + shown + 6.));
            }
        }
        y + shown + under
    }
    /// The frame's time has passed for the sections that open or close.
    fn follow(&self, dt: f32) -> bool {
        let mut moving = false;
        let mut moved = false;
        if let Some(parts) = &*self.ivars().parts.borrow() {
            for section in &parts.sections {
                let mut open = section.open.get();
                moved |= open.moving();
                moving |= open.step(dt);
                section.open.set(open);
            }
        }
        if moved {
            self.arrange(|section| f64::from(section.open.get().get()), true);
            self.reveal();
        }
        let mut into = self.ivars().into.get();
        if into.moving() {
            moving |= into.step(dt);
            self.ivars().into.set(into);
            self.cross();
            if !into.moving() {
                self.landed();
            }
        }
        moving | self.ivars().bar.borrow().as_ref().is_some_and(|bar| bar.step(dt))
    }

    /// Shows how it is now, or how it will be.
    fn turn(&self, after: bool) {
        self.ivars().after.set(after);
        if self.ivars().spec.borrow().film.is_some() {
            self.say("turn", after.into());
        }
        if let Some(parts) = &*self.ivars().parts.borrow() {
            if let (Some(toggle), Some(picture)) = (&parts.toggle, &parts.picture) {
                toggle.setSelectedSegment(after.into());
                self.fade(picture, after);
            }
        }
    }
    /// The later picture lies on the earlier one, and comes and goes.
    fn fade(&self, picture: &Plain, after: bool) {
        if let Some(later) = picture.subviews().iter().find(|view| view.identifier().is_some_and(|id| &*id == ns_string!("after"))) {
            NSAnimationContext::beginGrouping();
            NSAnimationContext::currentContext().setDuration(0.14);
            let there: Retained<NSView> = unsafe { msg_send![&later, animator] };
            there.setAlphaValue(if after { 1. } else { 0. });
            NSAnimationContext::endGrouping();
        }
    }
    /// `picture` in the middle of `size`, in its own shape.
    fn drawn(&self, picture: &Picture, size: NSSize) -> Option<Retained<NSImageView>> {
        let drawn = image(picture)?;
        let view = NSImageView::imageViewWithImage(&drawn, self.mtm());
        view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        view.setAccessibilityElement(false);
        view.setFrame(fitted(picture.ratio().unwrap_or(16. / 9.), size));
        Some(view)
    }
    /// One side's picture in `size`, or why there is none.
    fn shown(&self, side: &Side, size: NSSize) -> Retained<NSView> {
        let mtm = self.mtm();
        let all = Plain::new(NSRect::new(NSPoint::ZERO, size), mtm);
        match &side.shown {
            Shown::Picture(picture) => {
                if let Some(view) = self.drawn(picture, size) {
                    all.addSubview(&filled_box(mtm, all.bounds(), &self.behind()));
                    all.addSubview(&view);
                }
            }
            Shown::Words(why) | Shown::Missing(why) => {
                all.addSubview(&filled_box(mtm, all.bounds(), &self.behind()));
                let label = NSTextField::wrappingLabelWithString(&NSString::from_str(why), mtm);
                label.setFont(Some(&NSFont::systemFontOfSize(self.ivars().tokens.borrow().typography.body.into())));
                label.setTextColor(Some(&self.quiet()));
                label.setAlignment(NSTextAlignment::Center);
                label.setPreferredMaxLayoutWidth(size.width - 64.);
                place(&label, 32., 0., size.height, size.width - 64.);
                all.addSubview(&label);
            }
            // The list's own picture of it, until the large one is drawn.
            Shown::Nothing if self.small().is_some() => {
                all.addSubview(&filled_box(mtm, all.bounds(), &self.behind()));
                if let Some(view) = self.small().and_then(|small| self.drawn(&small, size)) {
                    all.addSubview(&view);
                }
            }
            // What is there now shows through until the other is drawn.
            Shown::Nothing => {
                all.addSubview(&filled_box(mtm, all.bounds(), &self.behind().colorWithAlphaComponent(0.6)));
                let spinner = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), NSRect::ZERO);
                spinner.setStyle(NSProgressIndicatorStyle::Spinning);
                spinner.setControlSize(NSControlSize::Small);
                spinner.sizeToFit();
                let own = spinner.frame().size;
                spinner.setFrameOrigin(NSPoint::new((size.width - own.width) / 2., (size.height - own.height) / 2.));
                unsafe { spinner.startAnimation(None) };
                all.addSubview(&spinner);
            }
            Shown::Strip(_) => {}
        }
        Retained::into_super(all)
    }
    /// What lies beside a tall picture, and under words that stand for one.
    fn behind(&self) -> Retained<NSColor> {
        native_color(self.ivars().tokens.borrow().colors.fill)
    }
    /// The quieter ink: a set colour, since the glass thins the system's own
    /// until it can't be read over footage.
    fn quiet(&self) -> Retained<NSColor> {
        native_color(self.ivars().tokens.borrow().colors.muted)
    }
    /// How it looks, now and after. A change of time is the clip on its track
    /// both times, one over the other; any other is one picture that turns.
    fn picture(&self, spec: &Spec, t: &Tokens) -> Option<Retained<Plain>> {
        let mtm = self.mtm();
        if spec.sides.is_empty() {
            return None;
        }
        let (mut size, high) = stands(spec);
        let w = size.width;
        let timed = spec.timed();
        // Nothing turns it, and nothing plays it.
        if timed && spec.film.is_none() {
            size.height = high;
        }
        if let [mine, theirs] = spec.sides.as_slice()
            && mine.kept.is_some()
        {
            return Some(self.choice([mine, theirs], NSSize::new(w, high), t));
        }
        let holder = Plain::new(at(INSET, self.top(), size.width, size.height), mtm);
        round(&holder, ROUND);
        holder.addSubview(&filled_box(mtm, holder.bounds(), &self.behind()));
        let said = |side: &Side| if side.note.is_empty() { side.caption.clone() } else { format!("{} {}", side.caption, side.note) };
        // What a picture lacks is said where one wonders at it.
        if let Some(side) = spec.sides.iter().find(|side| !side.note.is_empty()) {
            holder.setToolTip(Some(&NSString::from_str(&said(side))));
        }
        let said = spec.sides.iter().map(said).collect::<Vec<_>>().join(", ");
        holder.setAccessibilityElement(true);
        holder.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
        holder.setAccessibilityLabel(Some(&NSString::from_str(&said)));
        // The film lies on it.
        if spec.live() {
            return Some(holder);
        }
        let strips: Vec<_> = spec.sides.iter().filter_map(|side| match &side.shown {
            Shown::Strip(strip) => Some((side, strip.clone())),
            _ => None,
        }).collect();
        if let [(before, was), (after, is)] = strips.as_slice() {
            let caption = f64::from(t.text(pm_design::Text::Caption).size);
            // Closer together where that is needed.
            let (line, room) = (if spec.film.is_some() { 18. } else { 22. }, size.height);
            let (tall, x) = (LANE, 14.);
            let gap = (room - 2. * (tall + line)).clamp(2., 10.);
            let mut y = ((room - 2. * (tall + line) - gap) / 2. - 2.).floor().max(0.);
            for (side, one, other) in [(before, was, is), (after, is, was)] {
                let label = words(&side.caption, caption, regular(), &self.quiet(), mtm);
                line_of(&label, x, y, line, w - 2. * x);
                holder.addSubview(&label);
                y += line;
                holder.addSubview(&lane(one.clone(), other.clone(), t, at(x, y, w - 2. * x, tall), mtm));
                y += tall + gap;
            }
            return Some(holder);
        }
        let [before, after] = spec.sides.as_slice() else {
            holder.addSubview(&self.shown(&spec.sides[0], size));
            return Some(holder);
        };
        let turned = self.ivars().after.get();
        holder.addSubview(&self.shown(before, size));
        let later = self.shown(after, size);
        later.setWantsLayer(true);
        later.setIdentifier(Some(ns_string!("after")));
        later.setAlphaValue(if turned { 1. } else { 0. });
        holder.addSubview(&later);
        Some(holder)
    }
    /// The kit's own segmented control, as the panels' headers have it, on the
    /// panel's own ground under the picture.
    fn toggle(&self, spec: &Spec) -> Option<Retained<SegmentedControl>> {
        let [before, after] = spec.sides.as_slice() else { return None };
        let toggle = SegmentedControl::new(self.mtm(), NSControlSize::Regular, 2);
        for (n, side) in [before, after].into_iter().enumerate() {
            toggle.setLabel_forSegment(&NSString::from_str(&side.caption), n as isize);
        }
        unsafe {
            toggle.setTarget(Some(self));
            toggle.setAction(Some(sel!(side:)));
        }
        toggle.setSelectedSegment(self.ivars().after.get().into());
        toggle.sizeToFit();
        // Long names leave what plays it its place.
        if spec.film.is_some() && toggle.frame().size.width > film_bar::MIDDLE {
            (0..2).for_each(|n| toggle.setWidth_forSegment((film_bar::MIDDLE / 2. - 4.).floor(), n));
            toggle.sizeToFit();
        }
        let own = toggle.frame().size;
        let y = self.top() + stands(spec).1 - TURN + ((TURN - own.height) / 2.).round() + 1.;
        toggle.setFrameOrigin(NSPoint::new(((WIDE - own.width) / 2.).floor(), y));
        self.turns(&toggle, spec);
        Some(toggle)
    }
    /// A change of time shows both at once, and what isn't drawn can't be turned to.
    fn turns(&self, toggle: &SegmentedControl, spec: &Spec) {
        // Two to choose from stand there both, too.
        toggle.setHidden(spec.timed() || spec.sides.iter().any(|side| side.kept.is_some()));
        toggle.setEnabled(spec.live() || spec.sides.iter().all(|side| side.shown != Shown::Nothing));
    }
    /// Two of several stand in one's place, so that names line up.
    fn faces(&self, people: &[Person]) -> Retained<Plain> {
        let all = Plain::new(at(0., 0., FACE, FACE), self.mtm());
        let side = if people.len() > 1 { 20. } else { FACE };
        for (n, one) in people.iter().take(2).enumerate().rev() {
            let face = crate::avatar::view(std::slice::from_ref(one), side, self.mtm());
            let by = n as f64 * (FACE - side);
            face.setFrame(at(by, by, side, side));
            all.addSubview(&face);
        }
        all
    }
    /// Who, when, and what in a few words.
    fn head(&self, n: usize, whose: (&[Person], &str, &str, &str), opens: bool, t: &Tokens) -> (Retained<Plain>, Option<Retained<NSImageView>>) {
        let mtm = self.mtm();
        let (people, name, when, about) = whose;
        let head = Plain::new(at(0., 0., WIDE, PERSON), mtm);
        let (left, mut right) = (INSET + PAD, WIDE - INSET - PAD);
        let press = opens.then(|| {
            let frame = at(INSET, 0., WIDE - 2. * INSET, PERSON);
            let under = ground(frame, ROUND, mtm);
            head.addSubview(&under);
            let press = Press::new(self, frame, n, sel!(whose:), &format!("{name}, {when}, {about}"));
            *press.ivars().under.borrow_mut() = Some((under, native_color(t.colors.text)));
            press.show();
            press
        });
        let mut x = left;
        if !people.is_empty() {
            let faces = self.faces(people);
            faces.setFrameOrigin(NSPoint::new(x, (PERSON - FACE) / 2.));
            head.addSubview(&faces);
            x += FACE + 10.;
        }
        let chevron = opens.then(|| {
            let chevron = glyph("chevron.right", 10., &NSColor::tertiaryLabelColor(), mtm);
            chevron.setFrame(at(right - 12., (PERSON - 12.) / 2., 12., 12.));
            head.addSubview(&chevron);
            right -= 12. + 8.;
            chevron
        });
        let body = f64::from(t.typography.body);
        let caption = f64::from(t.text(pm_design::Text::Caption).size);
        let name = words(name, body, unsafe { NSFontWeightMedium }, &NSColor::labelColor(), mtm);
        let when = words(when, caption, regular(), &self.quiet(), mtm);
        let about = words(about, caption, regular(), &self.quiet(), mtm);
        let two = !about.stringValue().is_empty();
        let (top, line) = if two { (7., 18.) } else { (0., PERSON) };
        let after = if when.stringValue().is_empty() { 0. } else { long(&when) + 6. };
        let room = long(&name).min(right - x - after);
        line_of(&name, x, top, line, room);
        line_of(&when, x + room + 6., top + 0.5, line, (after - 6.).max(0.));
        line_of(&about, x, top + line, 16., right - x);
        // One that has the place says all of it.
        if !opens && long(&about) > right - x {
            about.setMaximumNumberOfLines(2);
            about.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            about.setPreferredMaxLayoutWidth(about.frame().size.width);
            crate::glass_bar::fade_end(&about, false);
            let high = about.fittingSize().height.ceil();
            about.setFrameSize(NSSize::new(about.frame().size.width, high));
            head.setFrameSize(NSSize::new(WIDE, PERSON - 16. + high));
        }
        for label in [&name, &when, &about] {
            head.addSubview(label);
        }
        if let Some(press) = press {
            head.addSubview(&press);
        }
        (head, chevron)
    }
    /// What is to be chosen, over the changes that are.
    fn asks(&self, spec: &Spec, heading: Retained<Plain>, t: &Tokens) -> Retained<Plain> {
        let (head, _) = self.head(0, (&spec.people, &spec.title, "", &spec.note), false, t);
        let high = head.frame().size.height;
        heading.setFrameOrigin(NSPoint::new(0., high));
        head.setFrameSize(NSSize::new(WIDE, high + heading.frame().size.height));
        head.addSubview(&heading);
        head
    }
    fn changes(&self, group: &Group, first: usize, lead: f64, t: &Tokens) -> (Retained<Plain>, f64, Vec<Retained<Press>>) {
        let mtm = self.mtm();
        let tall = group.rows.len() as f64 * CHANGE + if group.rows.is_empty() { 0. } else { 6. };
        let all = Plain::new(at(0., 0., WIDE, tall), mtm);
        let (body, right) = (f64::from(t.typography.body), WIDE - INSET - PAD);
        let presses = group.rows.iter().enumerate().map(|(n, Row { icon, name, detail })| {
            let y = n as f64 * CHANGE;
            // The ground goes as far round the words as the rows above it do.
            let frame = at(lead - PAD, y, WIDE - INSET - lead + PAD, CHANGE);
            let under = ground(at(frame.origin.x, y + 1., frame.size.width, CHANGE - 2.), 9., mtm);
            all.addSubview(&under);
            let icon = glyph(icon, MARK, &self.quiet(), mtm);
            icon.setFrame(at(lead, y + (CHANGE - MARK) / 2., MARK, MARK));
            all.addSubview(&icon);
            let x = lead + MARK + 8.;
            let room = right - x;
            let label = words(name, body, regular(), &NSColor::labelColor(), mtm);
            let said = words(detail, body, regular(), &self.quiet(), mtm);
            let name_w = long(&label).min((room - long(&said) - 12.).max(room / 2.));
            let said_w = long(&said).min(room - name_w - 12.);
            line_of(&label, x, y, CHANGE, name_w);
            line_of(&said, right - said_w, y, CHANGE, said_w);
            all.addSubview(&label);
            all.addSubview(&said);
            let press = Press::new(self, frame, first + n, sel!(look:), &format!("{name}, {detail}"));
            *press.ivars().under.borrow_mut() = Some((under, native_color(t.colors.text)));
            press.show();
            all.addSubview(&press);
            press
        });
        let presses = presses.collect();
        (all, tall, presses)
    }
    /// One of the panel's large buttons; the one that `leads` is what Return does.
    fn button(&self, title: &str, action: objc2::runtime::Sel, leads: bool, held: bool, t: &Tokens) -> Retained<NSButton> {
        let button = if held {
            let deletes = self.ivars().spec.borrow().deletes;
            let button = Hold::new(title, self, action, self.mtm());
            let ink = if deletes { NSColor::systemRedColor() } else { native_color(t.colors.accent) };
            // On its own colour it is seen as a darker one.
            let darker = ink.blendedColorWithFraction_ofColor(0.3, &NSColor::blackColor()).filter(|_| leads);
            button.fills(darker.as_ref().unwrap_or(&ink));
            Retained::into_super(button)
        } else {
            unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(title), Some(self), Some(action), self.mtm()) }
        };
        button.setControlSize(NSControlSize::ExtraLarge);
        button.setBorderShape(NSControlBorderShape::Capsule);
        let weight = unsafe { if leads { NSFontWeightSemibold } else { NSFontWeightMedium } };
        button.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), weight)));
        if leads {
            button.setBezelColor(Some(&native_color(t.colors.accent)));
            button.setKeyEquivalent(ns_string!("\r"));
        }
        button
    }
    fn foot(&self, spec: &Spec, t: &Tokens) -> Option<Retained<NSView>> {
        let mtm = self.mtm();
        let w = WIDE - 2. * INSET;
        if self.flat() {
            return self.buttons(spec, w, t);
        }
        let Some(title) = &spec.button else {
            // Said with the one group there is, unless there are more.
            if spec.groups.len() < 2 || spec.note.is_empty() {
                return None;
            }
            let why = words(&spec.note, f64::from(t.text(pm_design::Text::Caption).size), regular(), &self.quiet(), mtm);
            why.setAlignment(NSTextAlignment::Center);
            why.setFrame(at(INSET, 0., w, 20.));
            return Some(Retained::into_super(Retained::into_super(why)));
        };
        let button = self.button(title, sel!(go:), true, spec.held == Waits::Button, t);
        button.setFrame(at(INSET, 0., w, button.fittingSize().height));
        Some(Retained::into_super(Retained::into_super(button)))
    }
    /// Makes everything anew; how high it stands.
    fn build(&self) -> f64 {
        let mtm = self.mtm();
        let state = self.ivars();
        let (spec, t) = (state.spec.borrow().clone(), state.tokens.borrow().clone());
        let kept = state.parts.borrow().as_ref().map(|parts| parts.list.contentView().bounds().origin);
        let page = &state.page;
        self.land();
        for old in page.subviews().to_vec() {
            old.removeFromSuperview();
        }
        if self.of_one() {
            self.bar(&spec, &t);
        }
        let (picture, toggle) = (self.picture(&spec, &t), self.toggle(&spec));
        if let Some(picture) = &picture {
            page.addSubview(picture);
        }
        if let Some(toggle) = &toggle {
            page.addSubview(toggle);
        }
        let all = Plain::new(at(0., 0., WIDE, 1.), mtm);
        let several = spec.groups.len() > 1 && !self.flat();
        let mut first = 0;
        let mut sections = vec![];
        let none = Group::default();
        let groups = if spec.groups.is_empty() { std::slice::from_ref(&none) } else { &spec.groups };
        for (n, group) in groups.iter().enumerate() {
            if self.flat() {
                let head = self.kind_of(group, &t);
                let head = if n > 0 || self.of_one() { head } else { self.asks(&spec, head, &t) };
                let (rows, tall, presses) = self.changes(group, first, INSET + PAD, &t);
                all.addSubview(&rows);
                all.addSubview(&head);
                sections.push(Section { head, chevron: None, rows, tall, open: Cell::new(Animated::unit(1.)), first, presses });
                first += group.rows.len();
                continue;
            }
            let whose = if several {
                (group.people.as_slice(), group.name.as_str(), group.when.as_str(), group.about.as_str())
            } else {
                (spec.people.as_slice(), spec.title.as_str(), "", spec.note.as_str())
            };
            let (head, chevron) = self.head(n, whose, several, &t);
            // In line with the name over them.
            let lead = INSET + PAD + if whose.0.is_empty() { 0. } else { FACE + 10. };
            let (rows, tall, presses) = self.changes(group, first, lead, &t);
            first += group.rows.len();
            let open = if !several || state.open.get() == Some(n) { 1. } else { 0. };
            all.addSubview(&rows);
            all.addSubview(&head);
            sections.push(Section { head, chevron, rows, tall, open: Cell::new(Animated::unit(open)), first: first - group.rows.len(), presses });
        }
        let list = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), at(0., 0., WIDE, 1.));
        list.setDrawsBackground(false);
        list.setAutohidesScrollers(true);
        list.setScrollerStyle(NSScrollerStyle::Overlay);
        list.setVerticalScrollElasticity(NSScrollElasticity::None);
        list.setDocumentView(Some(&all));
        let clip = list.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(self, sel!(scrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip));
        }
        page.addSubview(&list);
        let foot = self.foot(&spec, &t);
        if let Some(foot) = &foot {
            page.addSubview(foot);
        }
        *state.parts.borrow_mut() = Some(Parts { picture, toggle, list, all: all.clone(), sections, foot, flight: None });
        self.play_over();
        self.light();
        let high = self.arrange(|section| f64::from(section.open.get().get()), true);
        if let Some(kept) = kept {
            all.scrollPoint(kept);
        }
        self.cross();
        high
    }
    /// Lights the change that shows, where one sees whose it is.
    fn light(&self) {
        let state = self.ivars();
        let lit = state.spec.borrow().lit;
        if let Some(parts) = &*state.parts.borrow() {
            for section in &parts.sections {
                for (n, press) in section.presses.iter().enumerate() {
                    press.light(lit == Some(section.first + n));
                }
            }
        }
    }
    /// Scrolls to the change that shows, clear of the soft ends, and with the
    /// first one what stands over it. Sections that move are waited for.
    fn reveal(&self) {
        let state = self.ivars();
        let (Some(lit), parts) = (state.spec.borrow().lit, state.parts.borrow()) else { return };
        let Some(parts) = parts.as_ref().filter(|parts| parts.list.hasVerticalScroller() && !parts.sections.iter().any(|section| section.open.get().moving())) else { return };
        let whose = parts.sections.iter().filter(|section| section.open.get().get() > 0.);
        let Some((section, press)) = whose.filter_map(|section| Some((section, section.presses.get(lit.checked_sub(section.first)?)?))).next() else { return };
        let y = section.rows.frame().origin.y + press.frame().origin.y;
        let over = if lit == 0 { y } else { 20. };
        parts.all.scrollRectToVisible(at(0., y - over, WIDE, over + CHANGE + 20.));
    }
    /// Shows `spec` instead: only the picture where only that is another.
    fn change(&self, spec: Spec) {
        let state = self.ivars();
        let was = state.spec.replace(spec);
        let another = {
            let now = state.spec.borrow();
            if state.ahead.get() == now.lit || (was.at, was.rows()) != (now.at, now.rows()) {
                state.ahead.take();
            }
            was.lit != now.lit
        };
        let (same, sides) = {
            let now = state.spec.borrow();
            // The list is its own; but a name can be written here too.
            let rest = |spec: &Spec| Spec {
                sides: vec![],
                film: None,
                lit: None,
                ratio: 0.,
                entries: vec![],
                naming: spec.naming.filter(|at| *at == spec.at),
                ..spec.clone()
            };
            (rest(&was) == rest(&now) && was.ratio == now.ratio && was.sides.len() == now.sides.len() && was.film.is_some() == now.film.is_some(), was.drawn_as(&now))
        };
        if !same {
            let high = self.build();
            if another {
                self.reveal();
            }
            if let Some(morph) = self.morph() {
                morph.fit(high);
            }
            return;
        }
        self.light();
        if another {
            self.reveal();
        }
        if sides {
            return self.play_over();
        }
        let (spec, t) = (state.spec.borrow().clone(), state.tokens.borrow().clone());
        let Some(picture) = self.picture(&spec, &t) else { return };
        if let Some(parts) = &mut *state.parts.borrow_mut() {
            let old = parts.picture.replace(picture.clone());
            if let Some(toggle) = &parts.toggle {
                self.turns(toggle, &spec);
            }
            state.page.addSubview_positioned_relativeTo(&picture, NSWindowOrderingMode::Above, old.as_ref().map(|old| -> &NSView { old }));
            come_up(&picture, &t);
            // The old one lies under it until it is there.
            if let Some(old) = old {
                // But for what of it the new one doesn't cover.
                if old.frame().size != picture.frame().size {
                    NSAnimationContext::beginGrouping();
                    NSAnimationContext::currentContext().setDuration(t.motion.exit);
                    let going: Retained<Plain> = unsafe { msg_send![&old, animator] };
                    going.setAlphaValue(0.);
                    NSAnimationContext::endGrouping();
                }
                let out = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSTimer>| old.removeFromSuperview());
                unsafe { objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.3, false, &out) };
            }
        }
        self.play_over();
        self.cross();
    }
}

/// The open panel, or one that goes back into its button.
pub(super) struct SyncPanel {
    view: Retained<View>,
    morph: Morph,
}
impl SyncPanel {
    pub(super) fn is_open(&self) -> bool {
        self.morph.is_open()
    }
    pub(super) fn owns(&self, event: &NSEvent) -> bool {
        self.morph.owns(event)
    }
    fn draw_again(&self) {
        let state = self.view.ivars();
        if self.is_open() && state.field.borrow().is_none() && state.parts.borrow().is_some() {
            self.view.build();
        }
    }
    /// The button says something else now: it does once this is back in it.
    pub(super) fn said(&self) {
        self.morph.say();
    }
}
impl View {
    /// The panel for `spec`, on nothing yet, never higher than `most`.
    fn of(spec: &Spec, most: f64, t: &Tokens, sender: async_channel::Sender<Command>, mtm: MainThreadMarker) -> Retained<Self> {
        let whole = at(0., 0., WIDE, most);
        // Of a list one of them, once it is picked.
        let (lists, page) = (spec.kind.listed(), !spec.title.is_empty());
        let state = Rc::new(State {
            asked: RefCell::new(spec.clone()),
            spec: RefCell::new(spec.clone()),
            page: Plain::new(whole, mtm),
            list: RefCell::default(),
            into: Cell::new(way(if lists && !page { 0. } else { 1. })),
            cursor: Cell::default(),
            ahead: Cell::default(),
            field: RefCell::default(),
            tokens: RefCell::new(t.clone()),
            parts: RefCell::default(),
            bar: RefCell::default(),
            screen: RefCell::default(),
            coming: RefCell::default(),
            morph: RefCell::default(),
            after: Cell::new(true),
            open: Cell::default(),
            most,
            sender,
        });
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state.clone())), initWithFrame: whole] };
        view.addSubview(&state.page);
        if lists {
            view.build_list();
        }
        if page || !lists {
            view.build();
        }
        view.cross();
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityPopoverRole }));
        view.setAccessibilityLabel(Some(&NSString::from_str(if lists { spec.kind.said() } else { &spec.title })));
        view
    }
}
impl Host {
    /// The titlebar's button for push and pull, where it can be seen.
    pub(super) fn sync_there(&self) -> Option<Retained<NSView>> {
        fn find(view: &NSView) -> Option<Retained<NSView>> {
            if view.downcast_ref::<NSButton>().is_some() { Some(view.retain()) } else { view.subviews().iter().find_map(|view| find(&view)) }
        }
        let item = self._toolbar.items().iter().find(|item| item.itemIdentifier().to_string() == "sync")?;
        find(&*item.view()?).filter(|view| view.window().is_some() && !view.isHiddenOrHasHiddenAncestor())
    }
    /// The glass it stands on.
    fn sync_glass(&self) -> Option<Retained<NSView>> {
        let mut view = self.sync_there()?;
        loop {
            if view.class().name().to_string_lossy() == "NSToolbarPlatterView" {
                return Some(view);
            }
            view = unsafe { view.superview() }?;
        }
    }
    /// A name in the bar, all of it: the project's, or the branch's.
    fn name_there(&self, of: &str) -> Option<Retained<NSView>> {
        fn find(view: &NSView, of: &str) -> Option<Retained<NSView>> {
            let own = view.identifier().or_else(|| NSAccessibility::accessibilityIdentifier(view));
            if own.is_some_and(|id| id.to_string() == of) {
                return unsafe { view.superview() };
            }
            view.subviews().iter().find_map(|view| find(&view, of))
        }
        find(&self.tabs, of).filter(|cell| cell.window().is_some() && !cell.isHiddenOrHasHiddenAncestor())
    }
    /// What the panel for `spec` comes out of. While its button is in the
    /// toolbar's overflow that is a name in the bar, or the bar.
    fn home(&self, spec: &Spec) -> (Retained<NSView>, Home) {
        let branch = || Some((self.name_there("shell.toolbar.branch")?, Home::Words { turns: true }));
        let own = match spec.kind {
            Kind::History => None,
            Kind::Sync if !spec.of_branch => self.sync_glass().map(|glass| (glass, Home::Glass)).or_else(branch),
            _ => branch(),
        };
        own.unwrap_or_else(|| {
            let name = self.name_there("shell.toolbar.project");
            (name.unwrap_or_else(|| self.tabs.clone()), Home::Words { turns: false })
        })
    }
    /// Opens the panel for `spec`, or has the one that is open show it.
    pub fn show_versions(&mut self, spec: Spec) {
        if let Some(panel) = self.sync_panel.as_ref().filter(|panel| panel.is_open()) {
            let same = {
                let asked = panel.view.ivars().asked.borrow();
                if *asked == spec {
                    return;
                }
                (asked.kind, asked.of_branch) == (spec.kind, spec.of_branch)
            };
            if same {
                return panel.view.show(spec);
            }
        }
        self.close_versions();
        // One that is still on its way back is there at once.
        if let Some(old) = self.sync_panel.take() {
            old.morph.gone();
        }
        let (button, home) = self.home(&spec);
        let most = (self.window.frame().size.height * 0.8).round();
        let view = View::of(&spec, most, &self.tokens, self.sender.clone(), self.window.mtm());
        let (inside, state) = (objc2::rc::Weak::from_retained(&view), Rc::downgrade(view.ivars()));
        let morph = Morph::open(
            &self.window, (&button, home), spec.kind.said(), &view, (NSSize::new(WIDE, view.high()), most), ROUND + INSET, &self.tokens,
            move |dt| inside.load().is_some_and(|view| view.follow(dt)),
            move || {
                if let Some(state) = state.upgrade() {
                    let name = state.asked.borrow().kind.command().into();
                    let _ = state.sender.try_send(Command { name, args: vec!["closed".into(), 0.into()], token: None });
                }
            },
        );
        *view.ivars().morph.borrow_mut() = Some(morph.within());
        morph.say();
        morph.show();
        view.write_name();
        self.sync_panel = Some(SyncPanel { view, morph });
    }
    /// Shows that one of the two is to be chosen: both are ringed for a moment.
    pub fn point_at_choice(&self) {
        if let Some(open) = self.sync_panel.as_ref().filter(|open| open.is_open()) {
            open.view.point_at_choice();
        }
    }
    /// Draws what is open again: somebody's photo came.
    pub fn draw_versions_again(&self) {
        if let Some(open) = &self.sync_panel {
            open.draw_again();
        }
    }
    pub fn versions_open(&self) -> bool {
        self.sync_panel.as_ref().is_some_and(SyncPanel::is_open)
    }
    pub fn close_versions(&mut self) {
        if let Some(open) = &self.sync_panel {
            open.morph.close();
        }
    }
}

/// Clicks the panel's button as `computer_use_panel` does, then as a person,
/// for a pull and for a merge that stopped: what the first found, and how many
/// commands each sent.
pub fn click_versions_button(mtm: MainThreadMarker) -> Vec<(crate::synthetic_click::Clicked, [usize; 2])> {
    fn find(view: &NSView) -> Option<Retained<NSButton>> {
        let own = view.retain().downcast::<NSButton>().ok().filter(|button| button.action() == Some(sel!(go:)));
        own.or_else(|| view.subviews().iter().find_map(|view| find(&view)))
    }
    let sides = ["Now", "After"].map(|caption| Side { caption: caption.into(), ..Side::default() }).to_vec();
    let pull = Spec { title: "Ana Reyes".into(), button: Some("Pull".into()), sides, ..Spec::default() };
    let merge = Spec { button: Some("Merge into Main".into()), held: Waits::Button, choices: true, of_branch: true, ..pull.clone() };
    let click = |spec: Spec| {
        let (sender, sent) = async_channel::unbounded();
        let view = View::of(&spec, 600., crate::scale(), sender, mtm);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-20000., -20000.), view.frame().size),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(&view));
        let button = find(&view).expect("the button");
        let on = view.convertRect_fromView(button.bounds(), Some(&button));
        let clicked = crate::synthetic_click::click(&window, on.origin.x + on.size.width / 2., on.origin.y + on.size.height / 2.);
        let agents = std::iter::from_fn(|| sent.try_recv().ok()).count();
        unsafe { button.performClick(None) };
        let persons = std::iter::from_fn(|| sent.try_recv().ok()).count();
        window.setContentView(None);
        window.close();
        (clicked, [agents, persons])
    };
    vec![click(pull), click(merge)]
}
/// What a button that is held down asks for: let go early, held until it is
/// full, and pressed by what can't hold it. First one that merges, then one
/// that deletes.
pub fn hold_versions_button(mtm: MainThreadMarker) -> [[Vec<String>; 3]; 2] {
    let merge = Spec { kind: Kind::Branches, title: "Red Titles".into(), button: Some("Open".into()), other: Some("Merge into Main".into()), held: Waits::Other, ..Spec::default() };
    let delete = Spec { other: Some("Delete".into()), deletes: true, ..merge.clone() };
    [merge, delete].map(|spec| {
        let (sender, sent) = async_channel::unbounded();
        let view = View::of(&spec, 600., crate::scale(), sender, mtm);
        let button = hold::in_view(&view).expect("the button");
        let asked = || std::iter::from_fn(|| sent.try_recv().ok()).filter_map(|command| Some(command.args[0].as_str()?.to_owned())).collect();
        let hold = |seconds: f64| {
            button.press();
            button.go_on(seconds);
            button.let_go();
            button.go_on(1.);
            asked()
        };
        let (short, full) = (hold(0.5), hold(1.));
        unsafe { button.performClick(None) };
        [short, full, asked()]
    })
}

/// Goes through more changes than fit with the arrows, as a person does whose
/// Mac moves nothing: what was asked for before any of it was shown, whether
/// the one far down can be seen once it is, and how high the opened person's
/// changes stand.
pub fn step_through_changes(mtm: MainThreadMarker) -> (Vec<serde_json::Value>, bool, f64) {
    let row = |n: usize| Row { icon: "textformat".into(), name: format!("Title {n}"), detail: "Moved".into() };
    let group = |name: &str| Group { name: name.into(), rows: (0..40).map(row).collect(), ..Group::default() };
    let spec = Spec { title: "Ana Reyes and Ben Ito".into(), groups: vec![group("Ana Reyes"), group("Ben Ito")], ..Spec::default() };
    let mut tokens = crate::scale().clone();
    tokens.accessibility.reduce_motion = true;
    let (sender, sent) = async_channel::unbounded();
    let view = View::of(&spec, 400., &tokens, sender, mtm);
    for _ in 0..3 {
        view.step(1);
    }
    view.step(-1);
    let asked = std::iter::from_fn(|| sent.try_recv().ok()).map(|command| command.args[1].clone()).collect();
    view.change(Spec { lit: Some(30), ..spec });
    let parts = view.ivars().parts.borrow();
    let section = &parts.as_ref().expect("the changes").sections[0];
    let press = &section.presses[30];
    let seen = press.visibleRect().size.height >= press.frame().size.height;
    (asked, seen, section.rows.frame().size.height)
}
/// Opens a long history and goes far down in it with the arrows, and then has
/// each say something more: how many rows were made for the press, whether the
/// one far down is there and seen, and whether it is the same row after.
pub fn step_through_versions(mtm: MainThreadMarker) -> (usize, bool, bool) {
    use crate::versions::Entry;
    let entry = |n: usize| Entry { name: format!("Version {n}"), about: "Ana Reyes".into(), ..Entry::default() };
    let mut spec = Spec { kind: Kind::History, entries: (0..240).map(entry).collect(), ..Spec::default() };
    let (sender, _sent) = async_channel::unbounded();
    let view = View::of(&spec, 600., crate::scale(), sender, mtm);
    let made = view.rows_made();
    for _ in 0..100 {
        view.point(1);
    }
    let row = view.row(99);
    let seen = row.as_ref().is_some_and(|row| row.visibleRect().size.height >= row.frame().size.height);
    spec.entries.iter_mut().for_each(|entry| entry.aside = "3 changes".into());
    view.show(spec);
    let same = view.row(99).zip(row).is_some_and(|(is, was)| {
        let says = NSAccessibility::accessibilityLabel(&**is).map(|says| says.to_string());
        std::ptr::eq(&*is, &*was) && says.is_some_and(|says| says.ends_with("3 changes"))
    });
    (made, seen, same)
}
