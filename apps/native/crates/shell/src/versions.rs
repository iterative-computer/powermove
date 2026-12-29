//! What a push sends, a pull or a merge brings, the branches and the history,
//! as the panel for them ([`super::sync_panel`]) is told: whose it is, the
//! project before and after, and what changed by layer. A change of the picture
//! is two frames; one of time or sound is the clip itself, as the timeline draws
//! it, and that is drawn here.
//!
//! Pictures that aren't drawn yet fill in as they are ([`Host::show_versions`]
//! again with the next [`Spec`]).
use super::*;
use crate::{appkit::native_color_alpha, avatar::Person};
use objc2::AnyThread as _;
use objc2_foundation::NSData;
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
    /// A frame.
    Picture(Picture),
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
    /// It is a list, and one of them once that is pressed.
    pub(super) fn listed(self) -> bool {
        self != Self::Sync
    }
    /// The way back to that list.
    pub(super) fn all(self) -> &'static str {
        if self == Self::History { "All Versions" } else { "All Branches" }
    }
    /// What writing a name in it does.
    pub(super) fn names(self) -> &'static str {
        if self == Self::History { "Name" } else { "Rename" }
    }
    pub(super) fn said(self) -> &'static str {
        match self {
            Self::Sync => "Versions",
            Self::Branches => "Branches",
            Self::History => "Project History",
        }
    }
}

/// What the sides are pictures of, as it is played over them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Film {
    /// In seconds, as every time here.
    pub length: f64,
    /// Where the playhead stands.
    pub at: f64,
    pub plays: bool,
    /// It is seen itself, and the pictures aren't.
    pub live: bool,
    /// What changed in it, along its time or not.
    pub marks: Vec<Mark>,
    /// The one that is picked.
    pub lit: Option<usize>,
}
/// Where a change is seen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub at: f64,
    /// From when to when what changed is there.
    pub runs: [f64; 2],
    pub name: String,
    /// Its colour in the timeline.
    pub fill: u32,
}

/// Which of the two buttons has to wait for a choice, or be held down.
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
    /// `None` where there is nothing to play, or two to choose from.
    pub film: Option<Film>,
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
    /// The one that can't be done by accident, and whether it takes the whole
    /// branch away.
    pub held: Waits,
    pub deletes: bool,
    /// What there is to pick from: a list, until one of them is picked.
    pub entries: Vec<Entry>,
    pub at: usize,
    /// The last row of that list, which is no entry.
    pub more: Option<String>,
    /// The entry whose name is being written; one past them is a new one's, in
    /// that last row.
    pub naming: Option<usize>,
    /// It comes from the branch's name, where it was asked for.
    pub of_branch: bool,
    /// The picked entry has a menu of what else can be done with it.
    pub menu: bool,
}
impl Spec {
    pub(super) fn rows(&self) -> usize {
        self.groups.iter().map(|group| group.rows.len()).sum()
    }
    /// The film is what one sees, and none of the pictures.
    pub(super) fn live(&self) -> bool {
        self.film.as_ref().is_some_and(|film| film.live)
    }
    /// It is a clip on its track, both times.
    pub(super) fn timed(&self) -> bool {
        !self.live() && !self.sides.is_empty() && self.sides.iter().all(|side| matches!(side.shown, Shown::Strip(_)))
    }
    /// Whether the picture of `other` is this one's.
    pub(super) fn drawn_as(&self, other: &Self) -> bool {
        self.live() == other.live() && (self.live() || self.sides == other.sides)
    }
    pub(super) fn ratio(&self) -> f64 {
        if self.ratio > 0. { self.ratio.clamp(0.4, 2.4) } else { 16. / 9. }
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
    words.setLineBreakMode(NSLineBreakMode::ByClipping);
    place(words, x - ROUND, y, height, width + 2. * ROUND);
    ends(words);
}
fn ends(words: &NSTextField) {
    let cut = long(words) > words.frame().size.width - 2. * ROUND + 0.5;
    crate::glass_bar::fade_end(words, cut);
    words.setToolTip(cut.then(|| words.stringValue()).as_deref());
}
/// Has a line say `text` where it is.
pub(super) fn say(words: &NSTextField, text: &str) {
    words.setStringValue(&NSString::from_str(text));
    ends(words);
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
pub(super) fn drawn(draw: impl FnOnce()) {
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
/// What drawing for the panel has to know of the place: how wide the stretch
/// both of a clip are shown on is, in points, and one frame of a video in it;
/// and the longer side of a frame of the composition, in pixels of a Retina
/// screen.
pub fn room(ratio: f64) -> ((f64, f64), u32) {
    super::sync_panel::room(&Spec { ratio, ..Spec::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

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
