//! A client's note as a sheet of glass over the picture: the panel for push
//! and pull ([`super`]) without a button it comes out of. Who wrote it and
//! where stands at its head, what they say under that, and what can be done
//! about it across its foot. From note to note the sheet stays: its names and
//! counts roll over, what is said fades into the next, and its foot goes
//! along with its edge. It is moved by its glass. AppKit draws it; GPUI only
//! says where it is ([`NativeControlSlot`]).
use super::{
    super::morph::{between, ease},
    *,
};
use crate::{appkit::gpui_view, rolling::{Lead as Before, Rolling, glide}};
use gpui::{Context, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _, Window, canvas, div, px};
use gpui_macos::native_control::NativeControlSlot;
use objc2::AnyThread as _;
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::CGMutablePath;
use objc2_quartz_core::{CALayer, CAShapeLayer, CATransaction, CATransform3D, kCALineCapRound, kCALineJoinRound};
use pm_design::motion::{Clock, POINT_PRECISION, Spring};
use std::path::PathBuf;

/// Round the glass, for its shadow and for going a little too far.
const MARGIN: f64 = 40.;
/// How much of the panel's own colour lies in the glass, as in the panels.
const BODY: f64 = 0.82;
/// How wide and how high it is at first, of what it becomes: as the panels
/// that come from under words.
const SPOUT: [f64; 2] = [0.42, 0.14];
const ICON: f64 = 26.;
/// Under the head, what is said is in line with the name.
const TOP: f64 = INSET + PERSON;
const UNDER: f64 = 12.;
const GAP: f64 = 8.;
/// No picture of what they saw is larger.
const SEEN: NSSize = NSSize::new(144., 96.);
/// Smaller than this it shows nothing.
const LOW: f64 = 44.;
/// How high one row of buttons is, until there is one.
const FOOT: f64 = 46.;
/// Somebody who answered, beside what they say.
const SMALL: f64 = 20.;
const BADGE: f64 = 14.;
/// The client's pen.
pub const PEN: u32 = 0xfa6310;

/// Something was pressed, or the card was moved.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Back,
    Next,
    Close,
    /// What the client saw.
    Picture,
    /// Before (false) or after.
    Side(bool),
    Tick(usize),
    /// By its place in the foot.
    Button(usize),
    /// Another one of the last button's menu.
    Other(usize),
    Moved(f32, f32),
    /// The hand that moved it let go.
    Placed,
    /// It went, and is on the screen no more.
    Gone,
}
/// What stands before the title.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Lead {
    #[default]
    None,
    Face(Person, Mark),
    /// All is seen to.
    Check,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Done,
    Dismissed,
}
/// The picture somebody wrote on, and what they drew on it in parts of its
/// sides.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub picture: PathBuf,
    /// Width over height.
    pub ratio: f64,
    pub ink: Vec<Vec<[f64; 2]>>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Button {
    pub title: String,
    pub leads: bool,
    /// What stands in its place at other times: it has room for either, so
    /// that nothing beside it moves.
    pub or: &'static str,
    /// What else it can be, in a menu of its own.
    pub others: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Foot {
    /// Somebody is at work on it.
    pub works: Option<String>,
    /// What came of it, and what changed, a line each.
    pub says: String,
    pub changes: Vec<String>,
    /// Which of the two shows, where there is a before and an after.
    pub after: Option<bool>,
    pub buttons: Vec<Button>,
}
/// What stands on it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub lead: Lead,
    pub title: String,
    pub detail: String,
    /// Which one it is, and of how many: with the way to the others.
    pub count: Option<(usize, usize)>,
    pub closes: bool,
    pub seen: Option<Seen>,
    pub text: String,
    pub replies: Vec<(Person, String)>,
    pub ticks: Vec<(String, bool)>,
    pub foot: Foot,
}
impl Card {
    fn said_as(&self, other: &Self) -> bool {
        let texts = |card: &Self| card.ticks.iter().map(|(text, _)| text.clone()).collect::<Vec<_>>();
        (&self.seen, &self.text, &self.replies) == (&other.seen, &other.text, &other.replies) && texts(self) == texts(other)
    }
    fn stands_as(&self, other: &Self) -> bool {
        let plain = |foot: &Foot| Foot { after: foot.after.map(|_| true), ..foot.clone() };
        plain(&self.foot) == plain(&other.foot)
    }
}

