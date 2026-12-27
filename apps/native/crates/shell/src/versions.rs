//! What a push sends, a pull or a merge brings, hung from the titlebar's
//! button: whose it is and the button that does it, the project before and
//! after, and what changed by layer. A change of the picture is two frames; one
//! of time or sound is the clip itself, as the timeline draws it. Built as the
//! model picker is.
//!
//! Pictures that aren't drawn yet fill in as they are ([`Host::show_versions`]
//! again with the next [`Spec`]).
use super::{
    agent_chooser::{Shape, mark, soft_ends, surface, tile},
    floating::Floating,
    *,
};
use crate::{
    appkit::{native_color, native_color_alpha, retrack_pointer},
    avatar::Person,
};
use objc2::{AnyThread as _, Message as _, runtime::Bool};
use objc2_foundation::{NSData, NSNotification, NSNotificationCenter, ns_string};
use pm_design::StripState;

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

/// A layer in one version as the timeline has it, along the stretch of time
/// both versions are shown on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strip {
    pub name: String,
    /// Its colour in the timeline.
    pub fill: u32,
    /// From where to where it runs, in parts of the stretch; it may go on past
    /// either end.
    pub runs: [f64; 2],
    /// Of a sound: how high it stands, 0 to 1, two columns to a point over what
    /// of it is shown, one after another by side. Empty while it isn't known.
    pub wave: Option<Vec<Vec<f32>>>,
    /// Where the line of its loudness stands, 0 at the foot.
    pub level: Option<f64>,
    pub muted: bool,
    /// Of a video: its frames, from where to where in the stretch.
    pub film: Vec<([f64; 2], Picture)>,
}
/// What a side shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Shown {
    /// It is still drawn.
    #[default]
    Nothing,
    /// A frame, and round what the change is of, in parts of the frame.
    Picture(Picture, Option<[[f64; 2]; 4]>),
    /// The layer in the timeline; `None` where this version doesn't have it.
    Strip(Option<Strip>),
    /// What it is, where no picture shows it.
    Words(String),
    /// Why there is nothing to show.
    Missing(String),
}
/// One side: what it is, and how it looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    /// Whose it is, where the two are two people's.
    pub people: Vec<Person>,
    pub caption: String,
    /// What the picture lacks.
    pub note: String,
    pub shown: Shown,
    /// Of two to choose from: whether it is the one kept.
    pub kept: Option<bool>,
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
    /// Said where there are more people than one.
    pub heading: Option<String>,
    /// Whose it is, that in words, and when they did the last of it.
    pub people: Vec<Person>,
    pub name: String,
    pub when: String,
    /// What all of it comes to: "6 clips, 3 titles".
    pub about: String,
    pub rows: Vec<Row>,
}

/// One of several to look at: a branch, or a version.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Said above it: the day a version is of.
    pub heading: Option<String>,
    pub name: String,
    /// Who worked on it last and when.
    pub about: String,
    /// How much of it isn't in Main, or when it was made.
    pub aside: String,
    /// The one this Mac is on.
    pub current: bool,
    pub picture: Option<Picture>,
}
/// What the panel is of, and with that the command it speaks by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Sync,
    Branches,
    History,
}
impl Kind {
    pub(super) fn command(self) -> &'static str {
        match self {
            Self::Sync => "sync.panel",
            Self::Branches => "sync.branches",
            Self::History => "sync.history",
        }
    }
    pub(super) fn said(self) -> &'static str {
        match self {
            Self::Sync => "Versions",
            Self::Branches => "Branches",
            Self::History => "Project History",
        }
    }
}

/// Which of the two buttons has to wait for a choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Waits {
    #[default]
    No,
    Button,
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    /// Whose changes they are, and that in words.
    pub people: Vec<Person>,
    pub title: String,
    /// Under it, where there is something to say.
    pub note: String,
    /// One when there is nothing to compare.
    pub sides: Vec<Side>,
    /// Width over height of the composition's frame.
    pub ratio: f64,
    pub groups: Vec<Group>,
    /// The change picked, counted through all groups.
    pub lit: Option<usize>,
    /// What it does about it, and what else can be done.
    pub button: Option<String>,
    pub other: Option<String>,
    /// What that does, in more words.
    pub other_help: String,
    /// Some of it is chosen by its pictures, and one of the two waits for that.
    pub choices: bool,
    pub waits: Waits,
    /// The other one is the one to press now.
    pub other_leads: bool,
    /// What there is to pick from, in a list beside the picked one.
    pub entries: Vec<Entry>,
    pub at: usize,
    /// The last row of that list, which is no entry.
    pub more: Option<String>,
    /// The entry whose name is being written; one past them is a new one's, in
    /// that last row.
    pub naming: Option<usize>,
    /// It hangs from the branch's name, where it was asked for.
    pub of_branch: bool,
    /// The picked entry has a menu of what else can be done with it.
    pub menu: bool,
}
impl Spec {
    pub(super) fn rows(&self) -> usize {
        self.groups.iter().map(|group| group.rows.len()).sum()
    }
    pub(super) fn ratio(&self) -> f64 {
        if self.ratio > 0. { self.ratio.clamp(0.4, 2.4) } else { 16. / 9. }
    }
    /// There is only the list so far.
    fn alone(&self) -> bool {
        !self.entries.is_empty() && self.title.is_empty()
    }
    /// The entry, or else the change, `by` steps from the one shown.
    fn step(&self, by: isize) -> Option<usize> {
        if !self.entries.is_empty() {
            let next = self.at.saturating_add_signed(by).min(self.entries.len() - 1);
            return (next != self.at).then_some(next);
        }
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
    /// What it showed when it was last laid out.
    last: RefCell<Option<Spec>>,
    /// As tall as it may get.
    most: Cell<f64>,
    floating: RefCell<Option<Floating>>,
    /// Where a name is being written: nothing is laid out again meanwhile.
    field: RefCell<Option<Retained<NSTextField>>>,
    /// Where the arrows got to, while what they picked last isn't shown yet.
    ahead: Cell<Option<usize>>,
    sender: async_channel::Sender<Command>,
}
impl ViewState {
    fn new(spec: Spec, most: f64, sender: async_channel::Sender<Command>) -> Rc<Self> {
        Rc::new(Self {
            spec: RefCell::new(spec),
            last: RefCell::default(),
            most: Cell::new(most),
            floating: RefCell::default(),
            field: RefCell::default(),
            ahead: Cell::default(),
            sender,
        })
    }
    fn send(&self, action: &str, at: usize) {
        self.say(action, at.into());
    }
    /// Picks or looks at the one `by` steps from the last one asked for.
    fn step(&self, by: isize) {
        let (action, next) = {
            let mut spec = self.spec.borrow().clone();
            let list = !spec.entries.is_empty();
            if let Some(ahead) = self.ahead.get() {
                if list { spec.at = ahead } else { spec.lit = Some(ahead) }
            }
            (if list { "pick" } else { "look" }, spec.step(by))
        };
        if let Some(next) = next {
            self.ahead.set(Some(next));
            self.send(action, next);
        }
    }
    fn say(&self, action: &str, with: serde_json::Value) {
        let args = vec![serde_json::json!(action), with];
        let command = Command { name: self.spec.borrow().kind.command().into(), args, token: None };
        if !crate::synthetic_click::refuses(&command) {
            let _ = self.sender.try_send(command);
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
            let by = match chord(event).as_str() {
                "up" => -1,
                "down" => 1,
                side @ ("left" | "right") if state.spec.borrow().sides.iter().any(|side| side.kept.is_some()) => {
                    return state.send("keep", usize::from(side == "right"));
                }
                "escape" => {
                    let open = state.floating.borrow().clone();
                    return open.iter().for_each(Floating::close);
                }
                // The button's, which the window presses.
                "enter" => {
                    if let Some(window) = self.window() {
                        window.performKeyEquivalent(event);
                    }
                    return;
                }
                _ => return,
            };
            state.step(by);
        }
        #[unsafe(method(look:))]
        fn look(&self, sender: &NSControl) {
            self.ivars().ahead.take();
            self.ivars().send("look", sender.tag() as usize);
        }
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSControl) {
            self.ivars().ahead.take();
            self.ivars().send("pick", sender.tag() as usize);
        }
        /// The second click of two on the same one.
        #[unsafe(method(open:))]
        fn open(&self, sender: &NSControl) {
            self.ivars().send("open", sender.tag() as usize);
        }
        #[unsafe(method(other:))]
        fn other(&self, _: &NSControl) {
            self.press("other");
        }
        #[unsafe(method(undecided:))]
        fn undecided(&self, _: &NSControl) {
            self.press("undecided");
        }
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            // Only what is picked from has a menu.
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
        #[unsafe(method(more:))]
        fn more(&self, _: &NSControl) {
            self.ivars().send("more", 0);
        }
        #[unsafe(method(keep:))]
        fn keep(&self, sender: &NSControl) {
            self.ivars().send("keep", sender.tag() as usize);
        }
        #[unsafe(method(go:))]
        fn go(&self, _: &NSControl) {
            self.press("go");
        }
        #[unsafe(method(scrolled:))]
        fn scrolled(&self, _: &NSNotification) {
            self.soften();
        }
    }
    unsafe impl NSObjectProtocol for View {}
    unsafe impl NSTextFieldDelegate for View {}
    unsafe impl NSControlTextEditingDelegate for View {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, field: &NSControl, _: &NSTextView, command: objc2::runtime::Sel) -> Bool {
            let state = self.ivars();
            match command.name().to_bytes() {
                b"insertNewline:" => state.say("named", field.stringValue().to_string().into()),
                b"cancelOperation:" => state.send("unnamed", 0),
                _ => return Bool::NO,
            }
            Bool::YES
        }
    }
);
impl View {
    fn new(state: Rc<ViewState>, size: NSSize, mtm: MainThreadMarker) -> Retained<Self> {
        let frame = NSRect::new(NSPoint::ZERO, size);
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: frame] }
    }
    /// One of the heading's buttons, of the entry it stands over.
    fn press(&self, action: &str) {
        let at = self.ivars().spec.borrow().at;
        self.ivars().send(action, at);
    }
    fn lists(&self) -> Vec<Retained<NSScrollView>> {
        self.subviews().iter().filter_map(|view| view.downcast::<NSScrollView>().ok()).collect()
    }
    /// Rows go out softly where there are more.
    fn soften(&self) {
        for list in self.lists() {
            soft_ends(&list, Shape::new(crate::scale()).fade);
        }
    }
}

