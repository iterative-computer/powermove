//! Mine | Review Link, in the viewer's header: the system's own switch, and
//! beside it, while the link is looked at, which of its videos that is. The
//! switch stays where it is; the video's name comes out beside it, and is as
//! wide as its words while they roll over into another's.
use super::{super::morph::{becomes, between, ease}, *};
use crate::{appkit::gpui_view, rolling::{Lead as Before, Rolling}};
use gpui::{Context, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _, Window, canvas, div, px};
use gpui_macos::native_control::NativeControlSlot;
use objc2::AnyThread as _;
use pm_design::motion::{Clock, POINT_PRECISION, Spring};

/// Between the switch and the name.
const GAP: f64 = 4.;
/// Before the name's words, and from them to its arrow.
const EDGE: f64 = 9.;
const ARROW: f64 = 10.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turned {
    /// To the link (true), or back.
    Theirs(bool),
    /// To another video, by its place in the rows.
    To(usize),
}
/// One line of the menu: a client's name over their videos, or a video.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Client(String),
    Video { title: String, open: u32, looked_at: bool },
}

struct State {
    sender: async_channel::Sender<Turned>,
    rows: RefCell<Vec<Row>>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNoteSwitch"]
    #[ivars = State]
    struct Holder;
    impl Holder {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(side:))]
        fn side(&self, sender: &NSSegmentedControl) {
            let _ = self.ivars().sender.try_send(Turned::Theirs(sender.selectedSegment() == 1));
        }
        #[unsafe(method(which:))]
        fn which(&self, sender: &NSControl) {
            let menu = self.menu_of();
            let foot = if sender.isFlipped() { sender.bounds().size.height + 6. } else { -6. };
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0., foot), Some(sender));
        }
        #[unsafe(method(video:))]
        fn video(&self, sender: &NSMenuItem) {
            let _ = self.ivars().sender.try_send(Turned::To(sender.tag() as usize));
        }
    }
    unsafe impl NSObjectProtocol for Holder {}
);
impl Holder {
    fn menu_of(&self) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        for (n, row) in self.ivars().rows.borrow().iter().enumerate() {
            match row {
                Row::Client(name) => menu.addItem(&NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(name), mtm)),
                Row::Video { title, open, looked_at } => {
                    let item = NSMenuItem::new(mtm);
                    item.setTitle(&NSString::from_str(title));
                    item.setTag(n as isize);
                    item.setState(if *looked_at { NSControlStateValueOn } else { NSControlStateValueOff });
                    // How many comments wait there.
                    if *open > 0 {
                        item.setBadge(Some(&NSMenuItemBadge::initWithCount(NSMenuItemBadge::alloc(), *open as isize)));
                    }
                    unsafe {
                        item.setTarget(Some(self));
                        item.setAction(Some(sel!(video:)));
                    }
                    menu.addItem(&item);
                }
            }
        }
        menu
    }
}