struct SheetState {
    sender: async_channel::Sender<Act>,
    /// The glass, in the sheet.
    stands: Cell<NSRect>,
    held: Cell<Option<NSPoint>>,
    scroll: RefCell<Option<Retained<NSScrollView>>>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNoteSheet"]
    #[ivars = SheetState]
    struct Sheet;
    impl Sheet {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        /// What is round the glass isn't the card's.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, point: NSPoint) -> *mut NSView {
            let on = self.convertPoint_fromView(point, unsafe { self.superview() }.as_deref());
            if self.mouse_inRect(on, self.ivars().stands.get()) {
                unsafe { msg_send![super(self), hitTest: point] }
            } else {
                std::ptr::null_mut()
            }
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn moves_window(&self) -> bool {
            false
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().held.set(Some(event.locationInWindow()));
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let now = event.locationInWindow();
            if let Some(was) = self.ivars().held.replace(Some(now)) {
                self.say(Act::Moved((now.x - was.x) as f32, (was.y - now.y) as f32));
            }
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _: &NSEvent) {
            if self.ivars().held.take().is_some() {
                self.say(Act::Placed);
            }
        }
        #[unsafe(method(back:))]
        fn back(&self, _: &NSControl) {
            self.say(Act::Back);
        }
        #[unsafe(method(next:))]
        fn next(&self, _: &NSControl) {
            self.say(Act::Next);
        }
        #[unsafe(method(close:))]
        fn close(&self, _: &NSControl) {
            self.say(Act::Close);
        }
        #[unsafe(method(picture:))]
        fn picture(&self, _: &NSControl) {
            self.say(Act::Picture);
        }
        #[unsafe(method(tick:))]
        fn tick(&self, sender: &NSControl) {
            self.say(Act::Tick(sender.tag() as usize));
        }
        #[unsafe(method(press:))]
        fn press(&self, sender: &NSControl) {
            self.say(Act::Button(sender.tag() as usize));
        }
        #[unsafe(method(side:))]
        fn side(&self, sender: &NSSegmentedControl) {
            self.say(Act::Side(sender.selectedSegment() == 1));
        }
        /// The others of a button drop from its foot, as wide as it is.
        #[unsafe(method(others:))]
        fn others(&self, sender: &NSControl) {
            let Some(menu) = sender.menu() else { return };
            let Some(button) = (unsafe { sender.superview() }) else { return };
            let foot = if button.isFlipped() { button.bounds().size.height + 6. } else { -6. };
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0., foot), Some(&button));
        }
        #[unsafe(method(other:))]
        fn other(&self, sender: &NSMenuItem) {
            self.say(Act::Other(sender.tag() as usize));
        }
        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            if let Some(scroll) = &*self.ivars().scroll.borrow() {
                soft_ends(scroll, 20.);
            }
        }
    }
    unsafe impl NSObjectProtocol for Sheet {}
);
impl Sheet {
    fn say(&self, act: Act) {
        let _ = self.ivars().sender.try_send(act);
    }
}

/// Its head, which stays while the notes go by.
struct Head {
    all: Retained<Plain>,
    lead: Retained<Plain>,
    title: Rolling,
    detail: Rolling,
    count: Rolling,
    /// Where the count stands, and what it is as wide as.
    counted: f64,
    back: Retained<NSButton>,
    next: Retained<NSButton>,
    close: Retained<NSButton>,
}
/// What is said, or its foot, and how high that is.
struct Page {
    all: Retained<Plain>,
    /// The client's words, which stay while what is round them changes.
    text: Option<Retained<NSTextField>>,
    high: f64,
}
pub struct NoteCard {
    sheet: Retained<Sheet>,
    glass: Retained<NSGlassEffectView>,
    clip: Retained<Plain>,
    /// Cuts what stands on the glass to that, as [`super::super::morph`] does.
    cut: Retained<CALayer>,
    fill: Retained<NSBox>,
    /// All that stands on it, which is as wide as the glass at any moment.
    all: Retained<Plain>,
    head: Option<Head>,
    said: Option<Page>,
    foot: Option<Page>,
    toggle: Option<Retained<SegmentedControl>>,
    turns: Vec<Turn>,
    /// The foot is new: it doesn't come up over what is said while there is no
    /// room for it yet.
    fresh: bool,
    slot: Rc<NativeControlSlot>,
    card: Card,
    tokens: Option<Tokens>,
    wide: f64,
    most: f64,
    tall: Animated,
    /// From the spout to the sheet, and how much of it is there.
    grown: Animated,
    there: Animated,
    /// It was opened, and isn't gone yet.
    shown: bool,
    clock: Clock,
}
impl EventEmitter<Act> for NoteCard {}

/// `old` goes and another comes, one over the other, by the card's own clock.
/// Of words the first are mostly gone before there is much of the second; what
/// is as large and in the same place never lets through what is under it.
struct Turn {
    words: bool,
    old: Retained<Plain>,
    goes: Vec<Retained<NSView>>,
    comes: Vec<Retained<NSView>>,
    way: Animated,
}
impl Turn {
    fn stand(&self) {
        let way = f64::from(self.way.get());
        let (goes, comes) = if self.words { ([0., 0.6], [0.25, 1.]) } else { ([0.35, 1.], [0., 0.65]) };
        self.goes.iter().for_each(|view| view.setAlphaValue(1. - ease(way, goes[0], goes[1])));
        self.comes.iter().for_each(|view| view.setAlphaValue(ease(way, comes[0], comes[1])));
    }
}
/// How wide a button is with either of its words.
fn room_of(button: &NSButton, says: &Button) -> f64 {
    let own = button.fittingSize().width;
    if says.or.is_empty() {
        return own.ceil();
    }
    button.setTitle(&NSString::from_str(says.or));
    let or = button.fittingSize().width;
    button.setTitle(&NSString::from_str(&says.title));
    own.max(or).ceil()
}
/// A disc with a sign on it: white, on `ground`.
fn disc(name: &str, side: f64, ground: &NSColor, mtm: MainThreadMarker) -> Retained<Plain> {
    let all = Plain::new(at(0., 0., side, side), mtm);
    round(&all, side / 2.);
    all.addSubview(&filled_box(mtm, all.bounds(), ground));
    let sign = mark(name, (side * 0.5).round(), 0, mtm);
    sign.setContentTintColor(Some(&NSColor::whiteColor()));
    sign.setFrame(all.bounds());
    all.addSubview(&sign);
    all
}
/// What was drawn on a picture `size` large, `line` thick.
fn inked(ink: &[Vec<[f64; 2]>], size: NSSize, line: f64, mtm: MainThreadMarker) -> Retained<Plain> {
    let all = Plain::new(NSRect::new(NSPoint::ZERO, size), mtm);
    all.setWantsLayer(true);
    for stroke in ink {
        let path = CGMutablePath::new();
        for (n, [x, y]) in stroke.iter().chain(stroke.first().filter(|_| stroke.len() == 1)).enumerate() {
            let to = CGPoint::new(x * size.width, y * size.height);
            unsafe {
                if n == 0 {
                    CGMutablePath::move_to_point(Some(&path), std::ptr::null(), to.x, to.y)
                } else {
                    CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), to.x, to.y)
                }
            }
        }
        let shape = CAShapeLayer::new();
        shape.setPath(Some(&path));
        // One point is a tap.
        shape.setLineWidth(if stroke.len() == 1 { line * 3. } else { line });
        shape.setStrokeColor(Some(&native_color(PEN).CGColor()));
        shape.setFillColor(None);
        unsafe {
            shape.setLineCap(kCALineCapRound);
            shape.setLineJoin(kCALineJoinRound);
        }
        if let Some(layer) = all.layer() {
            layer.addSublayer(&shape);
        }
    }
    all
}