pub(super) fn at(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.), h))
}
/// `view` centred in the band `y..y+height`.
pub(super) fn place(view: &NSView, x: f64, y: f64, height: f64, width: f64) {
    let h = view.fittingSize().height.ceil();
    view.setFrame(at(x, y + ((height - h) / 2.).floor(), width, h));
}
/// What a label keeps clear on either side of its words.
const ROUND: f64 = 2.;
/// `words` in the band `y..y+height`, their first letter at `x`, faded out
/// where they are longer than `width`, and said in full under the pointer.
pub(super) fn line_of(words: &NSTextField, x: f64, y: f64, height: f64, width: f64) {
    let cut = long(words) > width + 0.5;
    words.setLineBreakMode(NSLineBreakMode::ByClipping);
    place(words, x - ROUND, y, height, width + 2. * ROUND);
    crate::glass_bar::fade_end(words, cut);
    words.setToolTip(cut.then(|| words.stringValue()).as_deref());
}
pub(super) fn wide(view: &NSView) -> f64 {
    view.fittingSize().width.ceil()
}
/// How long a label's words are.
pub(super) fn long(words: &NSTextField) -> f64 {
    wide(words) - 2. * ROUND
}
/// The last few are kept, for one that is shown again not to be read again.
pub(super) fn image(picture: &Picture) -> Option<Retained<NSImage>> {
    thread_local!(static READ: RefCell<Vec<(Picture, Retained<NSImage>)>> = const { RefCell::new(vec![]) });
    if let Some(image) = READ.with(|read| read.borrow().iter().find(|(one, _)| one == picture).map(|(_, image)| image.clone())) {
        return Some(image);
    }
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&picture.0))?;
    READ.with(|read| {
        let mut read = read.borrow_mut();
        read.push((picture.clone(), image.clone()));
        if read.len() > 24 {
            read.remove(0);
        }
    });
    Some(image)
}

define_class!(
    /// Round what changed: four short white corners that read on any picture,
    /// and strike nothing out beside it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsMark"]
    #[ivars = [[f64; 2]; 4]]
    struct MarkView;
    impl MarkView {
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
            let size = self.bounds().size;
            let path = NSBezierPath::bezierPath();
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            path.setLineCapStyle(NSLineCapStyle::Round);
            let around = self.ivars().map(|[x, y]| [x * size.width, y * size.height]);
            for [from, corner, to] in corners_of(around).map(|corner| corner.map(|[x, y]| NSPoint::new(x, y))) {
                path.moveToPoint(from);
                path.lineToPoint(corner);
                path.lineToPoint(to);
            }
            path.setLineWidth(MARK);
            drawn(|| {
                let shadow = NSShadow::new();
                shadow.setShadowColor(Some(&native_color_alpha(0, 0.6)));
                shadow.setShadowBlurRadius(3.);
                shadow.set();
                native_color(0xffffff).setStroke();
                path.stroke();
            });
        }
    }
    unsafe impl NSObjectProtocol for MarkView {}
);
/// How thick the corners round what changed are.
pub const MARK: f64 = 1.5;
/// The four corners that stand round `corners`, in points: each from one side
/// of it, over it, to the other.
pub fn corners_of(corners: [[f64; 2]; 4]) -> [[[f64; 2]; 3]; 4] {
    short(clear_of(corners))
}
/// `corners`, in points, a little outside of what they stand round, so that the
/// line doesn't run through letters.
fn clear_of(corners: [[f64; 2]; 4]) -> [[f64; 2]; 4] {
    const BY: f64 = 6.;
    std::array::from_fn(|n| {
        let [x, y] = corners[n];
        let away = |[from_x, from_y]: [f64; 2]| {
            let (dx, dy) = (x - from_x, y - from_y);
            let long = dx.hypot(dy).max(1e-6);
            [dx / long * BY, dy / long * BY]
        };
        let (one, other) = (away(corners[(n + 3) % 4]), away(corners[(n + 1) % 4]));
        [x + one[0] + other[0], y + one[1] + other[1]]
    })
}
/// Of the lines between `corners`, what is next to each: from one side of it,
/// over it, to the other.
fn short(corners: [[f64; 2]; 4]) -> [[[f64; 2]; 3]; 4] {
    const LONG: f64 = 9.;
    std::array::from_fn(|n| {
        let [x, y] = corners[n];
        let toward = |[to_x, to_y]: [f64; 2]| {
            let (dx, dy) = (to_x - x, to_y - y);
            let long = dx.hypot(dy).max(1e-6);
            let by = LONG.min(long / 3.) / long;
            [x + dx * by, y + dy * by]
        };
        [toward(corners[(n + 3) % 4]), [x, y], toward(corners[(n + 1) % 4])]
    })
}
/// Whether `corners` stand round a small part of the frame: a line round most
/// of it says nothing.
pub fn small(corners: &[[f64; 2]; 4]) -> bool {
    let side = |axis: usize| {
        let at = corners.iter().map(|corner| corner[axis].clamp(0., 1.));
        at.clone().fold(0., f64::max) - at.fold(1., f64::min)
    };
    (0.0001..0.5).contains(&(side(0) * side(1)))
}
/// `draw` with what it sets undone after.
fn drawn(draw: impl FnOnce()) {
    NSGraphicsContext::saveGraphicsState_class();
    draw();
    NSGraphicsContext::restoreGraphicsState_class();
}

