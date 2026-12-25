//! What a push sends or a pull brings, hung from the titlebar's button: whose
//! it is, the picture before and after, and what changed by layer. Picking a
//! change moves both pictures to where it shows. Built as the model picker is.
//!
//! The panel opens at once with what is known; pictures fill in as they are
//! drawn ([`Host::show_versions`] again with the next [`Spec`]).
use super::{
    agent_chooser::{Shape, mark, rule, surface, tile},
    floating::Floating,
    *,
};
use crate::{
    appkit::{native_color, native_color_alpha, retrack_pointer},
    avatar::Person,
    native_control::SegmentedControl,
};
use objc2::{AnyThread as _, Message as _};
use objc2_foundation::NSData;

/// A drawn frame, a PNG.
#[derive(Clone)]
pub struct Picture(pub std::sync::Arc<Vec<u8>>);
impl Picture {
    /// Width over height, as its header says it.
    pub fn ratio(&self) -> Option<f64> {
        let side = |at: usize| Some(f64::from(u32::from_be_bytes(self.0.get(at..at + 4)?.try_into().ok()?)));
        Some(side(16)? / side(20).filter(|h| *h > 0.)?)
    }
}
impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Picture({} bytes)", self.0.len())
    }
}

/// One side: what it is, and the frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub caption: String,
    /// `None` while it is drawn, and when it can't be.
    pub picture: Option<Picture>,
    /// Why there is no picture.
    pub missing: Option<String>,
    /// Round what the change is of, in parts of the frame's width and height.
    pub outline: Option<[[f64; 2]; 4]>,
    /// For a sound: how loud it is along the stretch the panel shows, 0–1.
    pub wave: Option<Vec<f32>>,
    /// From where to where what changed runs, in parts of that stretch.
    pub runs: Option<[f64; 2]>,
}

/// What changed on one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub icon: String,
    pub name: String,
    pub detail: String,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    /// The colour of whoever made them: what they changed is marked in it.
    pub ink: Option<u32>,
    /// Said where there are more people than one.
    pub heading: Option<String>,
    pub rows: Vec<Row>,
}

/// One of the project's branches, in the list of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Branch {
    pub name: String,
    /// Who worked on it last and when, and how it stands against Main.
    pub about: String,
    /// How much of it isn't in Main.
    pub aside: String,
    /// The one this Mac is on.
    pub current: bool,
    pub picture: Option<Picture>,
}

/// How the pictures stand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Look {
    /// Side by side, the list under them.
    #[default]
    Pair,
    /// One over the other, a line between them that is dragged; the list
    /// stands beside.
    Wipe,
    /// One at a time from edge to edge, the list its caption.
    Caption,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub look: Look,
    /// Whose changes they are, and that and what in a line.
    pub people: Vec<Person>,
    pub title: String,
    /// When.
    pub aside: String,
    /// One when there is nothing to compare.
    pub sides: Vec<Side>,
    /// Width over height of the composition's frame.
    pub ratio: f64,
    /// Under the pictures: when what changed runs. Kept while any change of
    /// the list is one of time, so picking another moves nothing.
    pub times: bool,
    pub groups: Vec<Group>,
    /// The change the pictures show, counted through all groups.
    pub lit: Option<usize>,
    /// Beside the button, where there is something to say.
    pub note: String,
    pub button: Option<String>,
    /// The project's branches: the panel hangs from the branch's name then,
    /// with all of them in a list and the `at`th beside it.
    pub branches: Vec<Branch>,
    pub at: usize,
    /// What else can be done with that one.
    pub other: Option<String>,
}
impl Spec {
    /// The command the panel speaks by.
    fn command(&self) -> &'static str {
        if self.branches.is_empty() { "sync.panel" } else { "sync.branches" }
    }
    fn rows(&self) -> usize {
        self.groups.iter().map(|group| group.rows.len()).sum()
    }
    /// The colour of whoever made the change shown.
    fn ink(&self) -> Option<u32> {
        let mut left = self.lit?;
        let group = self.groups.iter().find(|group| {
            let here = left < group.rows.len();
            left -= if here { 0 } else { group.rows.len() };
            here
        });
        group?.ink
    }
    fn ratio(&self) -> f64 {
        if self.ratio > 0. { self.ratio.clamp(0.4, 2.4) } else { 16. / 9. }
    }
    /// The change `by` steps from the one shown.
    fn step(&self, by: isize) -> Option<usize> {
        let last = self.rows().checked_sub(1)? as isize;
        let next = self.lit.map_or(0, |lit| (lit as isize + by).clamp(0, last));
        (self.lit != Some(next as usize)).then_some(next as usize)
    }
}

/// The open panel.
pub(super) struct Versions {
    floating: Floating,
    view: Retained<View>,
}
pub(super) struct ViewState {
    spec: RefCell<Spec>,
    /// How much of the picture is the one before, from its left: 0 to 1.
    before: Cell<f64>,
    over: RefCell<Option<Retained<Compare>>>,
    switch: RefCell<Option<Retained<SegmentedControl>>>,
    floating: RefCell<Option<Floating>>,
    /// The pictures it showed when it was last laid out, by their side.
    drawn: RefCell<Vec<Picture>>,
    sides: RefCell<Vec<Side>>,
    sender: async_channel::Sender<Command>,
}
impl ViewState {
    fn new(spec: Spec, sender: async_channel::Sender<Command>) -> Rc<Self> {
        let before = if spec.look == Look::Wipe { 0.5 } else { 0. };
        Rc::new(Self {
            spec: RefCell::new(spec),
            before: Cell::new(before),
            over: RefCell::default(),
            switch: RefCell::default(),
            floating: RefCell::default(),
            drawn: RefCell::default(),
            sides: RefCell::default(),
            sender,
        })
    }
    fn send(&self, action: &str, at: usize) {
        let args = vec![serde_json::json!(action), serde_json::json!(at)];
        let command = Command { name: self.spec.borrow().command().into(), args, token: None };
        if !crate::synthetic_click::refuses(&command) {
            let _ = self.sender.try_send(command);
        }
    }
    /// What stood where `side` stands now.
    fn last(&self, side: &Side) -> Option<Picture> {
        self.sides.borrow().iter().find(|last| last.caption == side.caption)?.picture.clone()
    }
    /// Shows `part` of the picture as it was before.
    fn compare(&self, part: f64) {
        self.before.set(part.clamp(0., 1.));
        if let Some(over) = self.over.borrow().as_ref() {
            over.lay();
        }
        if let Some(switch) = self.switch.borrow().as_ref() {
            switch.setSelectedSegment(isize::from(part < 0.5));
        }
    }
}