pub struct NoteSwitch {
    holder: Retained<Holder>,
    control: Retained<SegmentedControl>,
    which: Retained<NSButton>,
    words: Rolling,
    arrow: Retained<NSImageView>,
    slot: Rc<NativeControlSlot>,
    name: String,
    most: f32,
    short: bool,
    look: Option<(f64, u32)>,
    still: bool,
    /// How wide the name is, and how much of it is there.
    wide: Animated,
    there: Animated,
    clock: Clock,
}
impl EventEmitter<Turned> for NoteSwitch {}
impl NoteSwitch {
    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let gpui = gpui_view(window).expect("a macOS window");
        let (sender, turned) = async_channel::bounded(8);
        let state = State { sender, rows: RefCell::default() };
        let holder: Retained<Holder> = unsafe { msg_send![super(Holder::alloc(mtm).set_ivars(state)), initWithFrame: NSRect::ZERO] };
        let control = SegmentedControl::new(mtm, NSControlSize::Regular, 2);
        control.setLabel_forSegment(ns_string!("Mine"), 0);
        control.setLabel_forSegment(ns_string!("Review Link"), 1);
        control.setAccessibilityLabel(Some(ns_string!("Whose Edit")));
        control.setSelectedSegment(0);
        control.sizeToFit();
        let which = NSButton::initWithFrame(NSButton::alloc(mtm), NSRect::ZERO);
        which.setTitle(ns_string!(""));
        which.setBezelStyle(NSBezelStyle::Toolbar);
        which.setShowsBorderOnlyWhileMouseInside(true);
        which.setHidden(true);
        unsafe {
            control.setTarget(Some(&holder));
            control.setAction(Some(sel!(side:)));
            which.setTarget(Some(&holder));
            which.setAction(Some(sel!(which:)));
            which.sendActionOn(NSEventMask::LeftMouseDown);
        }
        let words = Rolling::new(13., unsafe { NSFontWeightMedium }, &NSColor::labelColor(), mtm);
        let arrow = mark("chevron.down", 8., 0, mtm);
        arrow.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
        which.addSubview(&words);
        which.addSubview(&arrow);
        holder.addSubview(&control);
        holder.addSubview(&which);
        let as_view: Retained<NSView> = Retained::into_super(holder.clone());
        let slot = Rc::new(NativeControlSlot::new(&gpui, as_view));
        cx.spawn(async move |this, cx| {
            while let Ok(to) = turned.recv().await {
                if this.update(cx, |_, cx| cx.emit(to)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            holder, control, which, words, arrow, slot, name: String::new(), most: 0., short: false, look: None, still: false,
            wide: Animated::new([0.], Spring::SNAP, POINT_PRECISION), there: Animated::unit(0.), clock: Clock::default(),
        }
    }
    /// How far the name reaches past the switch. It has its place before it
    /// is there, so that turning moves nothing.
    pub fn name_wide(&self) -> f32 {
        self.wide.get() + GAP as f32
    }
    pub fn wide(&self) -> f32 {
        self.control.frame().size.width as f32 + self.name_wide()
    }
    /// `short` where there is little room; the name takes `most` of it.
    pub fn show(&mut self, theirs: bool, name: &str, rows: Vec<Row>, short: bool, most: f32, t: &Tokens) {
        self.still = t.accessibility.reduce_motion;
        let body = f64::from(t.typography.body);
        if self.look.replace((body, t.colors.text)) != Some((body, t.colors.text)) {
            self.words.look(body, unsafe { NSFontWeightMedium }, &native_color(t.colors.text));
            self.name.clear();
        }
        if self.short != short {
            self.short = short;
            self.control.setLabel_forSegment(if short { ns_string!("Link") } else { ns_string!("Review Link") }, 1);
            self.control.sizeToFit();
        }
        if self.control.selectedSegment() != isize::from(theirs) {
            self.control.setSelectedSegment(theirs.into());
        }
        let several = rows.iter().filter(|row| matches!(row, Row::Video { .. })).count() > 1;
        self.arrow.setHidden(!several);
        self.which.setEnabled(several);
        let there = if theirs { 1. } else { 0. };
        if self.there.target[0] != there {
            self.there.to(there, if self.still { Spring::SNAP } else { becomes(theirs) });
        }
        if *self.holder.ivars().rows.borrow() != rows {
            self.holder.ivars().rows.replace(rows);
        }
        if self.name != name || self.most != most {
            let rolls = !self.name.is_empty() && self.there.get() > 0.5 && !self.still;
            self.name = name.to_owned();
            self.most = most;
            let long = self.words.say(name, &Before::None, rolls);
            let wide = (2. * EDGE + long + if several { ARROW + 4. } else { 0. }).min(f64::from(most).max(48.)) as f32;
            if rolls {
                self.wide.to(wide, Spring::perceptual(crate::rolling::TAKES, 0.12));
            } else {
                self.wide.snap([wide]);
            }
            self.which.setAccessibilityLabel(Some(&NSString::from_str(name)));
        }
    }
    fn stand(&self) -> f64 {
        let own = self.control.frame().size;
        let (wide, there) = (f64::from(self.wide.get()), f64::from(self.there.get()));
        self.which.setHidden(there <= 0.001);
        self.which.setAlphaValue(ease(there, 0.1, 0.8));
        // It comes out from under the switch.
        let x = own.width + GAP * there - between(12., 0., there);
        self.which.setFrame(at(x, 0., wide, own.height));
        self.words.setFrame(at(EDGE, 0., (wide + 200.).max(0.), own.height));
        // They fade out only past where they end at rest.
        self.words.end_in(wide - if self.arrow.isHidden() { -8. } else { ARROW - 2. });
        self.arrow.setFrame(at(wide - EDGE - ARROW + 2., (own.height - ARROW) / 2., ARROW, ARROW));
        own.width + GAP + wide
    }
}
impl Render for NoteSwitch {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let dt = self.clock.tick(std::time::Instant::now()).min(1. / 30.);
        if [self.wide.step(dt), self.there.step(dt)].contains(&true) {
            window.request_animation_frame();
        } else {
            self.clock.rest();
        }
        let wide = self.stand();
        let slot = self.slot.clone();
        div().w(px(wide as f32)).h(px(self.control.frame().size.height as f32)).child(
            canvas(|_, _, _| (), move |painted, _, window, _| match crate::slot_stage::place(painted, window.content_mask(), window) {
                crate::slot_stage::Place::Window { bounds, clip, fade } => slot.stage_with_scroll_fade(bounds, clip, fade),
                crate::slot_stage::Place::Region { id, bounds, clip } => slot.stage_in_region(id, bounds, clip),
            }).size_full(),
        )
    }
}