pub(super) struct LaneState {
    strip: Option<Strip>,
    /// The layer in the other version: where only that one runs is what goes
    /// away, or comes.
    other: Option<Strip>,
    tokens: Tokens,
}
/// Where `other` runs and `strip` doesn't.
fn beside([from, to]: [f64; 2], strip: Option<[f64; 2]>) -> Vec<[f64; 2]> {
    let Some([start, end]) = strip.filter(|[start, end]| *start < to && *end > from) else {
        return vec![[from, to]];
    };
    [[from, start], [end, to]].into_iter().filter(|[from, to]| to - from > 1e-6).collect()
}
define_class!(
    /// One track of the timeline with the layer on it, painted in its own
    /// material (`pm_design::Strip`) as the timeline paints it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsLane"]
    #[ivars = LaneState]
    pub(super) struct LaneView;
    impl LaneView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            let LaneState { strip, other, .. } = self.ivars();
            for (other, part) in other.iter().flat_map(|other| beside(other.runs, strip.as_ref().map(|strip| strip.runs)).into_iter().map(move |part| (other, part))) {
                let part = self.span(part);
                // A frame or two is no more than the edge of the clip.
                if part.size.width >= 6. {
                    self.gone(other.fill, part);
                }
            }
            if let Some(strip) = strip {
                self.strip(strip, self.span(strip.runs));
            }
        }
    }
    unsafe impl NSObjectProtocol for LaneView {}
);
impl LaneView {
    fn new(state: LaneState, frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(state)), initWithFrame: frame] };
        view.setClipsToBounds(true);
        view
    }
    /// The strip's box from `from` to `to`: its corners lie outside where it
    /// goes on past an end.
    fn span(&self, [from, to]: [f64; 2]) -> NSRect {
        let (size, t) = (self.bounds().size, &self.ivars().tokens);
        let (gap, past) = (f64::from(t.strip_gap()), 2. * f64::from(t.strip_radius(size.height as f32)));
        let left = (from * size.width + gap / 2.).max(-past);
        let right = (to * size.width - gap / 2.).min(size.width + past);
        at(left, 0., (right - left).max(4.), size.height)
    }
    fn body(&self, on: NSRect, inset: f64) -> Retained<NSBezierPath> {
        let radius = (f64::from(self.ivars().tokens.strip_radius(on.size.height as f32)) - inset).max(0.).min(on.size.width / 2. - inset);
        let on = at(on.origin.x + inset, on.origin.y + inset, on.size.width - 2. * inset, on.size.height - 2. * inset);
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(on, radius, radius)
    }
    /// Where only the other version has it.
    fn gone(&self, fill: u32, on: NSRect) {
        let material = self.ivars().tokens.strip(fill, StripState::Rest);
        native_color_alpha(material.bottom, 0.16).setFill();
        self.body(on, 0.).fill();
        let rim = self.body(on, 0.5);
        rim.setLineWidth(1.);
        let dash = [3., 3.];
        unsafe { rim.setLineDash_count_phase(dash.as_ptr(), 2, 0.) };
        native_color_alpha(material.ring.0, 0.7).setStroke();
        rim.stroke();
    }
    fn strip(&self, strip: &Strip, on: NSRect) {
        let t = &self.ivars().tokens;
        let state = if strip.muted && strip.wave.is_none() { StripState::Disabled } else { StripState::Rest };
        let material = t.strip(strip.fill, state);
        let ink = |(rgb, alpha): (u32, f32)| native_color_alpha(rgb, alpha.into());
        let ramp = |from: (u32, f32), to: (u32, f32)| {
            NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &ink(from), &ink(to))
        };
        let body = self.body(on, 0.);
        let (h, rim) = (on.size.height, f64::from(material.ring_width));
        drawn(|| {
            body.addClip();
            if let Some(ramp) = ramp((material.top, material.opacity), (material.bottom, material.opacity)) {
                ramp.drawInRect_angle(on, 90.);
            }
            for ([from, to], picture) in &strip.film {
                let Some(image) = image(picture) else { continue };
                let top = f64::from(t.typography.body) + 6.;
                let width = self.bounds().size.width;
                let place = at(from * width, top, (to - from) * width, h - top - 2. * f64::from(t.metrics.border));
                drawn(|| {
                    let inside = 2. * f64::from(t.metrics.border);
                    self.body(on, inside).addClip();
                    NSBezierPath::clipRect(place);
                    let size = image.size();
                    // It fills its place, cut at both sides alike.
                    let across = place.size.height * size.width / size.height.max(1.);
                    let to = at(place.origin.x + (place.size.width - across) / 2., place.origin.y, across, place.size.height);
                    unsafe {
                        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
                            to, NSRect::ZERO, NSCompositingOperation::SourceOver, 1., true, None,
                        );
                    }
                });
            }
            if let Some(wave) = &strip.wave {
                self.wave(wave, on, rim, if strip.muted { 0.4 } else { 1. }, material.wave);
            }
            // Light pooled at the foot, and falling on the top edge.
            let pool = h * f64::from(pm_design::GLOW_REACH);
            if let Some(ramp) = ramp((material.glow.0, 0.), material.glow).filter(|_| material.glow.1 > 0.) {
                ramp.drawInRect_angle(at(on.origin.x, h - pool, on.size.width, pool), 90.);
            }
            if material.light.1 > 0. {
                let edge = self.body(on, 0.);
                edge.appendBezierPath(&self.body(at(on.origin.x, 1., on.size.width, h), 0.));
                edge.setWindingRule(NSWindingRule::EvenOdd);
                ink(material.light).setFill();
                edge.fill();
            }
        });
        let ring = self.body(on, rim / 2.);
        ring.setLineWidth(rim);
        ink(material.ring).setStroke();
        ring.stroke();
        if let Some(level) = strip.level {
            let inside = 2. * f64::from(t.metrics.border);
            ink(material.level).setFill();
            let y = inside + (1. - level) * (h - 2. * inside);
            NSBezierPath::fillRect(at(on.origin.x + inside, y - 0.5, on.size.width - 2. * inside, 1.));
        }
    }
    /// Its sound, standing on the strip's floor.
    fn wave(&self, sides: &[Vec<f32>], on: NSRect, rim: f64, strength: f64, (tone, alpha): (u32, f32)) {
        let ink = |share: f64| native_color_alpha(tone, f64::from(alpha) * strength * share);
        let from = on.origin.x.max(0.);
        let to = (on.origin.x + on.size.width).min(self.bounds().size.width);
        let lane = (on.size.height - 2. * rim) / sides.len().max(1) as f64;
        if sides.iter().all(Vec::is_empty) {
            ink(1.).setFill();
            return NSBezierPath::fillRect(at(from, (on.size.height / 2.).floor(), to - from, 1.));
        }
        for (n, heights) in sides.iter().enumerate() {
            let floor = rim + (n + 1) as f64 * lane;
            // A haze along the floor, then the shape over it.
            ink(0.55).setFill();
            NSBezierPath::fillRect(at(from, floor - 0.9, to - from, 0.9));
            let shape = NSBezierPath::bezierPath();
            shape.moveToPoint(NSPoint::new(from, floor));
            for (n, height) in heights.iter().enumerate() {
                shape.lineToPoint(NSPoint::new(from + n as f64 / COLUMNS, floor - f64::from(*height) * lane));
            }
            shape.lineToPoint(NSPoint::new(from + heights.len().saturating_sub(1) as f64 / COLUMNS, floor));
            shape.closePath();
            if let Some(ramp) = NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &ink(0.78), &ink(1.)) {
                ramp.drawInBezierPath_angle(&shape, 90.);
            }
        }
    }
}
/// Of a sound's shape, to a point.
const COLUMNS: f64 = 2.;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMVersionsPlain"]
    pub(super) struct Plain;
    impl Plain {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
    unsafe impl NSObjectProtocol for Plain {}
);
impl Plain {
    pub(super) fn new(frame: NSRect, mtm: MainThreadMarker) -> Retained<Self> {
        let view: Retained<Self> = unsafe { msg_send![super(Self::alloc(mtm).set_ivars(())), initWithFrame: frame] };
        view.setClipsToBounds(true);
        view
    }
}