impl NoteCard {
    /// How wide the glass is where there is room.
    pub const WIDE: f32 = WIDE as f32;
    /// Narrower than this its foot has no room.
    pub const LEAST: f32 = 280.;
    /// From the slot's corner to the glass's.
    pub const MARGIN: f32 = MARGIN as f32;

    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let gpui = gpui_view(window).expect("a macOS window");
        let (sender, acts) = async_channel::bounded(64);
        let state = SheetState { sender, stands: Cell::new(NSRect::ZERO), held: Cell::default(), scroll: RefCell::default() };
        let sheet: Retained<Sheet> = unsafe { msg_send![super(Sheet::alloc(mtm).set_ivars(state)), initWithFrame: NSRect::ZERO] };
        let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), NSRect::ZERO);
        // On the glass, not in it, as in the panels.
        let clip = Plain::new(NSRect::ZERO, mtm);
        clip.setWantsLayer(true);
        let cut = CALayer::new();
        cut.setBackgroundColor(Some(&NSColor::blackColor().CGColor()));
        cut.setCornerCurve(unsafe { kCACornerCurveContinuous });
        if let Some(layer) = clip.layer() {
            unsafe { layer.setMask(Some(&cut)) };
        }
        let fill = filled_box(mtm, NSRect::ZERO, &NSColor::clearColor());
        let all = Plain::new(NSRect::ZERO, mtm);
        all.setWantsLayer(true);
        clip.addSubview(&fill);
        clip.addSubview(&all);
        sheet.addSubview(&glass);
        sheet.addSubview(&clip);
        sheet.setAccessibilityElement(true);
        sheet.setAccessibilityRole(Some(unsafe { NSAccessibilityPopoverRole }));
        let as_view: Retained<NSView> = Retained::into_super(sheet.clone());
        let slot = Rc::new(NativeControlSlot::new(&gpui, as_view));
        cx.spawn(async move |this, cx| {
            while let Ok(act) = acts.recv().await {
                if this.update(cx, |_, cx| cx.emit(act)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            sheet, glass, clip, cut, fill, all, head: None, said: None, foot: None, toggle: None, turns: vec![], fresh: false, slot,
            card: Card::default(), tokens: None, wide: WIDE, most: f64::MAX,
            tall: Animated::new([0.], Spring::SNAP, POINT_PRECISION),
            grown: Animated::new([0.], Spring::SNAP, 0.0003), there: Animated::unit(0.), shown: false, clock: Clock::default(),
        }
    }
    /// How high it will stand, once nothing moves.
    pub fn high(&self) -> f32 {
        self.tall.target[0]
    }
    /// How much of it is there.
    pub fn there(&self) -> f32 {
        self.there.get().clamp(0., 1.)
    }
    /// Has it pour out, or go.
    pub fn open(&mut self, opens: bool) {
        let to = if opens { 1. } else { 0. };
        if self.there.target[0] == to {
            return;
        }
        self.shown |= opens;
        let still = self.tokens.as_ref().is_some_and(|t| t.accessibility.reduce_motion);
        self.there.to(to, if still { Spring::SNAP } else { Spring::perceptual(if opens { 0.12 } else { 0.2 }, 0.) });
        self.grown.to(to, match (still, opens) {
            (true, _) => Spring::SNAP,
            (_, true) => Spring::perceptual(0.36, 0.2),
            _ => Spring::perceptual(0.26, 0.),
        });
    }
    /// Shows `card`, `wide` and never higher than `most`.
    pub fn show(&mut self, card: Card, (wide, most): (f32, f32), t: &Tokens) {
        let (wide, most) = (f64::from(wide), f64::from(most));
        let anew = self.tokens.as_ref() != Some(t) || self.wide != wide;
        if !anew && self.card == card && self.most == most {
            return;
        }
        let seen = !anew && self.there.get() > 0.;
        let rolls = seen && !t.accessibility.reduce_motion;
        let was = std::mem::replace(&mut self.card, card.clone());
        // With more or less room the picture is another size.
        let resized = self.most != most && card.seen.is_some();
        (self.wide, self.most) = (wide, most);
        self.tokens = Some(t.clone());
        self.sheet.setAccessibilityLabel(Some(&NSString::from_str(&[&card.title, &card.detail, &card.text].map(String::as_str).join(", "))));
        if anew {
            self.fill.setFillColor(&native_color_alpha(t.colors.floating, BODY));
            self.all.subviews().iter().for_each(|view| view.removeFromSuperview());
            (self.head, self.said, self.foot) = (None, None, None);
            self.turns.clear();
        }
        self.heads(&was, rolls, t);
        let says = self.said.is_none() || resized || !was.said_as(&card);
        if says {
            let page = self.say(t);
            let old = self.said.take();
            self.lay_over(&page, old, seen, true, t);
            self.fresh = false;
            self.said = Some(page);
        }
        if self.foot.is_none() || !was.stands_as(&card) {
            let page = self.stand_on(t);
            let old = self.foot.take();
            let buttons = |foot: &Foot| if foot.says.is_empty() { foot.buttons.len() } else { 0 };
            self.lay_over(&page, old, seen, buttons(&was.foot) == 0 || buttons(&was.foot) != buttons(&card.foot), t);
            self.fresh = seen;
            self.foot = Some(page);
        }
        if let (Some(toggle), Some(after)) = (&self.toggle, card.foot.after)
            && toggle.selectedSegment() != isize::from(after)
        {
            toggle.setSelectedSegment(after.into());
        }
        let high = (TOP + self.said_high() + self.foot_high()) as f32;
        if self.tall.target[0] != high {
            if rolls { self.tall.to(high, grows()) } else { self.tall.snap([high]) }
        }
        self.stand();
        // Made as high as all of it, it would be left at its end.
        if says && let Some(list) = &*self.sheet.ivars().scroll.borrow() {
            list.contentView().scrollToPoint(NSPoint::ZERO);
            list.reflectScrolledClipView(&list.contentView());
        }
    }
    fn lay_over(&mut self, new: &Page, old: Option<Page>, seen: bool, words: bool, t: &Tokens) {
        self.all.addSubview(&new.all);
        let Some(old) = old else { return };
        let same = |old: &NSTextField, new: &NSTextField| old.stringValue() == new.stringValue();
        match (&old.text, &new.text) {
            (Some(was), Some(is)) if seen && same(was, is) => {
                was.setHidden(true);
                let round = |text: &NSTextField| {
                    let all = unsafe { text.superview() }.map(|all| all.subviews().to_vec()).unwrap_or_default();
                    all.into_iter().filter(|view| !std::ptr::eq::<NSView>(&**view, text as &NSView)).collect()
                };
                self.turn(true, old.all, round(was), round(is), t);
            }
            _ if seen => self.turn(words, old.all.clone(), vec![Retained::into_super(old.all)], vec![Retained::into_super(new.all.clone())], t),
            _ => old.all.removeFromSuperview(),
        }
    }
    fn turn(&mut self, words: bool, old: Retained<Plain>, goes: Vec<Retained<NSView>>, comes: Vec<Retained<NSView>>, t: &Tokens) {
        let mut way = Animated::unit(0.);
        way.to(1., Spring::perceptual(2. * t.motion.exit, 0.));
        let turn = Turn { words, old, goes, comes, way };
        turn.stand();
        self.turns.push(turn);
    }
    fn foot_high(&self) -> f64 {
        self.foot.as_ref().map_or(0., |foot| foot.high)
    }
    /// How much of what is said shows: the rest of it scrolls.
    fn said_high(&self) -> f64 {
        let all = self.said.as_ref().map_or(0., |said| said.high);
        all.min((self.most - TOP - self.foot_high()).max(48.)).round()
    }
    fn icon(&self, name: &str, says: &str, action: objc2::runtime::Sel) -> Retained<NSButton> {
        let mtm = self.sheet.mtm();
        let image = mark(name, 11., 0, mtm).image().unwrap_or_default();
        let button = unsafe { NSButton::buttonWithImage_target_action(&image, Some(&self.sheet), Some(action), mtm) };
        button.setBezelStyle(NSBezelStyle::Toolbar);
        button.setShowsBorderOnlyWhileMouseInside(true);
        button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        button.setToolTip(Some(&NSString::from_str(says)));
        button.setAccessibilityLabel(Some(&NSString::from_str(says)));
        button.setFrameSize(NSSize::new(ICON, ICON));
        button
    }
    fn lead(&self, t: &Tokens) -> Retained<Plain> {
        let mtm = self.sheet.mtm();
        let all = Plain::new(at(INSET + PAD, (PERSON - FACE) / 2., FACE + 4., FACE + 4.), mtm);
        match &self.card.lead {
            Lead::None => {}
            Lead::Check => all.addSubview(&disc("checkmark", FACE, &native_color(t.colors.success), mtm)),
            Lead::Face(person, mark) => {
                let face = crate::avatar::view(std::slice::from_ref(person), FACE, mtm);
                all.addSubview(&face);
                let sign = match mark {
                    Mark::None => None,
                    Mark::Done => Some(("checkmark", t.colors.success)),
                    Mark::Dismissed => Some(("minus", t.colors.muted)),
                };
                if let Some((name, ground)) = sign {
                    face.setAlphaValue(0.6);
                    // Cut out of the face by a ring of the panel's own colour.
                    let ring = Plain::new(at(FACE - BADGE, FACE - BADGE, BADGE + 4., BADGE + 4.), mtm);
                    round(&ring, BADGE / 2. + 2.);
                    ring.addSubview(&filled_box(mtm, ring.bounds(), &native_color(t.colors.floating)));
                    let badge = disc(name, BADGE, &native_color(ground), mtm);
                    badge.setFrameOrigin(NSPoint::new(2., 2.));
                    ring.addSubview(&badge);
                    all.addSubview(&ring);
                }
            }
        }
        all
    }
    /// Has the head say who, where and which: it rolls over from what it said.
    fn heads(&mut self, was: &Card, rolls: bool, t: &Tokens) {
        let mtm = self.sheet.mtm();
        let (body, caption) = (f64::from(t.typography.body), f64::from(t.text(pm_design::Text::Caption).size));
        let (label, quiet) = (NSColor::labelColor(), native_color(t.colors.muted));
        let first = self.head.is_none();
        if first {
            let all = Plain::new(at(0., INSET, self.wide, PERSON), mtm);
            let count = Rolling::new(caption, regular(), &quiet, mtm);
            count.count(caption, &quiet, false);
            let head = Head {
                lead: self.lead(t),
                title: Rolling::new(body, unsafe { NSFontWeightMedium }, &label, mtm),
                detail: Rolling::new(caption, regular(), &quiet, mtm),
                count,
                counted: 0.,
                back: self.icon("chevron.left", "Previous Comment", sel!(back:)),
                next: self.icon("chevron.right", "Next Comment", sel!(next:)),
                close: self.icon("xmark", "Close", sel!(close:)),
                all: all.clone(),
            };
            let views: [&NSView; 7] = [&head.lead, &head.title, &head.detail, &head.count, &head.back, &head.next, &head.close];
            views.into_iter().for_each(|view| all.addSubview(view));
            self.all.addSubview(&all);
            self.head = Some(head);
        }
        if !first && was.lead != self.card.lead {
            let lead = self.lead(t);
            if let Some(head) = &mut self.head {
                let old = std::mem::replace(&mut head.lead, lead);
                head.all.addSubview(&head.lead);
                let new = head.lead.clone();
                if rolls { self.turn(false, old.clone(), vec![Retained::into_super(old)], vec![Retained::into_super(new)], t) } else { old.removeFromSuperview() }
            }
        }
        let (card, wide) = (&self.card, self.wide);
        let Some(head) = &mut self.head else { return };
        let middle = (PERSON - ICON) / 2.;
        let mut end = wide - INSET;
        head.close.setHidden(!card.closes);
        if card.closes {
            end -= ICON;
            head.close.setFrameOrigin(NSPoint::new(end, middle));
        }
        let several = card.count.filter(|(_, all)| *all > 1);
        let ways: [&NSView; 3] = [&head.back, &head.next, &head.count];
        ways.into_iter().for_each(|way| way.setHidden(several.is_none()));
        if let Some((one, all)) = several {
            end -= ICON;
            head.next.setFrameOrigin(NSPoint::new(end, middle));
            // As wide as the longest there is, for the arrows to stay where
            // they are while one goes through them.
            let longest = "0".repeat(all.to_string().len());
            let room = long(&words(&format!("{longest} of {all}"), caption, regular(), &quiet, mtm)) + 4.;
            end -= room;
            let own = head.count.say(&format!("{one} of {all}"), &Before::None, rolls && was.count.is_some());
            let stand_in = words("0", caption, regular(), &quiet, mtm);
            let x = end + (room - own) / 2.;
            line_of(&stand_in, x, middle, ICON, room);
            head.count.stand_for(&stand_in);
            if rolls && was.count.is_some() {
                glide(&head.count, head.counted - x);
            }
            head.counted = x;
            end -= ICON;
            head.back.setFrameOrigin(NSPoint::new(end, middle));
        }
        let x = INSET + PAD + if card.lead == Lead::None { 0. } else { FACE + 10. };
        let two = !card.detail.is_empty();
        let room = end - x - 6.;
        for (line, text, (y, high), size, weight) in [
            (&head.title, &card.title, if two { (7., 18.) } else { (0., PERSON) }, body, unsafe { NSFontWeightMedium }),
            (&head.detail, &card.detail, (25., 16.), caption, regular()),
        ] {
            let stand_in = words(text, size, weight, &label, mtm);
            line_of(&stand_in, x, y, high, room);
            line.stand_for(&stand_in);
            // Longer words than there is room for would stand in its middle.
            let own = line.say(text, &Before::None, rolls);
            let stands = line.frame().size;
            line.setFrameSize(NSSize::new(stands.width.max(own + 8.), stands.height));
            // What it fades over ends where the words' room does.
            line.end_in(room + 14.);
            line.setToolTip(stand_in.toolTip().as_deref());
        }
    }
    fn passage(&self, text: &str, ink: &NSColor, x: f64, y: f64, w: f64, t: &Tokens) -> (Retained<NSTextField>, f64) {
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), self.sheet.mtm());
        label.setFont(Some(&NSFont::systemFontOfSize(t.typography.body.into())));
        label.setTextColor(Some(ink));
        label.setSelectable(false);
        // A label keeps two points clear on either side of its words.
        label.setPreferredMaxLayoutWidth(w + 4.);
        let high = label.fittingSize().height.ceil();
        label.setFrame(at(x - 2., y, w + 4., high));
        (label, high)
    }
    /// What they saw, with what they drew: smaller where it would be cut off,
    /// unless what is said scrolls anyway.
    fn seen(&self, seen: &Seen, x: f64, y: f64, t: &Tokens) -> Option<Retained<Plain>> {
        let mtm = self.sheet.mtm();
        let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&seen.picture.to_string_lossy()))?;
        let room = self.most - TOP - self.foot.as_ref().map_or(FOOT, |foot| foot.high) - y - UNDER;
        let high = if room < LOW { SEEN.height } else { room.min(SEEN.height) };
        let wide = (high * seen.ratio).min(SEEN.width);
        let size = NSSize::new(wide.round(), (wide / seen.ratio).round());
        let holder = Plain::new(NSRect::new(NSPoint::new(x, y), size), mtm);
        round(&holder, ROUND - PAD);
        let view = NSImageView::imageViewWithImage(&image, mtm);
        view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        view.setFrame(holder.bounds());
        holder.addSubview(&view);
        holder.addSubview(&inked(&seen.ink, size, 1.5, mtm));
        let press = Press::new(&self.sheet, holder.bounds(), 0, sel!(picture:), "What they saw");
        press.setToolTip(Some(ns_string!("Show in Review Link")));
        // It lights up under the pointer.
        let under = ground(holder.bounds(), 0., mtm);
        *press.ivars().under.borrow_mut() = Some((under.clone(), native_color(if t.scheme == pm_design::Scheme::Dark { 0xffffff } else { 0 })));
        press.show();
        holder.addSubview(&under);
        holder.addSubview(&press);
        Some(holder)
    }
    /// What they say, which scrolls where there is more of it than room.
    fn say(&self, t: &Tokens) -> Page {
        let mtm = self.sheet.mtm();
        let (card, right) = (&self.card, self.wide - INSET - PAD);
        let left = INSET + PAD + if card.lead == Lead::None || !card.ticks.is_empty() { 0. } else { FACE + 10. };
        let label = NSColor::labelColor();
        let all = Plain::new(at(0., 0., self.wide, 1.), mtm);
        let (mut y, mut first) = (2., None);
        if !card.text.is_empty() {
            let (text, high) = self.passage(&card.text, &label, left, y, right - left, t);
            all.addSubview(&text);
            first = Some(text);
            y += high + UNDER;
        }
        if let Some(picture) = card.seen.as_ref().and_then(|seen| self.seen(seen, left, y - 2., t)) {
            all.addSubview(&picture);
            y += picture.frame().size.height + UNDER - 2.;
        }
        for (person, text) in &card.replies {
            let face = crate::avatar::view(std::slice::from_ref(person), SMALL, mtm);
            let from = left + SMALL + GAP;
            let (text, high) = self.passage(text, &label, from, y + 2., right - from, t);
            face.setFrameOrigin(NSPoint::new(left, y));
            all.addSubview(&face);
            all.addSubview(&text);
            y += (high + 2.).max(SMALL) + UNDER - 2.;
        }
        for (n, (text, on)) in card.ticks.iter().enumerate() {
            let tick = unsafe { NSButton::checkboxWithTitle_target_action(ns_string!(""), Some(&self.sheet), Some(sel!(tick:)), mtm) };
            tick.setState(if *on { NSControlStateValueOn } else { NSControlStateValueOff });
            tick.setAccessibilityLabel(Some(&NSString::from_str(text)));
            tick.setTag(n as isize);
            tick.sizeToFit();
            let own = tick.frame().size;
            let from = left + own.width + 6.;
            // A line each, for as many of them as can be.
            let words = words(&text.replace('\n', " "), t.typography.body.into(), regular(), &label, mtm);
            line_of(&words, from, y, 24., right - from);
            tick.setFrameOrigin(NSPoint::new(left, y + ((24. - own.height) / 2.).round()));
            all.addSubview(&tick);
            all.addSubview(&words);
            y += 24.;
        }
        if !card.ticks.is_empty() {
            y += UNDER;
        }
        let high = y.round();
        all.setFrameSize(NSSize::new(self.wide, high));
        let list = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), at(0., 0., self.wide, high));
        list.setDrawsBackground(false);
        list.setAutohidesScrollers(true);
        list.setScrollerStyle(NSScrollerStyle::Overlay);
        list.setVerticalScrollElasticity(NSScrollElasticity::None);
        list.setDocumentView(Some(&all));
        let clip = list.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(&self.sheet, sel!(scrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip));
        }
        let holder = Plain::new(at(0., TOP, self.wide, high), mtm);
        holder.setClipsToBounds(true);
        holder.addSubview(&list);
        self.sheet.ivars().scroll.replace(Some(list));
        Page { all: holder, text: first, high }
    }
    /// What came of it, and what can be done.
    fn stand_on(&mut self, t: &Tokens) -> Page {
        let mtm = self.sheet.mtm();
        self.toggle = None;
        let foot = self.card.foot.clone();
        let (left, right) = (INSET + PAD, self.wide - INSET - PAD);
        let all = Plain::new(at(0., 0., self.wide, 1.), mtm);
        let body = f64::from(t.typography.body);
        let quiet = native_color(t.colors.muted);
        let mut y = 0.;
        if !foot.says.is_empty() {
            // It isn't the client who says this.
            let line = filled_box(mtm, at(left, y, right - left, 1.), &native_color_alpha(t.colors.text, 0.1));
            all.addSubview(&line);
            y += UNDER;
            let lead = left + FACE + 10.;
            let sign = mark("sparkles", MARK, 0, mtm);
            sign.setContentTintColor(Some(&quiet));
            sign.setFrame(at(left + (FACE - MARK) / 2., y + 1., MARK, MARK));
            all.addSubview(&sign);
            let (text, high) = self.passage(&foot.says, &NSColor::labelColor(), lead, y, right - lead, t);
            all.addSubview(&text);
            y += high;
            for change in &foot.changes {
                let (text, high) = self.passage(change, &quiet, lead, y + 4., right - lead, t);
                all.addSubview(&text);
                y += high + 4.;
            }
            y += UNDER;
        }
        if let Some(after) = foot.after {
            let toggle = SegmentedControl::new(mtm, NSControlSize::Regular, 2);
            toggle.setLabel_forSegment(ns_string!("Before"), 0);
            toggle.setLabel_forSegment(ns_string!("After"), 1);
            unsafe {
                toggle.setTarget(Some(&self.sheet));
                toggle.setAction(Some(sel!(side:)));
            }
            toggle.setSelectedSegment(after.into());
            toggle.sizeToFit();
            let own = toggle.frame().size;
            toggle.setFrameOrigin(NSPoint::new(((self.wide - own.width) / 2.).floor(), y + ((TURN - own.height) / 2.).round() - 6.));
            all.addSubview(&toggle);
            self.toggle = Some(toggle);
            y += TURN;
        }
        let buttons: Vec<_> = foot.buttons.iter().enumerate().map(|(n, button)| self.button(n, button, t)).collect();
        let room = self.wide - 2. * INSET - GAP * (buttons.len() as f64 - 1.);
        // In a small viewer they are smaller, before their words are cut.
        for size in [NSControlSize::ExtraLarge, NSControlSize::Large, NSControlSize::Regular] {
            buttons.iter().for_each(|button| button.setControlSize(size));
            if buttons.iter().zip(&foot.buttons).map(|(button, says)| room_of(button, says)).sum::<f64>() <= room {
                break;
            }
        }
        let tall = buttons.first().map_or(0., |button| button.fittingSize().height);
        if let Some(works) = &foot.works {
            let spinner = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm), NSRect::ZERO);
            spinner.setStyle(NSProgressIndicatorStyle::Spinning);
            spinner.setControlSize(NSControlSize::Small);
            spinner.sizeToFit();
            let own = spinner.frame().size;
            spinner.setFrameOrigin(NSPoint::new(left + ((FACE - own.width) / 2.).round(), y + ((tall - own.height) / 2.).round()));
            unsafe { spinner.startAnimation(None) };
            all.addSubview(&spinner);
            let mut end = self.wide - INSET;
            for button in buttons.iter().rev() {
                let own = button.fittingSize().width.ceil();
                button.setFrame(at(end - own, y, own, tall));
                all.addSubview(button);
                end -= own + GAP;
            }
            let said = words(works, body, regular(), &quiet, mtm);
            let from = left + FACE + 10.;
            line_of(&said, from, y, tall, end - from);
            all.addSubview(&said);
        } else if !buttons.is_empty() {
            // As wide as their words need, and what is left over shared.
            let count = buttons.len() as f64;
            let own: Vec<f64> = buttons.iter().zip(&foot.buttons).map(|(button, says)| room_of(button, says)).collect();
            let spare = (room - own.iter().sum::<f64>()) / count;
            let even = own.iter().all(|one| *one <= room / count) && buttons.len() < 3;
            let mut x = INSET;
            for ((button, own), says) in buttons.iter().zip(own).zip(&foot.buttons) {
                let wide = if even { room / count } else { own + spare };
                button.setFrame(at(x.round(), y, (x + wide).round() - x.round(), tall));
                self.others(button, says);
                all.addSubview(button);
                x += wide + GAP;
            }
        }
        y += if buttons.is_empty() { INSET - 4. } else { tall + INSET };
        all.setFrameSize(NSSize::new(self.wide, y));
        Page { all, text: None, high: y }
    }
    /// The panel's large button.
    fn button(&self, n: usize, says: &Button, t: &Tokens) -> Retained<NSButton> {
        let mtm = self.sheet.mtm();
        let button = unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str(&says.title), Some(&self.sheet), Some(sel!(press:)), mtm) };
        button.setBorderShape(NSControlBorderShape::Capsule);
        let weight = unsafe { if says.leads { NSFontWeightSemibold } else { NSFontWeightMedium } };
        button.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), weight)));
        button.setTag(n as isize);
        if says.leads {
            button.setBezelColor(Some(&native_color(t.colors.accent)));
        }
        if !says.others.is_empty() {
            button.setImage(mark("chevron.down", 9., 0, mtm).image().as_deref());
            button.setImagePosition(NSCellImagePosition::ImageTrailing);
        }
        button
    }
    /// Its end drops a menu, where there is something else it can be.
    fn others(&self, button: &NSButton, says: &Button) {
        if says.others.is_empty() {
            return;
        }
        let mtm = self.sheet.mtm();
        let menu = NSMenu::new(mtm);
        for (n, other) in says.others.iter().enumerate() {
            let item = NSMenuItem::new(mtm);
            item.setTitle(&NSString::from_str(other));
            item.setTag(n as isize);
            unsafe {
                item.setTarget(Some(&self.sheet));
                item.setAction(Some(sel!(other:)));
            }
            menu.addItem(&item);
        }
        // For a secondary click, and for whoever doesn't see the arrow.
        unsafe { button.setMenu(Some(&menu)) };
        let own = button.frame().size;
        const END: f64 = 34.;
        let press = NSButton::initWithFrame(NSButton::alloc(mtm), at(own.width - END, 0., END, own.height));
        press.setTitle(ns_string!(""));
        press.setBordered(false);
        press.setTransparent(true);
        press.setAccessibilityLabel(Some(ns_string!("Fix with Another Agent")));
        unsafe {
            press.setMenu(Some(&menu));
            press.setTarget(Some(&self.sheet));
            press.setAction(Some(sel!(others:)));
            // It drops as the button goes down, as any menu.
            press.sendActionOn(NSEventMask::LeftMouseDown);
        }
        button.addSubview(&press);
    }
    /// Has everything stand where it does now.
    fn stand(&mut self) {
        let (wide, tall) = (self.wide, f64::from(self.tall.get()));
        let grown = f64::from(self.grown.get());
        let way = grown.clamp(0., 1.);
        let (w, h) = (wide * between(SPOUT[0], 1., grown), tall * between(SPOUT[1], 1., grown));
        let radius = ((ROUND + INSET) * between(0.6, 1., way)).min(w.min(h) / 2.);
        let left = (wide - w) / 2.;
        let stands = at(MARGIN + left, MARGIN, w, h);
        self.sheet.ivars().stands.set(stands);
        self.glass.setFrame(stands);
        self.glass.setCornerRadius(radius);
        let room = tall.max(f64::from(self.tall.target[0])) + MARGIN;
        self.clip.setFrame(at(0., MARGIN, wide + 2. * MARGIN, room));
        let inside = at(MARGIN + left, 0., w, h);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.cut.setFrame(inside);
        self.cut.setCornerRadius(radius);
        CATransaction::commit();
        self.fill.setFrame(inside);
        if self.all.frame().size.width != wide || self.all.bounds().size.height < room {
            self.all.setFrameSize(NSSize::new(wide, room));
        }
        self.all.setFrameOrigin(NSPoint::new(MARGIN + left, 0.));
        if let Some(layer) = self.all.layer() {
            let scale = w / wide;
            layer.setTransform(CATransform3D::new_scale(scale, scale, 1.));
        }
        // The foot goes along with the edge, and what is said ends over it.
        let said = self.said_high();
        let edge = tall - self.foot_high();
        let foot = if self.fresh { edge.max(TOP + said) } else { edge };
        if let Some(page) = &self.foot {
            page.all.setFrameOrigin(NSPoint::new(0., foot));
        }
        if let Some(page) = &self.said {
            let high = (foot - TOP).max(0.);
            page.all.setFrameSize(NSSize::new(wide, high));
            if let Some(scroll) = &*self.sheet.ivars().scroll.borrow() {
                let shown = high.min(page.high.max(1.));
                if scroll.frame().size.height != shown {
                    scroll.setFrameSize(NSSize::new(wide, shown));
                    scroll.setHasVerticalScroller(page.high > said);
                    crate::glass_bar::fade_end(scroll, false);
                }
                // Which end is which it can only tell once it is on screen.
                if page.high > said {
                    soft_ends(scroll, 20.);
                }
            }
        }
    }
    /// For checks: the names of its buttons, and a press of one.
    pub fn pressed(&self, name: &str) -> Vec<String> {
        fn all(view: &NSView, into: &mut Vec<Retained<NSButton>>) {
            for view in view.subviews().iter().filter(|view| !view.isHidden()) {
                if let Ok(button) = view.clone().downcast::<NSButton>() {
                    into.push(button);
                } else {
                    all(&view, into);
                }
            }
        }
        let mut buttons = vec![];
        all(&self.all, &mut buttons);
        let named = |button: &NSButton| button.toolTip().unwrap_or_else(|| button.title()).to_string();
        if let Some(button) = buttons.iter().find(|button| named(button) == name) {
            unsafe { button.performClick(None) };
        }
        buttons.iter().map(|button| named(button)).collect()
    }
}
impl Render for NoteCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dt = self.clock.tick(std::time::Instant::now()).min(1. / 30.);
        self.turns.retain_mut(|turn| {
            let goes_on = turn.way.step(dt);
            turn.stand();
            if !goes_on {
                turn.old.removeFromSuperview();
            }
            goes_on
        });
        if [self.tall.step(dt), self.grown.step(dt), self.there.step(dt), !self.turns.is_empty()].contains(&true) {
            window.request_animation_frame();
        } else {
            self.clock.rest();
            self.fresh = false;
            if self.there.target[0] == 0. && std::mem::take(&mut self.shown) {
                cx.emit(Act::Gone);
            }
        }
        self.stand();
        let (slot, there) = (self.slot.clone(), self.there());
        let high = self.tall.get().max(self.tall.target[0]).round() + 2. * MARGIN as f32;
        div().w(px((self.wide + 2. * MARGIN) as f32)).h(px(high)).child(
            canvas(|_, _, _| (), move |painted, _, window, _| {
                slot.stage_alpha(there.into());
                match crate::slot_stage::place(painted, window.content_mask(), window) {
                    crate::slot_stage::Place::Window { bounds, clip, fade } => slot.stage_with_scroll_fade(bounds, clip, fade),
                    crate::slot_stage::Place::Region { id, bounds, clip } => slot.stage_in_region(id, bounds, clip),
                }
            }).size_full(),
        )
    }
}