impl Versions {
    /// Whether `event` was sent to the panel.
    pub(super) fn owns(&self, event: &NSEvent) -> bool {
        self.floating.owns(event)
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsView"]
    #[ivars = Rc<ViewState>]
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
            let state = self.ivars();
            let (look, before) = (state.spec.borrow().look, state.before.get());
            let by = match (chord(event).as_str(), look) {
                ("up", _) => -1,
                ("down", _) => 1,
                ("left", Look::Wipe) => return state.compare(before - 0.1),
                ("right", Look::Wipe) => return state.compare(before + 0.1),
                ("left", Look::Caption) => return state.compare(1.),
                ("right", Look::Caption) => return state.compare(0.),
                ("space", Look::Caption) => return state.compare(1. - before),
                ("escape", _) => {
                    let open = state.floating.borrow().clone();
                    return open.iter().for_each(Floating::close);
                }
                _ => return,
            };
            let (at, branches) = (state.spec.borrow().at, state.spec.borrow().branches.len());
            if branches > 0 {
                let next = at.saturating_add_signed(by).min(branches - 1);
                return if next == at {} else { state.send("pick", next) };
            }
            let next = state.spec.borrow().step(by);
            if let Some(next) = next {
                state.send("look", next);
            }
        }
        #[unsafe(method(look:))]
        fn look(&self, sender: &NSControl) {
            self.ivars().send("look", sender.tag() as usize);
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSControl) {
            self.ivars().send("pick", sender.tag() as usize);
        }
        #[unsafe(method(other:))]
        fn other(&self, _: &NSControl) {
            self.ivars().send("other", 0);
        }
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            // Only the branches have a menu.
            let row = self.subviews().iter().find_map(|view| {
                let button = view.downcast::<NSButton>().ok()?;
                let frame = button.frame();
                let inside = at.y >= frame.origin.y && at.y < frame.origin.y + frame.size.height;
                (inside && button.action() == Some(sel!(pick:))).then(|| button.tag())
            });
            if let Some(row) = row {
                self.ivars().send("menu", row as usize);
            }
        }
        #[unsafe(method(newBranch:))]
        fn new_branch(&self, _: &NSControl) {
            self.ivars().send("new", 0);
        }
        #[unsafe(method(go:))]
        fn go(&self, _: &NSControl) {
            self.ivars().send("go", 0);
        }
        #[unsafe(method(side:))]
        fn side(&self, sender: &NSSegmentedControl) {
            self.ivars().compare(if sender.selectedSegment() == 0 { 1. } else { 0. });
        }
    }
    unsafe impl NSObjectProtocol for View {}
);
impl View {
    fn new(state: Rc<ViewState>, size: NSSize, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::ZERO, size);
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: frame] }
    }
}

fn at(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.), h))
}
/// `view` centred in the band `y..y+height`.
fn place(view: &NSView, x: f64, y: f64, height: f64, width: f64) {
    let h = view.fittingSize().height.ceil();
    view.setFrame(at(x, y + ((height - h) / 2.).floor(), width, h));
}
/// `words` in the band `y..y+height`, faded out where they are longer.
fn line_of(words: &NSTextField, x: f64, y: f64, height: f64, width: f64) {
    let cut = wide(words) > width + 0.5;
    words.setLineBreakMode(NSLineBreakMode::ByClipping);
    place(words, x, y, height, width);
    crate::glass_bar::fade_end(words, cut);
}
fn wide(view: &NSView) -> f64 {
    view.fittingSize().width.ceil()
}
fn image(picture: &Picture) -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&picture.0))
}

/// What lies over a side's tile.
enum Over {
    /// Round what changed, over a picture that fills `0` of the tile.
    Outline(NSRect, [[f64; 2]; 4]),
    Wave(Vec<f32>),
}
pub(super) struct OverState {
    over: Over,
    ink: u32,
    radius: f64,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsOver"]
    #[ivars = OverState]
    struct OverView;
    impl OverView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            let OverState { over, ink, radius } = self.ivars();
            match over {
                Over::Outline(picture, corners) => {
                    let path = outline(*picture, corners, *radius);
                    // Seen on a picture of the same colour too.
                    let dark = pm_design::color::contrast(*ink, 0xffffff) > pm_design::color::contrast(*ink, 0);
                    let round = if dark { native_color_alpha(0xffffff, 0.7) } else { native_color_alpha(0, 0.4) };
                    for (width, colour) in [(4., round), (2., native_color(*ink))] {
                        path.setLineWidth(width);
                        colour.setStroke();
                        path.stroke();
                    }
                }
                Over::Wave(levels) => {
                    native_color(*ink).setFill();
                    for bar in bars(levels, self.bounds().size) {
                        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, bar.size.width / 2., bar.size.width / 2.).fill();
                    }
                }
            }
        }
    }
    unsafe impl NSObjectProtocol for OverView {}
);
impl OverView {
    fn new(over: Over, ink: u32, radius: f64, frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let state = OverState { over, ink, radius };
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: frame] };
        view.setClipsToBounds(true);
        view.setAccessibilityElement(false);
        view
    }
}
/// The line round `corners` of `picture`. What reaches past the frame on
/// every side is outlined along the frame's own edge.
fn outline(picture: NSRect, corners: &[[f64; 2]; 4], radius: f64) -> Retained<NSBezierPath> {
    let (lo, hi) = corners.iter().fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), [x, y]| {
        ([lo[0].min(*x), lo[1].min(*y)], [hi[0].max(*x), hi[1].max(*y)])
    });
    let near = 0.01;
    if lo.iter().all(|v| *v <= near) && hi.iter().all(|v| *v >= 1. - near) {
        let inner = at(picture.origin.x + 1., picture.origin.y + 1., picture.size.width - 2., picture.size.height - 2.);
        return NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inner, radius - 1., radius - 1.);
    }
    let path = NSBezierPath::bezierPath();
    path.setLineJoinStyle(NSLineJoinStyle::Round);
    for (n, [x, y]) in corners.iter().enumerate() {
        let to = NSPoint::new(picture.origin.x + x * picture.size.width, picture.origin.y + y * picture.size.height);
        if n == 0 { path.moveToPoint(to) } else { path.lineToPoint(to) }
    }
    path.closePath();
    path
}
/// A sound's levels as bars along `size`, a line where it is silent.
fn bars(levels: &[f32], size: NSSize) -> Vec<NSRect> {
    let step = size.width / levels.len().max(1) as f64;
    let width = (step * 0.6).max(1.);
    let bar = |(n, level): (usize, &f32)| {
        let height = (f64::from(level.clamp(0., 1.)) * size.height * 0.8).max(width);
        at(n as f64 * step + (step - width) / 2., (size.height - height) / 2., width, height)
    };
    levels.iter().enumerate().map(bar).collect()
}