/// A press that shows it is one: `under` lies beneath the words it is for, and
/// takes a colour under the pointer and a stronger one while it is held.
pub(super) struct RowState {
    /// It answers as it is pressed, not once it is let go.
    at_once: bool,
    under: Retained<NSBox>,
    /// Around a picture, whose colours are what one looks at.
    ring: bool,
    rest: Option<Retained<NSColor>>,
    over: Retained<NSColor>,
    held: Retained<NSColor>,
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
            self.show(inside.then(|| &*self.ivars().over));
        }
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _: &NSEvent) {
            self.show(Some(&self.ivars().over));
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _: &NSEvent) {
            self.show(None);
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.show(Some(&self.ivars().held));
            // The first of the two picked it, and built the row again.
            if event.clickCount() == 2 && self.action() == Some(sel!(pick:)) {
                unsafe { self.sendAction_to(Some(sel!(open:)), self.target().as_deref()) };
                return;
            }
            if self.ivars().at_once {
                unsafe { self.sendAction_to(self.action(), self.target().as_deref()) };
                return;
            }
            // Returns once the button is let go.
            unsafe { let _: () = msg_send![super(self), mouseDown: event]; }
            self.show(None);
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let at = self.convertPoint_fromView(event.locationInWindow(), None);
            self.show(self.mouse_inRect(at, self.visibleRect()).then(|| &*self.ivars().over));
        }
    }
    unsafe impl NSObjectProtocol for RowPress {}
);
impl RowPress {
    fn show(&self, colour: Option<&NSColor>) {
        let RowState { under, rest, ring, .. } = self.ivars();
        let colour = rest.as_deref().or(colour);
        under.setHidden(colour.is_none());
        match colour {
            Some(colour) if *ring => under.setBorderColor(colour),
            Some(colour) => under.setFillColor(colour),
            None => {}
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
    /// How high the heading is, whether it says one thing or two.
    fn head(&self) -> f64 {
        self.s.control + 2. * self.s.pad
    }
    /// Whose it is and what to do about it, in a line from `y`; where it ends.
    fn heading(&self, y: f64) -> f64 {
        let (t, s, spec, high) = (self.t, &self.s, self.spec, self.head());
        let (mut x, mut right) = (self.left(), self.left() + self.inner());
        if !spec.people.is_empty() {
            let side = s.control;
            let faces = crate::avatar::view(&spec.people, side, self.mtm);
            let w = faces.frame().size.width;
            faces.setFrame(at(x, y + (high - side) / 2., w, side));
            self.view.addSubview(&faces);
            x += w + s.pad;
        }
        let mut buttons = [(&spec.button, sel!(go:), Waits::Button), (&spec.other, sel!(other:), Waits::Other)];
        if spec.other_leads {
            // The one to press stands at the end.
            buttons.reverse();
        }
        for (title, action, which) in buttons {
            let Some(title) = title else { continue };
            let (does, waits) = ((which == Waits::Other) == spec.other_leads, spec.waits == which);
            // Pressed too early it shows what it waits for.
            let action = if waits { sel!(undecided:) } else { action };
            let title = NSString::from_str(title);
            let button = unsafe { NSButton::buttonWithTitle_target_action(&title, Some(self.view), Some(action), self.mtm) };
            button.setFont(Some(&NSFont::systemFontOfSize(t.typography.body.into())));
            if waits {
                button.setAlphaValue(0.45);
                button.setAccessibilityEnabled(false);
                button.setToolTip(Some(ns_string!("First choose which to keep")));
            } else if which == Waits::Other && !spec.other_help.is_empty() {
                button.setToolTip(Some(&NSString::from_str(&spec.other_help)));
            }
            if does {
                button.setBezelColor(Some(&native_color(t.colors.accent)));
                button.setKeyEquivalent(&NSString::from_str("\r"));
            }
            let w = wide(&button).max(s.control * 2.5);
            place(&button, right - w, y, high, w);
            self.view.addSubview(&button);
            right -= w + s.gap;
        }
        let title = popup_label(&spec.title, t.typography.body, t.colors.text, self.mtm);
        title.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightSemibold })));
        title.setAccessibilityElement(true);
        let room = right - s.gap - x;
        if spec.note.is_empty() {
            line_of(&title, x, y, high, room);
        } else {
            let note = self.caption(&spec.note, t.colors.muted);
            line_of(&title, x, y + s.pad - 1., s.control / 2. + 1., room);
            line_of(&note, x, y + s.pad + s.control / 2. + 1., s.control / 2., room);
            self.view.addSubview(&note);
        }
        self.view.addSubview(&title);
        y + high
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
    /// A side's frame, filling `size`; one that `came` while its place was
    /// empty comes up in it.
    fn picture(&self, side: &Side, came: bool, size: NSSize, radius: f64) -> Retained<NSView> {
        let (t, mtm) = (self.t, self.mtm);
        let (w, h) = (size.width, size.height);
        let all = Plain::new(at(0., 0., w, h), mtm);
        all.addSubview(&tile(at(0., 0., w, h), t.colors.fill, radius, mtm));
        let mut said = side.caption.clone();
        match &side.shown {
            Shown::Picture(picture, around) => {
                // In its own shape: a change can be to that.
                let ratio = picture.ratio().unwrap_or_else(|| self.spec.ratio());
                let across = (h * ratio).min(w);
                let down = (across / ratio).min(h);
                let frame = at(((w - across) / 2.).floor(), ((h - down) / 2.).floor(), across, down);
                let clip = Plain::new(frame, mtm);
                clip.setWantsLayer(true);
                if let Some(layer) = clip.layer().filter(|_| across + 1. >= w) {
                    layer.setMasksToBounds(true);
                    layer.setCornerRadius(radius);
                }
                if let Some(image) = image(picture) {
                    let shown = NSImageView::imageViewWithImage(&image, mtm);
                    shown.setImageScaling(NSImageScaling::ScaleAxesIndependently);
                    shown.setFrame(at(0., 0., across, down));
                    shown.setAccessibilityElement(false);
                    clip.addSubview(&shown);
                }
                if let Some(corners) = around.filter(small) {
                    let mark: Retained<MarkView> = unsafe {
                        msg_send![super(MarkView::alloc(mtm).set_ivars(corners)), initWithFrame: at(0., 0., across, down)]
                    };
                    clip.addSubview(&mark);
                }
                if came {
                    come_up(&clip, t);
                }
                all.addSubview(&clip);
            }
            Shown::Words(why) | Shown::Missing(why) => {
                let label = NSTextField::wrappingLabelWithString(&NSString::from_str(why), mtm);
                let (size, ink) = match side.shown {
                    Shown::Words(_) => (t.typography.body, t.colors.text),
                    _ => (t.text(pm_design::Text::Caption).size, t.colors.muted),
                };
                label.setFont(Some(&NSFont::systemFontOfSize(size.into())));
                label.setTextColor(Some(&native_color(ink)));
                label.setAlignment(NSTextAlignment::Center);
                label.setPreferredMaxLayoutWidth(w - 2. * self.s.inset);
                place(&label, self.s.inset, 0., h, w - 2. * self.s.inset);
                label.setAccessibilityElement(false);
                all.addSubview(&label);
                said = format!("{said}: {why}");
            }
            Shown::Nothing | Shown::Strip(_) => {}
        }
        all.addSubview(&self.edge(size, radius));
        self.said(&all, &said);
        Retained::into_super(all)
    }
    fn said(&self, view: &NSView, said: &str) {
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityImageRole }));
        view.setAccessibilityLabel(Some(&NSString::from_str(said)));
    }
    /// What a side is, over it, and what it lacks.
    fn named(&self, side: &Side, x: f64, y: f64, w: f64) {
        let (t, s) = (self.t, &self.s);
        let (mut x, mut w, mut line) = (x, w, s.heading);
        if !side.people.is_empty() {
            // A face stands off the picture below it, and its name beside it.
            let high = s.heading - s.lane;
            line = high;
        }
        if let Some(kept) = side.kept {
            let (glyph, ink) = if kept { ("checkmark.circle.fill", t.colors.text) } else { ("choice", t.colors.muted) };
            let circle = mark(glyph, s.mark, ink, self.mtm);
            circle.setFrame(at(x, y + ((line - s.mark) / 2.).floor(), s.mark, s.mark));
            self.view.addSubview(&circle);
            (x, w) = (x + s.mark + s.gap, w - s.mark - s.gap);
        }
        if !side.people.is_empty() {
            let high = line;
            let faces = crate::avatar::view(&side.people, high, self.mtm);
            let wide = faces.frame().size.width;
            faces.setFrame(at(x, y, wide, high));
            self.view.addSubview(&faces);
            (x, w) = (x + wide + s.gap, w - wide - s.gap);
        }
        let caption = self.caption(&side.caption, t.colors.secondary);
        let called = long(&caption).min(w);
        line_of(&caption, x, y, line, called);
        self.view.addSubview(&caption);
        if !side.note.is_empty() {
            let note = self.caption(&side.note, t.colors.muted);
            line_of(&note, x + called + s.gap, y, line, w - called - s.gap);
            self.view.addSubview(&note);
        }
    }
    /// The press that keeps the `n`th side, shown in `frame`; the other one steps
    /// back once it is kept.
    fn choice(&self, n: usize, side: &Side, shown: &NSView, frame: NSRect, radius: f64) {
        let Some(kept) = side.kept else { return };
        let (t, s) = (self.t, &self.s);
        if !kept && self.spec.sides.iter().any(|side| side.kept == Some(true)) {
            shown.setAlphaValue(0.4);
        }
        let [ring, under] = std::array::from_fn(|_| {
            let ring = tile(frame, 0, radius, self.mtm);
            ring.setFillColor(&NSColor::clearColor());
            ring.setBorderWidth(2.);
            ring.setBorderColor(&native_color(t.colors.text));
            ring.setHidden(true);
            self.view.addSubview(&ring);
            ring
        });
        ring.setHidden(!kept);
        let what = if side.note.is_empty() { String::new() } else { format!(": {}", side.note) };
        // Its face and name over it are pressed with it.
        let all = at(frame.origin.x, frame.origin.y - s.heading, frame.size.width, frame.size.height + s.heading);
        self.view.addSubview(&self.press((self.view, under), all, n, sel!(keep:), kept, &format!("Keep {}{what}", side.caption)));
    }
    /// Before and after: two frames beside each other, or the layer's two
    /// strips over each other, in the same room. Where it ends.
    fn pair(&self, y: f64) -> f64 {
        let (t, s, spec) = (self.t, &self.s, self.spec);
        let (x, w) = (self.left(), self.inner());
        let (half, most) = half(w, t);
        let high = high(half, spec.ratio(), most);
        let end = y + s.heading + high;
        let radius = f64::from(t.radius.nested(s.radius as f32, t.space.lg));
        let last = self.view.ivars().last.borrow();
        let came = |n: usize| last.as_ref().and_then(|last| last.sides.get(n)).is_some_and(|side| side.shown == Shown::Nothing);
        let strips = spec.sides.iter().filter_map(|side| match &side.shown {
            Shown::Strip(strip) => Some(strip.clone()),
            _ => None,
        });
        let [before, after] = match strips.collect::<Vec<_>>().try_into() {
            Ok(strips) => strips,
            Err(_) => {
                for (n, side) in spec.sides.iter().take(2).enumerate() {
                    let x = x + n as f64 * (half + s.pad);
                    self.named(side, x, y, half);
                    let shown = self.picture(side, came(n), NSSize::new(half, high), radius);
                    let frame = at(x, y + s.heading, half, high);
                    shown.setFrame(frame);
                    self.view.addSubview(&shown);
                    self.choice(n, side, &shown, frame, radius);
                }
                return end;
            }
        };
        let tall = ((high - s.heading - s.lane) / 2.).floor().min(s.heading * 4.);
        let mut y = y + ((high - s.heading - s.lane - 2. * tall) / 2.).floor();
        for (n, (strip, other)) in [(before.clone(), after.clone()), (after, before)].into_iter().enumerate() {
            self.named(&spec.sides[n], x, y, w);
            y += s.heading;
            // Round the clip's own corner.
            let radius = f64::from(t.strip_radius((tall - 2. * s.lane) as f32)) + s.lane;
            let track = tile(at(x, y, w, tall), t.colors.window, radius, self.mtm);
            self.view.addSubview(&track);
            let name = strip.as_ref().or(other.as_ref()).map_or_else(String::new, |strip| strip.name.clone());
            let inside = at(x + s.lane, y + s.lane, w - 2. * s.lane, tall - 2. * s.lane);
            let lane = lane(strip, other, t, inside, self.mtm);
            self.said(&lane, &format!("{}: {name}", spec.sides[n].caption));
            if came(n) {
                come_up(&lane, t);
            }
            self.view.addSubview(&lane);
            self.choice(n, &spec.sides[n], &lane, at(x, y, w, tall), radius);
            y += tall + s.lane;
        }
        end
    }
}
/// `strip` on a track `frame` large, over where `other` has it.
pub(super) fn lane(strip: Option<Strip>, other: Option<Strip>, t: &Tokens, frame: NSRect, mtm: MainThreadMarker) -> Retained<LaneView> {
    let label = strip.as_ref().filter(|strip| strip.wave.is_none()).cloned();
    let lane = LaneView::new(LaneState { strip, other, tokens: t.clone() }, frame, mtm);
    if let Some(strip) = label {
        name_on(&lane, &strip, t, mtm);
    }
    lane
}
/// The strip's name where the timeline has it: in the middle, or over the
/// frames of a video.
fn name_on(lane: &LaneView, strip: &Strip, t: &Tokens, mtm: MainThreadMarker) {
    let on = lane.span(strip.runs);
    let material = t.strip(strip.fill, if strip.muted { StripState::Disabled } else { StripState::Rest });
    let label = popup_label(&strip.name, t.typography.body, material.foreground, mtm);
    label.setFont(Some(&NSFont::systemFontOfSize_weight(t.typography.body.into(), unsafe { NSFontWeightSemibold })));
    label.setAccessibilityElement(false);
    let grip = t.trim_grip();
    let lead = f64::from(grip.inset + grip.width + t.space.xs);
    let from = on.origin.x.max(0.) + lead;
    let to = (on.origin.x + on.size.width).min(lane.bounds().size.width) - lead;
    let band = if strip.film.is_empty() { on.size.height } else { f64::from(t.typography.body) + 6. };
    if to - from > lead {
        line_of(&label, from, 0., band, to - from);
        lane.addSubview(&label);
    }
}
impl Card<'_> {
    /// What changed, by layer, in the room up to `most`; where it ends.
    fn list(&self, y: f64, most: f64, kept: Option<NSPoint>) -> f64 {
        let (spec, t, s, state) = (self.spec, self.t, &self.s, self.view.ivars());
        let headings = spec.groups.iter().filter(|group| group.heading.is_some()).count();
        // One under another list's end stands apart from it, one at the top doesn't.
        let between = spec.groups.iter().skip(1).filter(|group| group.heading.is_some()).count() as f64 * s.gap;
        let all = spec.rows() as f64 * s.row + headings as f64 * s.heading + between + 2. * s.lane;
        // Never less than a few rows, however small the window.
        let shown = all.min((most - y).max(3.5 * s.row).floor());
        let list = View::new(state.clone(), NSSize::new(self.w, all), self.mtm);
        let (mut at_y, mut frames) = (s.lane, vec![]);
        for (n, group) in spec.groups.iter().enumerate() {
            if let Some(heading) = &group.heading {
                at_y += if n > 0 { s.gap } else { 0. };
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
        self.scroll(&list, y, shown, all > shown);
        if let Some(kept) = kept {
            list.scrollPoint(kept);
        }
        if let Some(lit) = lit.filter(|_| all > shown) {
            // Clear of the soft ends, and with the first one its heading.
            let room = if spec.lit == Some(0) { lit.origin.y } else { s.fade };
            list.scrollRectToVisible(at(lit.origin.x, lit.origin.y - room, lit.size.width, lit.size.height + room + s.fade));
        }
        y + shown
    }
    /// `list` in the `shown` points from `y`.
    fn scroll(&self, list: &View, y: f64, shown: f64, more: bool) {
        let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(self.mtm), at(self.x, y, self.w, shown));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(more);
        scroll.setAutohidesScrollers(true);
        if !more {
            scroll.setVerticalScrollElasticity(NSScrollElasticity::None);
        }
        scroll.setDocumentView(Some(list));
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                self.view, sel!(scrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip),
            );
        }
        self.view.addSubview(&scroll);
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
        let quiet = if self.spec.lit == Some(index) { t.colors.selected_secondary } else { t.colors.muted };
        let detail = popup_label(&row.detail, t.typography.body, quiet, self.mtm);
        let name = popup_label(&row.name, t.typography.body, t.colors.text, self.mtm);
        // Either gives way to the other only past half the row.
        let name_w = long(&name).min((room - long(&detail) - s.pad).max(room / 2.));
        let detail_w = long(&detail).min(room - name_w - s.pad);
        line_of(&name, text, y, s.row, name_w);
        line_of(&detail, text + room - detail_w, y, s.row, detail_w);
        list.addSubview(&name);
        list.addSubview(&detail);
        let says = format!("{}, {}", row.name, row.detail);
        let press = self.press((list, under), whole, index, sel!(look:), self.spec.lit == Some(index), &says);
        list.addSubview(&press);
    }
    /// What there is to pick from, the picked one lit; where it ends.
    fn entries(&self, y: f64, most: f64, kept: Option<NSPoint>) -> f64 {
        let (t, s, spec, mtm) = (self.t, &self.s, self.spec, self.mtm);
        let row = s.search + s.heading;
        let under_it = if spec.more.is_some() { s.row + s.lane } else { 0. };
        let headings = spec.entries.iter().filter(|entry| entry.heading.is_some()).count();
        let between = spec.entries.iter().skip(1).filter(|entry| entry.heading.is_some()).count() as f64 * s.gap;
        let all = spec.entries.len() as f64 * row + headings as f64 * s.heading + between + 2. * s.lane;
        let shown = all.min((most - y - under_it).max(2.5 * row).floor());
        let list = View::new(self.view.ivars().clone(), NSSize::new(self.w, all), mtm);
        // While a name is written nothing else is lit.
        let named = spec.naming.unwrap_or(spec.at);
        let mut at_y = s.lane;
        let mut lit = 0.;
        for (n, entry) in spec.entries.iter().enumerate() {
            if let Some(heading) = &entry.heading {
                at_y += if n > 0 { s.gap } else { 0. };
                let label = self.caption(heading, t.colors.muted);
                line_of(&label, s.inset, at_y, s.heading, self.inner());
                list.addSubview(&label);
                at_y += s.heading;
            }
            let y = at_y;
            at_y += row;
            if n == spec.at {
                lit = y;
            }
            let whole = at(s.lane, y, self.w - 2. * s.lane, row);
            let under = self.under(&list, whole);
            let high = row - 2. * s.gap - s.list_gap;
            let wide_one = (high * 16. / 9.).round();
            let radius = f64::from(t.radius.nested(t.metrics.inner_radius, t.space.sm));
            let shown = entry.picture.clone().map_or(Shown::Nothing, |picture| Shown::Picture(picture, None));
            let side = Side { shown, caption: entry.name.clone(), ..Side::default() };
            let last = self.view.ivars().last.borrow();
            let came = last.as_ref().and_then(|last| last.entries.get(n)).is_some_and(|entry| entry.picture.is_none());
            let frame = self.picture(&side, came, NSSize::new(wide_one, high), radius);
            frame.setFrame(at(s.inset, y + (row - high) / 2., wide_one, high));
            frame.setAccessibilityElement(false);
            list.addSubview(&frame);
            let x = s.inset + wide_one + s.pad;
            let end = self.w - s.inset - if entry.current { s.mark + s.gap } else { 0. };
            let name = popup_label(&entry.name, t.typography.body, t.colors.text, mtm);
            let about = popup_label(&entry.about, t.text(pm_design::Text::Caption).size, t.colors.muted, mtm);
            let half = (row / 2. - s.gap).floor();
            let aside = popup_label(&entry.aside, t.text(pm_design::Text::Caption).size, t.colors.secondary, mtm);
            let w = if entry.aside.is_empty() { 0. } else { long(&aside) };
            line_of(&aside, end - w, y + s.gap, half, w);
            list.addSubview(&aside);
            let name_w = end - x - if w > 0. { w + s.pad } else { 0. };
            line_of(&name, x, y + s.gap, half, name_w);
            line_of(&about, x, y + s.gap + half, half, end - x);
            list.addSubview(&about);
            if entry.current {
                let tick = mark("checkmark", s.mark, t.colors.text, mtm);
                tick.setFrame(at(end + s.gap, y + ((row - s.mark) / 2.).floor(), s.mark, s.mark));
                list.addSubview(&tick);
            }
            let here = if entry.current { ", open" } else { "" };
            let says = format!("{}{here}, {}", entry.name, entry.about);
            list.addSubview(&self.press((&list, under), whole, n, sel!(pick:), n == named, &says));
            if spec.naming == Some(n) {
                self.write(&list, &entry.name, at(x, y + s.gap, name_w, half));
            } else {
                list.addSubview(&name);
            }
        }
        self.scroll(&list, y, shown, all > shown);
        if let Some(kept) = kept {
            list.scrollPoint(kept);
        }
        if all > shown {
            let room = if spec.at == 0 { lit } else { s.fade };
            list.scrollRectToVisible(at(0., lit - room, self.w, row + room + s.fade));
        }
        let y = y + shown;
        let Some(more) = &spec.more else { return y };
        let whole = at(self.x + s.lane, y, self.w - 2. * s.lane, s.row);
        let under = self.under(self.view, whole);
        let plus = mark("plus", s.mark, t.colors.secondary, mtm);
        plus.setFrame(at(self.left(), y + ((s.row - s.mark) / 2.).floor(), s.mark, s.mark));
        self.view.addSubview(&plus);
        if spec.naming == Some(spec.entries.len()) {
            let x = self.left() + s.mark + s.gap;
            self.write(self.view, "", at(x, y, self.left() + self.inner() - x, s.row));
            return y + s.row + s.lane;
        }
        let words = popup_label(more, t.typography.body, t.colors.text, mtm);
        line_of(&words, self.left() + s.mark + s.gap, y, s.row, self.inner() - s.mark - s.gap);
        self.view.addSubview(&words);
        self.view.addSubview(&self.press((self.view, under), whole, 0, sel!(more:), false, more));
        y + s.row + s.lane
    }
    /// The field a name is written in, where the name stands in `band`: Return
    /// says it, Escape leaves it.
    fn write(&self, on: &View, name: &str, band: NSRect) {
        let field = NSTextField::new(self.mtm);
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setTextColor(Some(&native_color(self.t.colors.text)));
        field.setFont(Some(&NSFont::systemFontOfSize(self.t.typography.body.into())));
        field.setStringValue(&NSString::from_str(name));
        field.setFocusRingType(NSFocusRingType::None);
        field.setPlaceholderString(Some(ns_string!("Name")));
        field.setAccessibilityLabel(Some(ns_string!("Name")));
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setUsesSingleLineMode(true);
        }
        unsafe { field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(self.view))) };
        // Its words stand where the name did, and its ground round them.
        place(&field, band.origin.x - ROUND, band.origin.y, band.size.height, band.size.width + 2. * ROUND);
        let (words, by) = (field.frame(), self.s.lane);
        let round = at(words.origin.x + ROUND - by, words.origin.y - by / 2., words.size.width - 2. * ROUND + 2. * by, words.size.height + by);
        let radius = f64::from(self.t.radius.nested(self.t.metrics.inner_radius, self.t.space.hair));
        let ground = tile(round, self.t.colors.window, radius, self.mtm);
        ground.setBorderWidth(1.);
        ground.setBorderColor(&native_color(self.t.colors.separator));
        on.addSubview(&ground);
        on.addSubview(&field);
        *self.view.ivars().field.borrow_mut() = Some(field);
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
        let row = action != sel!(keep:);
        let written = row && self.spec.naming.is_some();
        let shade = |ground: u32, of: f64| if row { native_color(ground) } else { native_color_alpha(c.text, of) };
        let state = RowState {
            at_once: action != sel!(more:),
            under,
            ring: !row,
            rest: (lit && row).then(|| native_color(c.selected_fill)),
            over: if written { NSColor::clearColor() } else { shade(c.hover, 0.4) },
            held: if written { NSColor::clearColor() } else { shade(c.selected_fill, 0.7) },
        };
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
}
/// Has `view` come up in a place that was empty.
pub(super) fn come_up(view: &NSView, t: &Tokens) {
    use objc2_quartz_core::{CABasicAnimation, CAMediaTiming};
    view.setWantsLayer(true);
    let Some(layer) = view.layer() else { return };
    let fade = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    unsafe { fade.setFromValue(Some(&NSNumber::new_f32(0.))) };
    fade.setDuration(t.motion.exit);
    layer.addAnimation_forKey(&fade, Some(&NSString::from_str("fade")));
}
/// Has `view`, which isn't seen, be there for a moment.
pub(super) fn go_out(view: &NSView) {
    use objc2_quartz_core::{CAKeyframeAnimation, CAMediaTiming};
    view.setWantsLayer(true);
    let Some(layer) = view.layer() else { return };
    let show = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    let all = |all: [f64; 4]| NSArray::from_retained_slice(&all.map(NSNumber::new_f64));
    unsafe { show.setValues(Some(&Retained::cast_unchecked::<NSArray>(all([0., 1., 1., 0.])))) };
    show.setKeyTimes(Some(&all([0., 0.1, 0.7, 1.])));
    show.setDuration(0.9);
    layer.addAnimation_forKey(&show, Some(&NSString::from_str("show")));
}
/// A tall frame's place is a little taller than wide, and it stands in its
/// middle.
fn high(w: f64, ratio: f64, most: f64) -> f64 {
    (w / ratio).min(most).round()
}
/// How wide what is compared stands, alone or `beside` a list.
fn width(t: &Tokens, beside: bool) -> f64 {
    let list = f64::from(t.metrics.chooser_list);
    if beside { (list * 1.8).round() } else { list * 2. + 3. * f64::from(t.space.md) }
}
/// How wide one of two frames is in `w` points, and the tallest it gets.
fn half(w: f64, t: &Tokens) -> (f64, f64) {
    let half = ((w - Shape::new(t).pad) / 2.).floor();
    (half, half * 1.1)
}
/// What drawing for the panel has to know of the place: how wide the stretch
/// both of a clip are shown on is, in points, and one frame of a video in it;
/// and the longer side of a frame of the composition, in pixels of a Retina
/// screen, for one of `two` or the only one.
pub fn room(t: &Tokens, ratio: f64, two: bool, beside: bool) -> ((f64, f64), u32) {
    let s = Shape::new(t);
    let w = width(t, beside) - 2. * s.inset;
    let ratio = Spec { ratio, ..Spec::default() }.ratio();
    let (one, most) = if two { half(w, t) } else { (w, w * 1.1) };
    let longest = 2. * one.max(high(one, ratio, most));
    let tall = (half(w, t).0 * 9. / 16. - s.heading - s.lane) / 2. - 2. * s.lane;
    let film = (tall - f64::from(t.typography.body) - 6.) * 16. / 9.;
    ((w - 2. * s.lane, film.max(16.)), longest as u32)
}