pub(super) struct CompareState {
    state: std::rc::Weak<ViewState>,
    /// What was before, over what is after; cut at the line.
    before: Retained<NSView>,
    line: Retained<NSView>,
}
define_class!(
    /// Two pictures in one place: the line between them follows the pointer
    /// ([`Look::Wipe`]), or a press shows the one before ([`Look::Caption`]).
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsCompare"]
    #[ivars = CompareState]
    pub(super) struct Compare;
    impl Compare {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, at: NSPoint) -> *mut NSView {
            let inside = self.mouse_inRect(at, self.frame());
            if inside { self as *const Self as *mut NSView } else { std::ptr::null_mut() }
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.press(event, true);
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.press(event, true);
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.press(event, false);
        }
        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            let look = self.ivars().state.upgrade().map(|state| state.spec.borrow().look);
            if look == Some(Look::Wipe) {
                self.addCursorRect_cursor(self.bounds(), &NSCursor::resizeLeftRightCursor());
            }
        }
    }
    unsafe impl NSObjectProtocol for Compare {}
);
impl Compare {
    fn new(state: &Rc<ViewState>, frame: NSRect, before: &NSView, after: &NSView, t: &Tokens) -> Retained<Self> {
        let mtm = before.mtm();
        let (w, h) = (frame.size.width, frame.size.height);
        let cut = Plain::new(at(0., 0., w, h), mtm);
        cut.addSubview(before);
        let line = Plain::new(at(0., 0., LINE, h), mtm);
        let white = |frame: NSRect, radius| tile(frame, 0xffffff, radius, mtm);
        let grip = f64::from(t.metrics.hit);
        line.setClipsToBounds(false);
        line.addSubview(&white(at(0., 0., LINE, h), 0.));
        line.addSubview(&white(at((LINE - GRIP) / 2., (h - grip) / 2., GRIP, grip), GRIP / 2.));
        line.setShadow(Some(&*{
            let shadow = NSShadow::new();
            shadow.setShadowColor(Some(&native_color_alpha(0, 0.45)));
            shadow.setShadowBlurRadius(3.);
            shadow
        }));
        let ivars = CompareState {
            state: Rc::downgrade(state),
            before: Retained::into_super(cut),
            line: Retained::into_super(line),
        };
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(ivars)), initWithFrame: frame] };
        view.setClipsToBounds(true);
        view.addSubview(after);
        view.addSubview(&view.ivars().before);
        view.addSubview(&view.ivars().line);
        view
    }
    fn lay(&self) {
        let CompareState { state, before, line } = self.ivars();
        let Some(state) = state.upgrade() else { return };
        let (size, part) = (self.bounds().size, state.before.get());
        let x = (size.width * part).round();
        before.setFrame(at(0., 0., x, size.height));
        line.setFrame(at(x - LINE / 2., 0., LINE, size.height));
        line.setHidden(state.spec.borrow().look != Look::Wipe);
    }
    fn press(&self, event: &NSEvent, down: bool) {
        let Some(state) = self.ivars().state.upgrade() else { return };
        let look = state.spec.borrow().look;
        match look {
            Look::Wipe if down => {
                let x = self.convertPoint_fromView(event.locationInWindow(), None).x;
                state.compare(x / self.bounds().size.width.max(1.));
            }
            Look::Caption => state.compare(if down { 1. } else { 0. }),
            _ => {}
        }
    }
}
/// The line between two pictures, and what of it is taken hold of.
const LINE: f64 = 2.;
const GRIP: f64 = 6.;
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsPlain"]
    struct Plain;
    impl Plain {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
    unsafe impl NSObjectProtocol for Plain {}
);
impl Plain {
    fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(())), initWithFrame: frame] };
        view.setClipsToBounds(true);
        view
    }
}

/// A press that shows it is one: `under` lies beneath the words it is for, and
/// takes a colour under the pointer and a stronger one while it is held.
pub(super) struct RowState {
    under: Retained<NSBox>,
    rest: Option<u32>,
    over: u32,
    held: u32,
}
define_class!(
    #[unsafe(super(NSButton))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsRow"]
    #[ivars = RowState]
    pub(super) struct RowPress;
    impl RowPress {
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            retrack_pointer(self, NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways);
            unsafe { let _: () = msg_send![super(self), updateTrackingAreas]; }
            // Laid out again, or scrolled, under a pointer that stays.
            let inside = self.window().is_some_and(|window| {
                let at = self.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
                self.mouse_inRect(at, self.visibleRect())
            });
            self.show(if inside { Some(self.ivars().over) } else { None });
        }
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.show(Some(self.ivars().over));
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.show(None);
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.show(Some(self.ivars().held));
            // Returns once the button is let go.
            unsafe { let _: () = msg_send![super(self), mouseDown: event]; }
            self.show(None);
        }
    }
    unsafe impl NSObjectProtocol for RowPress {}
);
impl RowPress {
    fn show(&self, colour: Option<u32>) {
        let RowState { under, rest, .. } = self.ivars();
        let colour = rest.or(colour);
        under.setHidden(colour.is_none());
        if let Some(colour) = colour {
            under.setFillColor(&native_color(colour));
        }
    }
}