/// The same for the panel the titlebar's button or the branch becomes.
pub fn room_in_glass(ratio: f64) -> ((f64, f64), u32) {
    super::sync_panel::room(&Spec { ratio, ..Spec::default() })
}

/// Has the name that is to be written written, all of it picked.
fn write_name(view: &View) {
    let field = view.ivars().field.borrow().clone();
    if let (Some(field), Some(window)) = (field, view.window()) {
        // A menu that was over the panel leaves the keys with the main window.
        window.makeKeyWindow();
        window.makeFirstResponder(Some(&field));
    }
}
/// Everything in the panel; its size with room for the cards' shadows.
fn build(view: &View, t: &Tokens) -> NSSize {
    let mtm = view.mtm();
    let state = view.ivars();
    let spec = state.spec.borrow().clone();
    // A picked row stays where it was pressed.
    let kept: Vec<_> = view.lists().iter().map(|list| list.contentView().bounds().origin).collect();
    for old in view.subviews().to_vec() {
        old.removeFromSuperview();
    }
    let list = f64::from(t.metrics.chooser_list);
    let card = |x, w| Card { view, spec: &spec, t, s: Shape::new(t), x, w, mtm };
    let Shape { shadow, gutter, pad, lane, radius, .. } = Shape::new(t);
    let most = shadow + state.most.get();
    // The cards' grounds are put in first and take their size last.
    let ground = |x, w| {
        let ground = surface(at(x, shadow, w, 0.), t, &Shape::new(t), mtm);
        view.addSubview(&ground);
        move |bottom: f64| ground.setFrame(at(x, shadow, w, bottom - shadow))
    };
    let nested = f64::from(t.radius.nested(radius as f32, t.space.lg));
    // Whose it is, how it looks and what changed, in one card.
    let compared = |x: f64, w: f64, kept: Option<NSPoint>| {
        let c = card(x, w);
        let done = ground(c.x, c.w);
        let y = c.heading(shadow);
        let y = match spec.sides.as_slice() {
            [] => y,
            [one] => {
                let w = c.inner();
                let h = high(w, spec.ratio(), w * 1.1);
                let last = state.last.borrow();
                let came = last.as_ref().and_then(|last| last.sides.first()).is_some_and(|side| side.shown == Shown::Nothing);
                let shown = c.picture(one, came, NSSize::new(w, h), nested);
                shown.setFrame(at(c.left(), y, w, h));
                view.addSubview(&shown);
                y + h + pad
            }
            // Words stand closer to the heading than faces do.
            _ => c.pair(if spec.choices { y } else { y - pad / 2. }) + pad,
        };
        let y = if spec.rows() > 0 { c.list(y - lane, most, kept) } else { y };
        done(y);
        (c.x + c.w - shadow, y)
    };
    let two = spec.sides.len() > 1;
    let (width, bottom) = if spec.entries.is_empty() {
        // One picture is narrow, but its heading still says who gets it.
        let w = if two { width(t, false) } else { (list * 1.25).round() };
        compared(shadow, w, kept.first().copied())
    } else {
        let l = card(shadow, list);
        let done = ground(l.x, l.w);
        let lowest = l.entries(shadow, most, kept.first().copied());
        done(lowest);
        // Another one's rows start at the top.
        let same = state.last.borrow().as_ref().is_some_and(|last| last.at == spec.at);
        if spec.alone() {
            (l.x + l.w - shadow, lowest)
        } else {
            let there = view.subviews().len();
            let (width, y) = compared(l.x + l.w + gutter, width(t, true), kept.get(1).copied().filter(|_| same));
            // It comes up beside the list, which stays where it is.
            if state.last.borrow().as_ref().is_some_and(Spec::alone) {
                view.subviews().iter().skip(there).for_each(|view| come_up(&view, t));
            }
            (width, lowest.max(y))
        }
    };
    view.soften();
    let shown = if spec.entries.is_empty() { spec.lit } else { Some(spec.at) };
    if state.ahead.get() == shown {
        state.ahead.take();
    }
    *state.last.borrow_mut() = Some(spec);
    NSSize::new(width + 2. * shadow, bottom + shadow)
}

/// Clicks the panel's button as `computer_use_panel` does, then as a person,
/// for a pull and for a merge that stopped: what the first found, and how many
/// commands each sent.
pub fn click_versions_button(mtm: MainThreadMarker) -> Vec<(crate::synthetic_click::Clicked, [usize; 2])> {
    let sides = ["Now", "After"].map(|caption| Side { caption: caption.into(), ..Side::default() }).to_vec();
    let pull = Spec { title: "Ana Reyes".into(), button: Some("Pull".into()), sides, ..Spec::default() };
    let merge = Spec { button: Some("Merge into Main".into()), choices: true, of_branch: true, ..pull.clone() };
    let click = |spec: Spec| {
        let (sender, sent) = async_channel::unbounded();
        let state = ViewState::new(spec, 600., sender);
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
    };
    vec![click(pull), click(merge)]
}

impl Host {
    /// Where the titlebar's button stands, in screen points.
    fn sync_button(&self) -> Option<NSRect> {
        let button = self.sync_there()?;
        Some(self.window.convertRectToScreen(button.convertRect_toView(button.bounds(), None)))
    }
    /// The titlebar's button for push and pull, where it can be seen.
    pub(super) fn sync_there(&self) -> Option<Retained<NSView>> {
        fn find(view: &NSView) -> Option<Retained<NSView>> {
            if view.downcast_ref::<NSButton>().is_some() { Some(view.retain()) } else { view.subviews().iter().find_map(|view| find(&view)) }
        }
        let item = self._toolbar.items().iter().find(|item| item.itemIdentifier().to_string() == "sync")?;
        find(&*item.view()?).filter(|view| view.window().is_some() && !view.isHiddenOrHasHiddenAncestor())
    }
    /// Where the project's name stands, and beside it the branch's.
    fn name_button(&self, of: &str) -> Option<NSRect> {
        fn find(view: &NSView, of: &str) -> Option<Retained<NSView>> {
            let found = view.identifier().is_some_and(|id| id.to_string() == of) || NSAccessibility::accessibilityIdentifier(view).is_some_and(|id| id.to_string() == of);
            if found { Some(view.retain()) } else { view.subviews().iter().find_map(|view| find(&view, of)) }
        }
        let button = find(&self.tabs, of)?;
        Some(self.window.convertRectToScreen(button.convertRect_toView(button.bounds(), None)))
    }
    /// Opens the panel under the titlebar's button, or shows `spec` in the
    /// one that is open. One of branches hangs from the branch's name, and the
    /// history from the project's.
    pub fn show_versions(&mut self, spec: Spec) {
        let mtm = self.window.mtm();
        if self.show_sync_panel(&spec) {
            return;
        }
        if self.versions.as_ref().is_some_and(|open| open.view.ivars().spec.borrow().kind != spec.kind) {
            self.close_versions();
        }
        if let Some(open) = self.versions.as_ref().filter(|open| open.floating.is_open()) {
            let state = open.view.ivars();
            if *state.spec.borrow() == spec {
                return;
            }
            let of = |spec: &Spec| (spec.entries.len(), spec.entries.is_empty().then(|| (spec.title.clone(), spec.rows())));
            if of(&state.spec.borrow()) != of(&spec) {
                state.ahead.take();
            }
            let was = state.spec.replace(spec).naming;
            let now = state.spec.borrow().naming;
            if now.is_some() && was == now {
                return;
            }
            state.field.replace(None);
            if was.is_some() {
                if let Some(window) = open.view.window() {
                    window.makeFirstResponder(Some(&open.view));
                }
            }
            let size = build(&open.view, &self.tokens);
            open.view.setFrameSize(size);
            open.floating.fit(size);
            write_name(&open.view);
            return;
        }
        // Off the window's end while its button is in the toolbar's overflow.
        let button = match spec.kind {
            Kind::Sync if !spec.of_branch => self.sync_button(),
            Kind::History => self.name_button("shell.toolbar.project"),
            _ => self.name_button("shell.toolbar.branch").or_else(|| self.sync_button()),
        };
        let from = button.unwrap_or_else(|| {
            let frame = self.window.frame();
            let bar = frame.size.height - self.window.contentLayoutRect().size.height;
            NSRect::new(NSPoint::new(frame.origin.x + frame.size.width, frame.origin.y + frame.size.height - bar), NSSize::ZERO)
        });
        let most = self.window.frame().size.height * 0.75;
        let state = ViewState::new(spec, most, self.sender.clone());
        let view = View::new(state.clone(), NSSize::new(1., 1.), mtm);
        let size = build(&view, &self.tokens);
        view.setFrameSize(size);
        view.setAccessibilityElement(true);
        view.setAccessibilityRole(Some(unsafe { NSAccessibilityPopoverRole }));
        let said = state.spec.borrow().kind.said();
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
        // Which end is up is known once it is among the others.
        view.soften();
        write_name(&view);
        self.versions = Some(Versions { floating, view });
    }
    /// Shows that one of the two is to be chosen: both are ringed for a moment.
    pub fn point_at_choice(&self) {
        if let Some(open) = self.sync_panel.as_ref().filter(|open| open.is_open()) {
            return open.point_at_choice();
        }
        let Some(open) = self.versions.as_ref().filter(|open| open.floating.is_open()) else { return };
        let views = open.view.subviews();
        let presses = views.iter().filter_map(|view| view.downcast::<RowPress>().ok());
        for press in presses.filter(|press| press.action() == Some(sel!(keep:))) {
            let under = &press.ivars().under;
            let ring = tile(under.frame(), 0, under.cornerRadius(), self.window.mtm());
            ring.setFillColor(&NSColor::clearColor());
            ring.setBorderWidth(under.borderWidth());
            ring.setBorderColor(&native_color(self.tokens.colors.accent));
            ring.setAlphaValue(0.);
            open.view.addSubview_positioned_relativeTo(&ring, NSWindowOrderingMode::Below, Some(&press));
            go_out(&ring);
        }
    }
    /// Draws what is open again: somebody's photo came.
    pub fn draw_versions_again(&self) {
        if let Some(open) = &self.sync_panel {
            open.draw_again();
        }
        let written = |open: &&Versions| open.view.ivars().field.borrow().is_none();
        if let Some(open) = self.versions.as_ref().filter(|open| open.floating.is_open()).filter(written) {
            build(&open.view, &self.tokens);
        }
    }
    pub fn versions_open(&self) -> bool {
        self.sync_panel.as_ref().is_some_and(|open| open.is_open()) || self.versions.as_ref().is_some_and(|open| open.floating.is_open())
    }
    pub fn close_versions(&mut self) {
        if let Some(open) = &self.sync_panel {
            open.close();
        }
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
                Group { heading: Some("Ana".into()), rows: vec![row("Title"), row("Pier")], ..Group::default() },
                Group { heading: Some("You".into()), rows: vec![row("Cranes")], ..Group::default() },
            ],
            ..Spec::default()
        };
        assert_eq!(spec.step(1), Some(0));
        spec.lit = Some(1);
        assert_eq!((spec.step(1), spec.step(-1)), (Some(2), Some(0)));
        spec.lit = Some(2);
        assert_eq!(spec.step(1), None);
        // Of a list it is the next one there.
        spec.entries = vec![Entry::default(), Entry::default()];
        assert_eq!((spec.step(1), spec.step(-1)), (Some(1), None));
        assert_eq!(Spec::default().step(1), None);
    }
    #[test]
    fn a_tall_frame_keeps_the_panel_short() {
        assert_eq!(high(320., 16. / 9., 350.), 180.);
        assert_eq!(high(320., 9. / 16., 350.), 350.);
    }
    #[test]
    fn what_goes_away_or_comes_is_where_only_the_other_version_runs() {
        assert_eq!(clear_of([[10., 10.], [50., 10.], [50., 20.], [10., 20.]]), [[4., 4.], [56., 4.], [56., 26.], [4., 26.]]);
        assert_eq!(short([[4., 4.], [56., 4.], [56., 26.], [4., 26.]])[0], [[4., 4. + 22. / 3.], [4., 4.], [13., 4.]]);
        assert_eq!(beside([0., 1.], Some([0., 0.8])), [[0.8, 1.]], "cut from the end");
        assert_eq!(beside([0.1, 0.4], Some([0.5, 0.8])), [[0.1, 0.4]], "moved clear of it");
        assert_eq!(beside([0.1, 0.9], Some([0.3, 0.5])), [[0.1, 0.3], [0.5, 0.9]]);
        assert!(beside([0.2, 0.5], Some([0., 0.8])).is_empty(), "it was longer");
        assert_eq!(beside([0.2, 0.5], None), [[0.2, 0.5]], "it is new");
    }
}