/// One card's content is laid out from its top left, `w` wide.
struct Card<'a> {
    view: &'a View,
    spec: &'a Spec,
    t: &'a Tokens,
    s: Shape,
    x: f64,
    w: f64,
    mtm: MainThreadMarker,
}
impl Card<'_> {
    fn left(&self) -> f64 {
        self.x + self.s.inset
    }
    fn inner(&self) -> f64 {
        self.w - 2. * self.s.inset
    }
    fn caption(&self, words: &str, ink: u32) -> Retained<NSTextField> {
        let label = popup_label(words, self.t.text(pm_design::Text::Caption).size, ink, self.mtm);
        label.setAccessibilityElement(true);
        label
    }
    fn rule(&self, y: f64) -> f64 {
        self.view.addSubview(&rule(at(self.x, y, self.w, self.s.line), self.t, self.mtm));
        y + self.s.line
    }
    /// Who and what, in a line from `y`; where it ends.
    fn heading(&self, y: f64) -> f64 {
        let (t, s, spec) = (self.t, &self.s, self.spec);
        let (mut x, mut right) = (self.left(), self.left() + self.inner());
        if !spec.people.is_empty() {
            let side = f64::from(t.metrics.hit);
            let faces = crate::avatar::view(&spec.people, side, self.mtm);
            let w = faces.frame().size.width;
            faces.setFrame(at(x, y + ((s.search - side) / 2.).floor(), w, side));
            self.view.addSubview(&faces);
            x += w + s.gap;
        }
        if !spec.aside.is_empty() {
            let aside = self.caption(&spec.aside, t.colors.muted);
            let w = wide(&aside);
            line_of(&aside, right - w, y, s.search, w);
            self.view.addSubview(&aside);
            right -= w + s.pad;
        }
        let title = popup_label(&spec.title, t.typography.body, t.colors.text, self.mtm);
        title.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightSemibold })));
        title.setAccessibilityElement(true);
        line_of(&title, x, y, s.search, right - x);
        self.view.addSubview(&title);
        y + s.search
    }
    /// The hairline inside a picture's edge: pure black or white, so it reads
    /// as its edge and not as a frame.
    fn edge(&self, size: NSSize, radius: f64) -> Retained<NSBox> {
        let edge = tile(at(0., 0., size.width, size.height), 0, radius, self.mtm);
        let dark = pm_design::color::contrast(self.t.colors.floating, 0xffffff) > pm_design::color::contrast(self.t.colors.floating, 0);
        edge.setFillColor(&NSColor::clearColor());
        edge.setBorderWidth(1.);
        edge.setBorderColor(&native_color_alpha(if dark { 0xffffff } else { 0 }, 0.1));
        edge
    }
    /// What `side` shows, filling `size`.
    fn picture(&self, side: &Side, size: NSSize, radius: f64) -> Retained<NSView> {
        let (t, mtm, ratio) = (self.t, self.mtm, self.spec.ratio());
        let (w, h) = (size.width, size.height);
        let ink = self.spec.ink().unwrap_or(t.colors.accent);
        let all = Plain::new(at(0., 0., w, h), mtm);
        all.addSubview(&tile(at(0., 0., w, h), t.colors.fill, radius, mtm));
        if let Some(levels) = &side.wave {
            let inside = self.s.pad;
            all.addSubview(&OverView::new(Over::Wave(levels.clone()), ink, radius, at(inside, 0., w - 2. * inside, h), mtm));
        } else if let Some(image) = side.picture.as_ref().and_then(image) {
            let across = (h * ratio).min(w);
            let down = across / ratio;
            let frame = at((w - across) / 2., ((h - down) / 2.).max(0.), across, down.min(h));
            let shown = NSImageView::imageViewWithImage(&image, mtm);
            shown.setImageScaling(NSImageScaling::ScaleAxesIndependently);
            shown.setFrame(frame);
            shown.setWantsLayer(true);
            if let Some(layer) = shown.layer().filter(|_| across + 1. >= w) {
                layer.setMasksToBounds(true);
                layer.setCornerRadius(radius);
            }
            shown.setAccessibilityElement(false);
            // One that wasn't there a moment ago comes up over what was.
            let state = self.view.ivars();
            let drawn = state.drawn.borrow().clone();
            if !side.picture.iter().all(|new| drawn.contains(new)) {
                if let Some(old) = state.last(side).as_ref().and_then(self::image) {
                    let under = NSImageView::imageViewWithImage(&old, mtm);
                    under.setImageScaling(NSImageScaling::ScaleAxesIndependently);
                    under.setFrame(frame);
                    under.setWantsLayer(true);
                    if let Some(layer) = under.layer().filter(|_| across + 1. >= w) {
                        layer.setMasksToBounds(true);
                        layer.setCornerRadius(radius);
                    }
                    under.setAccessibilityElement(false);
                    all.addSubview(&under);
                }
                if let Some(layer) = shown.layer() {
                    use objc2_quartz_core::{CABasicAnimation, CAMediaTiming};
                    let fade = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
                    unsafe { fade.setFromValue(Some(&NSNumber::new_f32(0.))) };
                    fade.setDuration(t.motion.exit);
                    layer.addAnimation_forKey(&fade, Some(&NSString::from_str("fade")));
                }
            }
            all.addSubview(&shown);
            if let Some(corners) = side.outline {
                all.addSubview(&OverView::new(Over::Outline(frame, corners), ink, radius, at(0., 0., w, h), mtm));
            }
        } else if let Some(why) = &side.missing {
            let label = NSTextField::wrappingLabelWithString(&NSString::from_str(why), mtm);
            label.setFont(Some(&NSFont::systemFontOfSize(t.text(pm_design::Text::Caption).size.into())));
            label.setTextColor(Some(&native_color(t.colors.muted)));
            label.setAlignment(NSTextAlignment::Center);
            label.setPreferredMaxLayoutWidth(w - 2. * self.s.inset);
            place(&label, self.s.inset, 0., h, w - 2. * self.s.inset);
            all.addSubview(&label);
        }
        if radius > 0. {
            all.addSubview(&self.edge(size, radius));
        }
        all.setAccessibilityElement(true);
        all.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
        let said = side.missing.as_ref().map_or(side.caption.clone(), |why| format!("{}: {why}", side.caption));
        all.setAccessibilityLabel(Some(&NSString::from_str(&said)));
        Retained::into_super(all)
    }
    /// When what changed runs, `w` wide from `x`, `y`.
    fn runs(&self, runs: Option<[f64; 2]>, ink: u32, x: f64, y: f64, w: f64) {
        let (h, corner) = (self.s.pad / 2., self.s.pad / 4.);
        if let Some([start, end]) = runs {
            self.view.addSubview(&tile(at(x, y, w, h), self.t.colors.fill_strong, corner, self.mtm));
            let bar = at(x + start * w, y, ((end - start) * w).max(corner * 2.), h);
            self.view.addSubview(&tile(bar, ink, corner, self.mtm));
        }
    }
    /// A word on a picture's top corner.
    fn tag(&self, words: &str, on: &NSView, right: bool) {
        let (t, s) = (self.t, &self.s);
        let label = popup_label(words, t.text(pm_design::Text::Caption).size, t.colors.text, self.mtm);
        let (w, h) = (wide(&label) + 2. * s.gap, f64::from(t.metrics.hit) - s.lane);
        let x = if right { on.frame().size.width - w - s.gap } else { s.gap };
        on.addSubview(&tile(at(x, s.gap, w, h), t.colors.floating, t.radius.xs.into(), self.mtm));
        place(&label, x + s.gap, s.gap, h, w - 2. * s.gap);
        on.addSubview(&label);
    }
    /// Both pictures in one place.
    fn compare(&self, frame: NSRect, radius: f64) {
        let [before, after] = [0, 1].map(|n| self.picture(&self.spec.sides[n], frame.size, radius));
        if self.spec.look == Look::Wipe {
            self.tag(&self.spec.sides[0].caption, &before, false);
            self.tag(&self.spec.sides[1].caption, &after, true);
        }
        let state = self.view.ivars();
        let over = Compare::new(state, frame, &before, &after, self.t);
        self.view.addSubview(&over);
        over.lay();
        *state.over.borrow_mut() = Some(over);
    }
    /// What changed, by layer, `most` rows of it at once; where it ends.
    fn list(&self, y: f64, most: f64, kept: Option<NSPoint>) -> f64 {
        let (spec, t, s, state) = (self.spec, self.t, &self.s, self.view.ivars());
        let headings = spec.groups.iter().filter(|group| group.heading.is_some()).count() as f64;
        let all = spec.rows() as f64 * s.row + headings * s.heading + 2. * s.lane;
        // Half a row shows that there is more.
        let shown = if all > most * s.row { (most - 0.5).floor() * s.row + s.row / 2. } else { all };
        let list = View::new(state.clone(), NSSize::new(self.w, all), self.mtm);
        let (mut at_y, mut frames) = (s.lane, vec![]);
        for group in &spec.groups {
            if let Some(heading) = &group.heading {
                let label = self.caption(heading, t.colors.muted);
                line_of(&label, s.inset, at_y, s.heading, self.inner());
                list.addSubview(&label);
                at_y += s.heading;
            }
            for row in &group.rows {
                self.row(&list, row, frames.len(), at_y);
                frames.push(at(s.lane, at_y, self.w - 2. * s.lane, s.row));
                at_y += s.row;
            }
        }
        let lit = spec.lit.and_then(|lit| frames.get(lit).copied());
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(self.mtm), at(self.x, y, self.w, shown));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(all > shown);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&list));
        self.view.addSubview(&scroll);
        if let Some(kept) = kept {
            list.scrollPoint(kept);
        }
        if let Some(lit) = lit {
            list.scrollRectToVisible(lit);
        }
        y + shown
    }
    fn row(&self, list: &View, row: &Row, index: usize, y: f64) {
        let (t, s) = (self.t, &self.s);
        let whole = at(s.lane, y, self.w - 2. * s.lane, s.row);
        let under = self.under(list, whole);
        let icon = mark(&row.icon, s.mark, t.colors.secondary, self.mtm);
        icon.setFrame(at(s.inset, y + ((s.row - s.mark) / 2.).floor(), s.mark, s.mark));
        list.addSubview(&icon);
        let text = s.inset + s.mark + s.gap;
        let room = self.w - s.inset - text;
        let detail = popup_label(&row.detail, t.typography.body, t.colors.muted, self.mtm);
        let name = popup_label(&row.name, t.typography.body, t.colors.text, self.mtm);
        // Either gives way to the other only past half the row.
        let name_w = wide(&name).min((room - wide(&detail) - s.pad).max(room / 2.));
        let detail_w = wide(&detail).min(room - name_w - s.pad);
        line_of(&name, text, y, s.row, name_w);
        line_of(&detail, text + room - detail_w, y, s.row, detail_w);
        list.addSubview(&name);
        list.addSubview(&detail);
        let says = format!("{}, {}", row.name, row.detail);
        let press = self.press((list, under), whole, index, sel!(look:), self.spec.lit == Some(index), &says);
        list.addSubview(&press);
    }
    /// All branches, the picked one lit, and a row that makes another; where
    /// it ends.
    fn branches(&self, y: f64, kept: Option<NSPoint>) -> f64 {
        let (t, s, spec, mtm) = (self.t, &self.s, self.spec, self.mtm);
        let row = s.search + s.heading;
        let all = spec.branches.len() as f64 * row + 2. * s.lane;
        let shown = if all > s.most { (s.most / row - 0.5).floor() * row + row / 2. } else { all };
        let list = View::new(self.view.ivars().clone(), NSSize::new(self.w, all), mtm);
        for (n, branch) in spec.branches.iter().enumerate() {
            let y = s.lane + n as f64 * row;
            let whole = at(s.lane, y, self.w - 2. * s.lane, row);
            let under = self.under(&list, whole);
            let high = row - 2. * s.gap - s.list_gap;
            let wide_one = (high * 16. / 9.).round();
            let radius = f64::from(t.radius.nested(t.metrics.inner_radius, t.space.sm));
            let side = Side { picture: branch.picture.clone(), caption: branch.name.clone(), ..Side::default() };
            let frame = self.picture(&side, NSSize::new(wide_one, high), radius);
            frame.setFrame(at(s.inset, y + (row - high) / 2., wide_one, high));
            frame.setAccessibilityElement(false);
            list.addSubview(&frame);
            let x = s.inset + wide_one + s.pad;
            let end = self.w - s.inset - if branch.current { s.mark + s.gap } else { 0. };
            let name = popup_label(&branch.name, t.typography.body, t.colors.text, mtm);
            let about = popup_label(&branch.about, t.text(pm_design::Text::Caption).size, t.colors.muted, mtm);
            let half = (row / 2. - s.gap).floor();
            let aside = popup_label(&branch.aside, t.text(pm_design::Text::Caption).size, t.colors.secondary, mtm);
            let w = if branch.aside.is_empty() { 0. } else { wide(&aside) };
            line_of(&aside, end - w, y + s.gap, half, w);
            list.addSubview(&aside);
            line_of(&name, x, y + s.gap, half, end - x - if w > 0. { w + s.pad } else { 0. });
            line_of(&about, x, y + s.gap + half, half, end - x);
            list.addSubview(&name);
            list.addSubview(&about);
            if branch.current {
                let tick = mark("checkmark", s.mark, t.colors.text, mtm);
                tick.setFrame(at(end + s.gap, y + ((row - s.mark) / 2.).floor(), s.mark, s.mark));
                list.addSubview(&tick);
            }
            let here = if branch.current { ", open" } else { "" };
            let says = format!("{}{here}, {}", branch.name, branch.about);
            list.addSubview(&self.press((&list, under), whole, n, sel!(pick:), n == spec.at, &says));
        }
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), at(self.x, y, self.w, shown));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(all > shown);
        scroll.setAutohidesScrollers(true);
        scroll.setDocumentView(Some(&list));
        self.view.addSubview(&scroll);
        if let Some(kept) = kept {
            list.scrollPoint(kept);
        }
        list.scrollRectToVisible(at(0., s.lane + spec.at as f64 * row, self.w, row));
        let y = self.rule(y + shown) + s.lane;
        let whole = at(self.x + s.lane, y, self.w - 2. * s.lane, s.row);
        let under = self.under(self.view, whole);
        let plus = mark("plus", s.mark, t.colors.secondary, mtm);
        plus.setFrame(at(self.left(), y + ((s.row - s.mark) / 2.).floor(), s.mark, s.mark));
        self.view.addSubview(&plus);
        let words = popup_label("New Branch…", t.typography.body, t.colors.text, mtm);
        line_of(&words, self.left() + s.mark + s.gap, y, s.row, self.inner() - s.mark - s.gap);
        self.view.addSubview(&words);
        self.view.addSubview(&self.press((self.view, under), whole, 0, sel!(newBranch:), false, "New Branch…"));
        y + s.row + s.lane
    }
    /// The ground of a row in `frame`: put in before its words.
    fn under(&self, on: &View, frame: NSRect) -> Retained<NSBox> {
        let frame = at(frame.origin.x, frame.origin.y + self.s.list_gap / 2., frame.size.width, frame.size.height - self.s.list_gap);
        let under = tile(frame, self.t.colors.hover, self.t.metrics.inner_radius.into(), self.mtm);
        under.setHidden(true);
        on.addSubview(&under);
        under
    }
    /// A press anywhere in `frame`, drawn by `under`; `lit` for the one shown.
    fn press(
        &self,
        (on, under): (&View, Retained<NSBox>),
        frame: NSRect,
        tag: usize,
        action: objc2::runtime::Sel,
        lit: bool,
        says: &str,
    ) -> Retained<RowPress> {
        let c = &self.t.colors;
        let state = RowState { under, rest: lit.then_some(c.fill_strong), over: c.hover, held: c.fill_strong };
        let press: Retained<RowPress> =
            unsafe { msg_send![super(RowPress::alloc(self.mtm).set_ivars(state)), initWithFrame: frame] };
        // What it takes the pointer in: AppKit counts a view's surroundings as
        // visible too unless it clips.
        press.setClipsToBounds(true);
        press.show(None);
        press.setTitle(&NSString::from_str(""));
        unsafe {
            press.setTarget(Some(on));
            press.setAction(Some(action));
        }
        press.setAccessibilitySelected(lit);
        press.setTag(tag as isize);
        press.setBordered(false);
        press.setTransparent(true);
        press.setAccessibilityLabel(Some(&NSString::from_str(says)));
        press
    }
    /// What to do about it, and what there is to say first; where it ends.
    fn foot(&self, y: f64) -> f64 {
        let (t, s, spec) = (self.t, &self.s, self.spec);
        let switches = spec.look == Look::Caption && spec.sides.len() > 1;
        if spec.button.is_none() && spec.other.is_none() && spec.note.is_empty() && !switches {
            return y;
        }
        let y = self.rule(y);
        let height = s.control + 2. * s.gap;
        let (mut left, mut right) = (self.left(), self.left() + self.inner());
        if switches {
            let switch = SegmentedControl::new(self.mtm, NSControlSize::Regular, 2);
            for (n, side) in spec.sides.iter().take(2).enumerate() {
                switch.setLabel_forSegment(&NSString::from_str(&side.caption), n as isize);
            }
            unsafe {
                switch.setTarget(Some(self.view));
                switch.setAction(Some(sel!(side:)));
            }
            switch.setSelectedSegment(isize::from(self.view.ivars().before.get() < 0.5));
            let w = wide(&switch);
            place(&switch, left, y, height, w);
            self.view.addSubview(&switch);
            *self.view.ivars().switch.borrow_mut() = Some(switch);
            left += w + s.pad;
        }
        if let Some(title) = &spec.button {
            let button = unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str(title),
                    Some(self.view),
                    Some(sel!(go:)),
                    self.mtm,
                )
            };
            button.setBezelColor(Some(&native_color(t.colors.accent)));
            button.setKeyEquivalent(&NSString::from_str("\r"));
            button.setFont(Some(&NSFont::systemFontOfSize(t.typography.body.into())));
            let w = wide(&button).max(s.control * 2.5);
            place(&button, right - w, y, height, w);
            self.view.addSubview(&button);
            right -= w + s.pad;
        }
        if let Some(title) = &spec.other {
            let title = NSString::from_str(title);
            let button =
                unsafe { NSButton::buttonWithTitle_target_action(&title, Some(self.view), Some(sel!(other:)), self.mtm) };
            button.setFont(Some(&NSFont::systemFontOfSize(t.typography.body.into())));
            let w = wide(&button).max(s.control * 2.5);
            place(&button, right - w, y, height, w);
            self.view.addSubview(&button);
            right -= w + s.pad;
        }
        if !spec.note.is_empty() {
            let note = self.caption(&spec.note, t.colors.muted);
            line_of(&note, left, y, height, right - left);
            self.view.addSubview(&note);
        }
        y + height
    }
}
/// A tall frame's place is a little taller than wide, and it stands in its
/// middle.
fn high(w: f64, ratio: f64, most: f64) -> f64 {
    (w / ratio).min(most).round()
}

/// Everything in the panel; its size with room for the cards' shadows.
fn build(view: &View, t: &Tokens) -> NSSize {
    let mtm = view.mtm();
    let state = view.ivars();
    let spec = state.spec.borrow().clone();
    // A picked row stays where it was pressed.
    let kept = view.subviews().iter().find_map(|old| {
        Some(old.downcast::<NSScrollView>().ok()?.contentView().bounds().origin)
    });
    for old in view.subviews().to_vec() {
        old.removeFromSuperview();
    }
    *state.over.borrow_mut() = None;
    *state.switch.borrow_mut() = None;
    let list = f64::from(t.metrics.chooser_list);
    let card = |x, w| Card { view, spec: &spec, t, s: Shape::new(t), x, w, mtm };
    let Shape { shadow, gutter, pad, gap, radius, heading, .. } = Shape::new(t);
    // The cards' grounds are put in first and take their size last.
    let ground = |x, w| {
        let ground = surface(at(x, shadow, w, 0.), t, &Shape::new(t), mtm);
        view.addSubview(&ground);
        move |bottom: f64| ground.setFrame(at(x, shadow, w, bottom - shadow))
    };
    let ratio = spec.ratio();
    let ink = spec.ink().unwrap_or(t.colors.accent);
    let nested = |by: f32| f64::from(t.radius.nested(radius as f32, by));
    let two = spec.sides.len() > 1;
    let (width, bottom) = match spec.look {
        _ if !spec.branches.is_empty() => {
            let l = card(shadow, list);
            let done = ground(l.x, l.w);
            done(l.branches(shadow, kept));
            let mut lowest = view.subviews().iter().map(|v| v.frame()).map(|f| f.origin.y + f.size.height).fold(0., f64::max);
            let c = card(l.x + l.w + gutter, list * 1.6);
            let done = ground(c.x, c.w);
            let mut y = c.rule(c.heading(shadow)) + pad;
            let w = c.w - 2. * pad;
            let h = high(w, ratio, list);
            if let Some(side) = spec.sides.first() {
                let shown = c.picture(side, NSSize::new(w, h), nested(t.space.md));
                shown.setFrame(at(c.x + pad, y, w, h));
                view.addSubview(&shown);
            }
            y += h + pad;
            if spec.rows() > 0 {
                y = c.list(c.rule(y), 4.5, None);
            }
            y = c.foot(y);
            done(y);
            lowest = lowest.max(y);
            (c.x + c.w - shadow, lowest)
        }
        _ if !two => {
            let c = card(shadow, list + pad * 2.);
            let done = ground(c.x, c.w);
            let mut y = c.heading(shadow);
            if let Some(side) = spec.sides.first() {
                y = c.rule(y) + pad;
                let w = c.w - 2. * pad;
                let h = high(w, ratio, w);
                let shown = c.picture(side, NSSize::new(w, h), nested(t.space.md));
                shown.setFrame(at(c.x + pad, y, w, h));
                view.addSubview(&shown);
                y += h + pad;
            }
            y = c.foot(y);
            done(y);
            (c.w, y)
        }
        Look::Pair => {
            let c = card(shadow, list * 2. + pad * 3.);
            let done = ground(c.x, c.w);
            let mut y = c.rule(c.heading(shadow));
            let w = ((c.w - 3. * pad) / 2.).floor();
            let h = high(w, ratio, w * 1.1);
            for (n, side) in spec.sides.iter().take(2).enumerate() {
                let x = c.x + pad + n as f64 * (w + pad);
                let caption = c.caption(&side.caption, t.colors.muted);
                line_of(&caption, x, y + gap / 2., heading, w);
                view.addSubview(&caption);
                let shown = c.picture(side, NSSize::new(w, h), nested(t.space.md));
                shown.setFrame(at(x, y + gap / 2. + heading, w, h));
                view.addSubview(&shown);
                if spec.times {
                    c.runs(side.runs, ink, x, y + gap / 2. + heading + h + gap, w);
                }
            }
            y += gap / 2. + heading + h + pad + if spec.times { gap } else { 0. };
            if spec.rows() > 0 {
                y = c.list(c.rule(y), 6.5, kept);
            }
            y = c.foot(y);
            done(y);
            (c.w, y)
        }
        Look::Wipe => {
            // What changed on its own card, as tall as it needs; the change
            // picked on the one beside it.
            let changes = (spec.rows() > 0).then(|| card(shadow, list - f64::from(t.metrics.chooser_rail)));
            let x = changes.as_ref().map_or(shadow, |c| c.x + c.w + gutter);
            let c = card(x, list * 2.);
            let beside = changes.map(|l| (ground(l.x, l.w), l));
            let done = ground(c.x, c.w);
            let mut y = c.rule(c.heading(shadow)) + pad;
            let w = c.w - 2. * pad;
            let h = high(w, ratio, list * 1.2);
            c.compare(at(c.x + pad, y, w, h), nested(t.space.md));
            y += h + pad;
            if spec.times {
                let small = gap / 2. + pad / 2.;
                c.runs(spec.sides[0].runs, t.colors.faint, c.x + pad, y, w);
                c.runs(spec.sides[1].runs, ink, c.x + pad, y + small, w);
                y += small + pad / 2. + pad;
            }
            y = c.foot(y);
            done(y);
            if let Some((done, l)) = beside {
                let rows = ((y - shadow) / l.s.row).floor();
                done(l.list(shadow, rows, kept));
            }
            (c.x + c.w - shadow, y)
        }
        Look::Caption => {
            let c = card(shadow, list * 2. - pad * 2.);
            let done = ground(c.x, c.w);
            // From edge to edge, under the card's own corners.
            let h = high(c.w, ratio, list * 1.1);
            let line = c.s.line;
            let clip = Plain::new(at(c.x + line, shadow + line, c.w - 2. * line, h), mtm);
            clip.setWantsLayer(true);
            if let Some(layer) = clip.layer() {
                layer.setMasksToBounds(true);
                layer.setCornerRadius(radius - line);
                use objc2_quartz_core::CACornerMask;
                layer.setMaskedCorners(CACornerMask::LayerMinXMinYCorner | CACornerMask::LayerMaxXMinYCorner);
            }
            c.compare(clip.frame(), 0.);
            if let Some(over) = state.over.borrow().as_ref() {
                clip.addSubview(over);
                over.setFrameOrigin(NSPoint::ZERO);
            }
            view.addSubview(&clip);
            let mut y = c.rule(shadow + line + h);
            if spec.times {
                c.runs(spec.sides[1].runs, ink, c.left(), y + pad, c.inner());
                y += pad + gap / 2.;
            }
            y = c.heading(y);
            if spec.rows() > 0 {
                y = c.list(y - gap / 2., 4.5, kept);
            }
            y = c.foot(y);
            done(y);
            (c.w, y)
        }
    };
    let small = spec.branches.iter().filter_map(|branch| branch.picture.clone());
    *state.drawn.borrow_mut() = spec.sides.iter().filter_map(|side| side.picture.clone()).chain(small).collect();
    *state.sides.borrow_mut() = spec.sides.clone();
    NSSize::new(width + 2. * shadow, bottom + shadow)
}

/// Clicks the panel's button in each look as `computer_use_panel` does, then
/// as a person: what the first found, and how many commands each sent.
pub fn click_versions_button(mtm: MainThreadMarker) -> Vec<(crate::synthetic_click::Clicked, [usize; 2])> {
    let sides = ["Now", "After"].map(|caption| Side { caption: caption.into(), ..Side::default() });
    let looks = [Look::Pair, Look::Wipe, Look::Caption].map(|look| {
        let (sender, sent) = async_channel::unbounded();
        let (title, button) = ("ana made changes".into(), Some("Pull into Main".into()));
        let state = ViewState::new(Spec { look, title, button, sides: sides.to_vec(), ..Spec::default() }, sender);
        let view = View::new(state, NSSize::new(1., 1.), mtm);
        let size = build(&view, crate::scale());
        view.setFrameSize(size);
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(-20000., -20000.), size),
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                true,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(&view));
        let button = view.subviews().iter().find_map(|v| v.downcast::<NSButton>().ok().filter(|b| b.action() == Some(sel!(go:)))).expect("the button");
        let at = button.frame();
        let (x, y) = (at.origin.x + at.size.width / 2., at.origin.y + at.size.height / 2.);
        let clicked = crate::synthetic_click::click(&window, x, y);
        let agents = std::iter::from_fn(|| sent.try_recv().ok()).count();
        unsafe { button.performClick(None) };
        let persons = std::iter::from_fn(|| sent.try_recv().ok()).count();
        window.setContentView(None);
        window.close();
        (clicked, [agents, persons])
    });
    looks.into()
}

impl Host {
    /// Where the titlebar's button stands, in screen points.
    fn sync_button(&self) -> Option<NSRect> {
        fn find(view: &NSView, title: &str, inside: bool) -> Option<Retained<NSView>> {
            let inside = inside || view.class().name().to_string_lossy() == "NSToolbarView";
            let found = view.downcast_ref::<NSButton>().filter(|b| inside && b.title().to_string() == title);
            if found.is_some() && !view.isHiddenOrHasHiddenAncestor() {
                return Some(view.retain());
            }
            view.subviews().iter().find_map(|view| find(&view, title, inside))
        }
        let frame = unsafe { self.content.superview() }?;
        let button = find(&frame, &self.sync.as_ref()?.title, false)?;
        Some(self.window.convertRectToScreen(button.convertRect_toView(button.bounds(), None)))
    }
    /// Where the branch's name stands beside the project's.
    fn branch_button(&self) -> Option<NSRect> {
        fn find(view: &NSView) -> Option<Retained<NSView>> {
            let found = view.identifier().is_some_and(|id| id.to_string() == "shell.toolbar.branch");
            if found { Some(view.retain()) } else { view.subviews().iter().find_map(|view| find(&view)) }
        }
        let button = find(&self.tabs)?;
        Some(self.window.convertRectToScreen(button.convertRect_toView(button.bounds(), None)))
    }
    /// Opens the panel under the titlebar's button, or shows `spec` in the
    /// one that is open. One of branches hangs from the branch's name.
    pub fn show_versions(&mut self, spec: Spec) {
        let mtm = self.window.mtm();
        if self.versions.as_ref().is_some_and(|open| open.view.ivars().spec.borrow().command() != spec.command()) {
            self.close_versions();
        }
        if let Some(open) = self.versions.as_ref().filter(|open| open.floating.is_open()) {
            if *open.view.ivars().spec.borrow() == spec {
                return;
            }
            *open.view.ivars().spec.borrow_mut() = spec;
            let size = build(&open.view, &self.tokens);
            open.view.setFrameSize(size);
            open.floating.fit(size);
            return;
        }
        // Off the window's end while its button is in the toolbar's overflow.
        let button = if spec.branches.is_empty() { self.sync_button() } else { self.branch_button() };
        let from = button.unwrap_or_else(|| {
            let frame = self.window.frame();
            let bar = frame.size.height - self.window.contentLayoutRect().size.height;
            NSRect::new(NSPoint::new(frame.origin.x + frame.size.width, frame.origin.y + frame.size.height - bar), NSSize::ZERO)
        });
        let state = ViewState::new(spec, self.sender.clone());
        let view = View::new(state.clone(), NSSize::new(1., 1.), mtm);
        let size = build(&view, &self.tokens);
        view.setFrameSize(size);
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityPopoverRole }));
        let said = if state.spec.borrow().branches.is_empty() { "Versions" } else { "Branches" };
        view.setAccessibilityLabel(Some(&NSString::from_str(said)));
        let weak = Rc::downgrade(&state);
        let floating = Floating::new(&self.window, said, from, &self.tokens, move || {
            if let Some(state) = weak.upgrade() {
                *state.floating.borrow_mut() = None;
                state.send("closed", 0);
            }
        });
        *state.floating.borrow_mut() = Some(floating.clone());
        floating.show(&view);
        self.versions = Some(Versions { floating, view });
    }
    /// Draws what is open again: somebody's photo came.
    pub fn draw_versions_again(&self) {
        if let Some(open) = self.versions.as_ref().filter(|open| open.floating.is_open()) {
            build(&open.view, &self.tokens);
        }
    }
    pub fn versions_open(&self) -> bool {
        self.versions.as_ref().is_some_and(|open| open.floating.is_open())
    }
    pub fn close_versions(&mut self) {
        if let Some(open) = self.versions.take() {
            open.floating.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> Row {
        Row { icon: "film".into(), name: name.into(), detail: "Trimmed".into() }
    }
    #[test]
    fn the_arrows_step_through_both_peoples_changes_and_stop_at_the_ends() {
        let mut spec = Spec {
            groups: vec![
                Group { heading: Some("Ana".into()), rows: vec![row("Title"), row("Pier")], ink: Some(1) },
                Group { heading: Some("You".into()), rows: vec![row("Cranes")], ink: Some(2) },
            ],
            ..Spec::default()
        };
        assert_eq!(spec.step(1), Some(0));
        spec.lit = Some(1);
        assert_eq!((spec.step(1), spec.step(-1), spec.ink()), (Some(2), Some(0), Some(1)));
        spec.lit = Some(2);
        assert_eq!(spec.ink(), Some(2), "in the colour of whoever made it");
        assert_eq!(spec.step(1), None);
        assert_eq!(Spec::default().step(1), None);
    }
    #[test]
    fn a_tall_frame_keeps_the_panel_short() {
        assert_eq!(high(320., 16. / 9., 350.), 180.);
        assert_eq!(high(320., 9. / 16., 350.), 350.);
    }
}
