//! What a push sends or a pull brings, the branches and the project's history,
//! as the Mac's panel for them (`sync_panel`): under what it was pressed for,
//! how the project will look, who did what, and the button that does it. Of
//! branches and versions first the list, and one of them once it is pressed.
//!
//! What it is told ([`Spec`]) and what it says back are the Mac's, word for
//! word. What plays the picture, and the film in its place, is in `film`.
pub mod film;

use super::{popup, strip::lane, title_bar::Chrome};
use crate::{
    Command,
    avatar::{Avatar, Person},
    kit::{self, ButtonSize, Kit, Recipes as _},
    motion::Motion,
    native::version_rows::{Entry, Group, Kind, Picture, Row, Shown, Side, Spec, Strip, Waits},
    native_control::{self, ControlSpec, NativeControl},
    spinner::spinner_sized,
    symbol::Weight,
    text::{TextEvent, TextField, TextKind},
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, ResolvedControlStyle, Text, Tokens, motion::{Animated, Clock, POINT_PRECISION, Spring}};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, collections::HashMap, rc::Rc, sync::Arc, time::Instant};

/// The Mac panel's own measures.
const WIDE: f32 = 360.;
const INSET: f32 = 10.;
const ROUND: f32 = 18.;
const PAD: f32 = 8.;
const FACE: f32 = 32.;
const PERSON: f32 = 48.;
const CHANGE: f32 = 28.;
const MARK: f32 = 14.;
const TURN: f32 = 38.;
pub(super) const LANE: f32 = 52.;
const BAR: f32 = 44.;
const ROUND_BUTTON: f32 = 30.;
const HEADING: f32 = 26.;
/// A row of the list, and the picture in it.
const ENTRY: f32 = 52.;
const SMALL: [f32; 2] = [64., 36.];
const NAME: f32 = INSET + PAD + SMALL[0] + 10.;
const ASIDE: f32 = 120.;
/// The large buttons at the foot.
const BUTTON: f32 = 36.;
/// Between two to choose from.
const BETWEEN: f32 = 8.;
const FADES: f32 = 20.;
/// Under what it comes from, and from the window's edges.
const UNDER: f32 = 6.;
const MARGIN: f32 = 8.;
/// How long a held button takes to fill, and to empty.
const FILLS: f32 = 0.9;
const EMPTIES: f32 = 0.2;
/// It takes that long also where few frames are drawn. Only what is longer
/// than this between two doesn't count, as nobody saw it fill.
const STALL: f32 = 0.15;
/// How long both are ringed that are to be chosen from.
const RINGS: f32 = 0.9;

/// How wide the stretch both of a clip are shown on is, in points, and one
/// frame of a video in it; and the longer side of a picture, in pixels.
pub(super) fn room() -> ((f64, f64), u32) {
    let w = f64::from(WIDE - 2. * INSET);
    ((w - 28., (f64::from(LANE) - 21.) * 16. / 9.), (2. * w) as u32)
}

/// What the window knows of the panel without asking it.
#[derive(Default)]
pub(super) struct Told {
    pub open: Cell<bool>,
    pub asked: RefCell<Spec>,
    screens: RefCell<film::Screens>,
}
impl Told {
    pub fn ask(&self, spec: Spec) {
        // Of a page that one leaves for the list the film goes with it.
        if !spec.kind.listed() || !spec.title.is_empty() {
            self.screens.borrow_mut().follow(&spec);
        }
        self.asked.replace(spec);
    }
    /// It closes: says so, once.
    pub fn close(&self, sender: &async_channel::Sender<Command>) -> bool {
        let was = self.open.replace(false);
        if was {
            say(sender, self.asked.borrow().kind, "closed", 0.into());
        }
        was
    }
}
fn say(sender: &async_channel::Sender<Command>, kind: Kind, action: &str, with: Value) {
    let _ = sender.try_send(Command { name: kind.command().into(), args: vec![json!(action), with], token: None });
}

/// A picture that was read, or is being read.
type Read = Option<Arc<RenderImage>>;
/// What is pressed until it is full.
#[derive(Clone, Copy, PartialEq)]
struct Held {
    other: bool,
    down: bool,
    share: f32,
}
/// How high everything stands.
struct Laid {
    picture: Option<f32>,
    list: f32,
    shown: f32,
    inner: f32,
    foot: f32,
    high: f32,
}

pub(super) struct Panel {
    sender: async_channel::Sender<Command>,
    told: Rc<Told>,
    chrome: WeakEntity<Chrome>,
    system: Arc<WindowTextSystem>,
    motion: Motion<u64>,
    tokens: Tokens,
    /// What stands on the page: of a list the one that was looked at, while
    /// the list is there again.
    spec: Spec,
    /// Something of it is there.
    shown: bool,
    focus: FocusHandle,
    before: Option<FocusHandle>,
    /// Which of the two pictures shows, and how much of the later one.
    after: bool,
    turned: Animated,
    /// Whose changes are open, and how far each is.
    open: Option<usize>,
    unfolds: Vec<Animated>,
    /// Where the arrows are in the list, and in the changes while the last of
    /// them isn't shown yet.
    cursor: Option<usize>,
    ahead: Option<usize>,
    /// From the list to one of it; how high it is; how much of it is there.
    into: Animated,
    tall: Animated,
    there: Animated,
    toggle: Option<Entity<NativeControl>>,
    bar: Option<film::Bar>,
    field: Option<Entity<TextField>>,
    rows: ScrollHandle,
    list: ScrollHandle,
    held: Option<Held>,
    rings: Option<Instant>,
    pictures: HashMap<(usize, bool), (Picture, Read)>,
    /// What each side showed last, until the next one is read.
    last: RefCell<[Option<(Arc<RenderImage>, f32)>; 2]>,
    /// Where it stands in the window, and how high it may be there.
    place: Rc<Cell<Bounds<Pixels>>>,
    most: f32,
    began: Instant,
    clock: Clock,
}

fn leading(size: f32) -> f32 {
    (size * 1.35).round()
}
/// `ratio` in the middle of `size`.
fn fitted(ratio: f32, [w, h]: [f32; 2]) -> [f32; 4] {
    let wide = (h * ratio).min(w);
    let high = (wide / ratio).min(h);
    // A hair of its ground at an edge would read as a line.
    let near = |one: f32, all: f32| if (all - one).abs() < 2. { all } else { one };
    let (wide, high) = (near(wide, w), near(high, h));
    [(w - wide) / 2., (h - high) / 2., wide, high]
}
/// How large a picture of `spec` is, and how high it stands with what turns it.
fn stands(spec: &Spec) -> ([f32; 2], f32) {
    let w = WIDE - 2. * INSET;
    let h = (w / spec.ratio() as f32).clamp(120., 240.).round();
    ([w, h], h + film::under(spec))
}
fn chooses(spec: &Spec) -> bool {
    spec.sides.iter().any(|side| side.kept.is_some())
}
/// One line of words, faded out where it is longer than its place.
fn line(text: impl Into<SharedString>, size: f32, ink: u32, weight: f32) -> Div {
    div().min_w(px(0.)).whitespace_nowrap().text_fade(px(14.)).text_size(px(size)).line_height(px(leading(size)))
        .font_weight(FontWeight(weight)).text_color(rgb(ink)).child(text.into())
}
fn at([x, y, w, h]: [f32; 4]) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w.max(0.))).h(px(h.max(0.)))
}
/// Fades what scrolls where more of it is.
fn soft(scroll: &ScrollHandle, high: f32, all: f32) -> Edges<AbsoluteLength> {
    let offset = -f32::from(scroll.offset().y);
    let side = |more: f32| px(more.clamp(0., FADES)).into();
    Edges { top: side(offset), bottom: side(all - high - offset), left: px(0.).into(), right: px(0.).into() }
}
/// Has `from..to` be seen in `high` of it.
fn reveal(scroll: &ScrollHandle, from: f32, to: f32, high: f32) {
    let was = -f32::from(scroll.offset().y);
    let now = was.max(to - high).min(from).max(0.);
    if now != was {
        scroll.set_offset(point(px(0.), px(-now)));
    }
}

impl Panel {
    pub fn new(sender: async_channel::Sender<Command>, told: Rc<Told>, chrome: WeakEntity<Chrome>, tokens: Tokens, window: &Window, cx: &mut Context<Self>) -> Self {
        Self {
            sender, told, chrome, system: window.text_system().clone(), motion: Motion::default(), tokens, spec: Spec::default(), shown: false, focus: cx.focus_handle(),
            before: None, after: true, turned: Animated::unit(1.), open: None, unfolds: vec![], cursor: None, ahead: None, into: Animated::unit(1.),
            tall: Animated::new([0.], Spring::SNAP, POINT_PRECISION), there: Animated::unit(0.), toggle: None, bar: None, field: None, rows: ScrollHandle::new(), list: ScrollHandle::new(),
            held: None, rings: None, pictures: HashMap::new(), last: RefCell::default(), place: Rc::default(), most: 600., began: Instant::now(), clock: Clock::default(),
        }
    }
    fn still(&self) -> bool {
        self.tokens.accessibility.reduce_motion
    }
    fn spring(&self) -> Spring {
        if self.still() { Spring::SNAP } else { Spring::perceptual(0.36, 0.) }
    }
    fn send(&self, action: &str, with: usize) {
        self.say(action, with.into());
    }
    fn say(&self, action: &str, with: Value) {
        // What goes away is pressed no more.
        if self.told.open.get() {
            say(&self.sender, self.told.asked.borrow().kind, action, with);
        }
    }
    /// The list is what one looks at.
    fn lists(&self) -> bool {
        let asked = self.told.asked.borrow();
        asked.kind.listed() && asked.title.is_empty()
    }
    fn of_one(&self) -> bool {
        self.spec.kind.listed()
    }
    /// All of its changes are there, under what each few of them are.
    fn flat(&self) -> bool {
        self.of_one() || self.spec.choices
    }
    fn several(&self) -> bool {
        self.spec.groups.len() > 1 && !self.flat()
    }

    /// Shows what was asked for last; `anew` where nothing of it was there.
    pub fn show(&mut self, anew: bool, tokens: Tokens, window: &mut Window, cx: &mut Context<Self>) {
        if !self.told.open.get() {
            return;
        }
        let asked = self.told.asked.borrow().clone();
        self.tokens = tokens;
        self.most = self.stands_at(window, cx).2;
        let (lists, page) = (asked.kind.listed(), !asked.title.is_empty());
        if anew {
            (self.open, self.ahead, self.cursor, self.held, self.rings) = (None, None, None, None, None);
            (self.after, self.field, self.toggle) = (true, None, None);
            self.turned = Animated::unit(1.);
            self.last.take();
            self.pictures.clear();
            for scroll in [&self.rows, &self.list] {
                scroll.set_offset(Point::default());
            }
            self.spec = asked.clone();
            self.into.snap([if lists && !page { 0. } else { 1. }]);
            self.there.snap([0.]);
            // The button it opened from gives no tip until it closes.
            let _ = self.chrome.update(cx, |_, cx| cx.notify());
            if !self.focus.contains_focused(window, cx) {
                self.before = window.focused(cx);
            }
            self.focus.focus(window, cx);
        }
        self.shown = true;
        self.there.to(1., if self.still() { Spring::SNAP } else { Spring::perceptual(0.2, 0.) });
        let was = (self.spec.at, self.spec.rows(), self.spec.lit, self.spec.groups.len());
        let mut another = anew;
        if page || !lists {
            another |= lists && (self.into.target[0] == 0. || self.spec.at != asked.at);
            self.spec = asked.clone();
            if another {
                (self.ahead, self.after) = (None, true);
                self.turned.snap([1.]);
                self.last.take();
                self.rows.set_offset(Point::default());
            }
            if self.ahead == self.spec.lit || (was.0, was.1) != (self.spec.at, self.spec.rows()) {
                self.ahead = None;
            }
            self.tell_film(another);
        }
        let to = if lists && !page { 0. } else { 1. };
        if self.into.target[0] != to {
            self.into.to(to, self.spring());
            self.cursor = None;
        }
        self.unfolds.resize(self.spec.groups.len().max(1), Animated::unit(0.));
        for (n, one) in self.unfolds.iter_mut().enumerate() {
            let whole = self.spec.groups.len() < 2 || self.spec.choices || self.spec.kind.listed() || self.open == Some(n);
            if anew || was.3 != self.spec.groups.len() {
                one.snap([if whole { 1. } else { 0. }]);
            }
        }
        self.write_name(&asked, window, cx);
        self.read_pictures(&asked, cx);
        self.fit(anew);
        if anew || was.2 != self.spec.lit {
            self.reveal_lit();
        }
        cx.notify();
    }
    /// It goes; whoever had the keyboard has it again.
    pub fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.held, self.field) = (None, None);
        self.film_let_go();
        self.there.to(0., if self.still() { Spring::SNAP } else { Spring::perceptual(0.16, 0.) });
        if self.focus.contains_focused(window, cx) {
            match self.before.take() {
                Some(before) => before.focus(window, cx),
                None => window.blur(cx),
            }
        }
        let _ = self.chrome.update(cx, |_, cx| cx.notify());
        cx.notify();
    }
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.told.close(&self.sender) {
            self.go(window, cx);
        }
    }
    /// Both that are to be chosen from are ringed for a moment.
    pub fn point_at_choice(&mut self, cx: &mut Context<Self>) {
        if chooses(&self.spec) {
            self.rings = Some(Instant::now());
            cx.notify();
        }
    }
    /// The name that is to be written, all of it picked.
    fn write_name(&mut self, asked: &Spec, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = asked.naming else {
            if self.field.take().is_some() {
                self.focus.focus(window, cx);
            }
            return;
        };
        if self.field.is_some() {
            return;
        }
        let name = asked.entries.get(at).map_or("", |entry| entry.name.as_str());
        let name = if asked.title.is_empty() { name } else { &asked.title };
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Form, "Name", name, self.tokens.clone(), window, cx);
            field.set_placeholder("Name");
            field
        });
        field.update(cx, |field, cx| field.begin_editing_selecting_all(cx));
        // Left for elsewhere it stays what was written, until that is said.
        cx.subscribe(&field, |_, _, event, cx| {
            if matches!(event, TextEvent::Changed(_)) {
                cx.notify();
            }
        })
        .detach();
        self.field = Some(field);
    }
    fn named(&self, cx: &App) {
        if let Some(field) = &self.field {
            self.say("named", field.read(cx).editing_text().into());
        }
    }

    /// Reads the pictures of `asked` beside what is drawn.
    fn read_pictures(&mut self, asked: &Spec, cx: &mut Context<Self>) {
        let large = asked.sides.iter().filter_map(|side| match &side.shown {
            Shown::Picture(picture) => Some(vec![picture]),
            Shown::Strip(Some(strip)) => Some(strip.film.iter().map(|(_, picture)| picture).collect()),
            _ => None,
        });
        let small = asked.entries.iter().filter_map(|entry| entry.picture.as_ref());
        let all: Vec<(Picture, bool)> = large.flatten().map(|one| (one.clone(), false)).chain(small.map(|one| (one.clone(), true))).collect();
        let key = |one: &Picture, small: bool| (Arc::as_ptr(&one.0) as usize, small);
        // What nothing shows any more goes, once there is much of it.
        if self.pictures.len() > 160 {
            self.pictures.retain(|own, _| all.iter().any(|(one, small)| key(one, *small) == *own));
        }
        for (picture, small) in all {
            let own = key(&picture, small);
            if self.pictures.contains_key(&own) {
                continue;
            }
            self.pictures.insert(own, (picture.clone(), None));
            let read = cx.background_spawn(async move {
                let mut drawn = image::load_from_memory(&picture.0).ok()?;
                // Drawn this much smaller at once it would flicker.
                if small {
                    drawn = drawn.resize(2 * SMALL[0] as u32, 2 * SMALL[1] as u32, image::imageops::FilterType::Triangle);
                }
                let mut drawn = drawn.into_rgba8();
                drawn.pixels_mut().for_each(|p| p.0.swap(0, 2));
                Some(Arc::new(RenderImage::new([image::Frame::new(drawn)])))
            });
            cx.spawn(async move |this, cx| {
                let drawn = read.await;
                let _ = this.update(cx, |panel, cx| {
                    if let Some(place) = panel.pictures.get_mut(&own) {
                        place.1 = drawn;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
    fn read(&self, picture: &Picture, small: bool) -> Read {
        self.pictures.get(&(Arc::as_ptr(&picture.0) as usize, small))?.1.clone()
    }

    // How high everything stands.

    /// The words beside a face, and how far they may go.
    fn lead(people: bool) -> f32 {
        INSET + PAD + if people { FACE + 10. } else { 0. }
    }
    /// A head that has the place says all of it: in two lines, where one
    /// isn't enough.
    fn head_high(&self, people: bool, about: &str) -> f32 {
        let size = self.tokens.text(Text::Caption).size;
        let room = WIDE - INSET - PAD - Self::lead(people);
        let long = kit::text_width(&self.system, about, size, self.tokens.typography.regular_weight, false);
        if long > room { PERSON + leading(size) } else { PERSON }
    }
    /// Of each part of the changes: how high its head is, and its rows.
    fn sections(&self) -> Vec<(f32, usize)> {
        let none = [Group::default()];
        let groups = if self.spec.groups.is_empty() { &none[..] } else { &self.spec.groups };
        groups.iter().enumerate().map(|(n, group)| {
            let high = if self.flat() {
                let asks = if n == 0 && !self.of_one() { self.head_high(!self.spec.people.is_empty(), &self.spec.note) } else { 0. };
                asks + if group.heading.is_some() { HEADING } else { 0. }
            } else if self.several() {
                PERSON
            } else {
                self.head_high(!self.spec.people.is_empty(), &self.spec.note)
            };
            (high, group.rows.len())
        }).collect()
    }
    fn rows_high(rows: usize) -> f32 {
        rows as f32 * CHANGE + if rows == 0 { 0. } else { 6. }
    }
    fn foot_high(&self) -> f32 {
        let (one, two) = (self.spec.button.is_some(), self.spec.other.is_some() && self.flat());
        match one || two {
            true => BUTTON,
            // Said with the one group there is, unless there are more.
            false if self.several() && !self.spec.note.is_empty() => 20.,
            false => 0.,
        }
    }
    fn laid(&self, open: impl Fn(&Animated) -> f32) -> Laid {
        let mut y = if self.of_one() { INSET + BAR + 8. } else { INSET };
        let picture = (!self.spec.sides.is_empty()).then_some(y);
        if picture.is_some() {
            y += stands(&self.spec).1 + 6.;
        }
        let share = |n: usize| self.unfolds.get(n).map_or(1., &open).clamp(0., 1.1);
        let inner: f32 = self.sections().iter().enumerate().map(|(n, (head, rows))| head + Self::rows_high(*rows) * share(n)).sum();
        let foot = self.foot_high();
        let under = if foot > 0. { 6. + foot + INSET } else { INSET - 4. };
        let shown = inner.min((self.most - y - under).max(2. * PERSON));
        Laid { picture, list: y, shown, inner, foot: y + shown + 6., high: y + shown + under }
    }
    /// The list's rows from the top: where each stands, and how high all is.
    fn entries(of: &Spec) -> (Vec<f32>, f32) {
        let mut y = INSET;
        let mut rows = vec![];
        for entry in &of.entries {
            y += if entry.heading.is_some() { HEADING } else { 0. };
            rows.push(y);
            y += ENTRY;
        }
        if of.more.is_some() {
            rows.push(y);
            y += ENTRY;
        }
        (rows, y + INSET)
    }
    /// Goes to the height of what is there.
    fn fit(&mut self, at_once: bool) {
        let high = if self.lists() {
            Self::entries(&self.told.asked.borrow()).1.min(self.most)
        } else {
            self.laid(|one| one.target[0]).high
        };
        if at_once || self.still() {
            self.tall.snap([high]);
        } else if self.tall.target[0] != high {
            self.tall.to(high, self.spring());
        }
    }
    /// Scrolls to the change that shows, and with the first one what stands
    /// over it.
    fn reveal_lit(&self) {
        let Some(lit) = self.spec.lit else { return };
        let (mut first, mut y) = (0, 0.);
        for (n, (head, rows)) in self.sections().into_iter().enumerate() {
            let open = self.unfolds.get(n).is_none_or(|one| one.target[0] > 0.);
            if open && (first..first + rows).contains(&lit) {
                let row = y + head + (lit - first) as f32 * CHANGE;
                let from = if lit == 0 { 0. } else { row - FADES };
                return reveal(&self.rows, from, row + CHANGE + FADES, self.laid(|one| one.target[0]).shown);
            }
            first += rows;
            y += head + if open { Self::rows_high(rows) } else { 0. };
        }
    }

    // What is pressed.

    fn turn(&mut self, after: bool, cx: &mut Context<Self>) {
        self.after = after;
        self.turned.to(if after { 1. } else { 0. }, if self.still() { Spring::SNAP } else { Spring::settling(0.14) });
        if self.spec.film.is_some() {
            self.say("turn", after.into());
        }
        cx.notify();
    }
    fn unfold(&mut self, whose: Option<usize>, cx: &mut Context<Self>) {
        self.open = whose;
        let spring = self.spring();
        for (n, one) in self.unfolds.iter_mut().enumerate() {
            one.to(if whose == Some(n) { 1. } else { 0. }, spring);
        }
        self.fit(false);
        cx.notify();
    }
    /// Somebody's line was pressed.
    fn whose(&mut self, at: usize, cx: &mut Context<Self>) {
        let next = (self.open != Some(at)).then_some(at);
        self.ahead = None;
        self.unfold(next, cx);
        // The picture isn't of a change that is folded away.
        let own = next.map(|next| {
            let first: usize = self.spec.groups.iter().take(next).map(|group| group.rows.len()).sum();
            first..first + self.spec.groups[next].rows.len()
        });
        if self.spec.lit.is_some_and(|lit| own.is_none_or(|own| !own.contains(&lit))) {
            self.send("away", 0);
        }
    }
    fn look(&mut self, at: usize) {
        self.ahead = None;
        // Pressed again, a branch shows as a whole again.
        let again = self.of_one() && self.spec.lit == Some(at);
        self.send(if again { "away" } else { "look" }, at);
    }
    /// To the change `by` steps on, whoever's it is.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(last) = self.spec.rows().checked_sub(1) else { return };
        let open = self.open.is_some() || !self.several();
        let from = self.ahead.or(self.spec.lit).filter(|_| open);
        let next = from.map_or(0, |from| from.saturating_add_signed(by).min(last));
        if from == Some(next) {
            return;
        }
        let mut before = 0;
        let whose = self.spec.groups.iter().position(|group| {
            before += group.rows.len();
            next < before
        });
        self.ahead = Some(next);
        if self.several() {
            self.unfold(whose, cx);
        }
        self.send("look", next);
    }
    /// The arrows go `by` rows on in the list.
    fn point(&mut self, by: isize, cx: &mut Context<Self>) {
        let (rows, high, count) = {
            let asked = self.told.asked.borrow();
            let (rows, high) = Self::entries(&asked);
            (rows, high, asked.entries.len())
        };
        let Some(last) = count.checked_sub(1) else { return };
        let next = match self.cursor {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by > 0 => 0,
            None => last,
        };
        self.cursor = Some(next);
        reveal(&self.list, rows[next] - INSET, rows[next] + ENTRY + INSET, high.min(self.most));
        cx.notify();
    }
    /// What one of the two buttons does when it is pressed. One that is to be
    /// held asks the person first, unless it was held until it was `full`.
    fn does(&self, other: bool, full: bool) {
        let which = if other { Waits::Other } else { Waits::Button };
        let action = match (self.spec.waits == which, self.spec.held == which, full) {
            (true, ..) => "undecided",
            (_, true, true) if self.spec.deletes => "delete",
            (_, true, false) if self.spec.deletes => "remove",
            (_, true, false) => "merge",
            _ if other => "other",
            _ => "go",
        };
        self.send(action, self.spec.at);
    }
    /// A key, before the window's shortcuts hear it; whether it was meant for
    /// the panel. With a modifier it is the window's.
    pub fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.told.open.get() || window.has_active_prompt() {
            return false;
        }
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        if let Some(field) = self.field.clone() {
            if !field.focus_handle(cx).contains_focused(window, cx) || field.read(cx).composing() {
                return false;
            }
            match key {
                "enter" => self.named(cx),
                "escape" => self.send("unnamed", 0),
                _ => return false,
            }
            return true;
        }
        if !self.focus.contains_focused(window, cx) || m.control || m.alt || m.platform {
            return false;
        }
        let (lists, picks) = (self.lists(), chooses(&self.spec));
        match key {
            "up" | "down" => {
                let by = if key == "up" { -1 } else { 1 };
                if lists { self.point(by, cx) } else { self.step(by, cx) }
            }
            "enter" | "right" if lists => {
                if let Some(at) = self.cursor {
                    self.send("pick", at);
                }
            }
            "left" if lists => {}
            "left" | "right" if picks => self.send("keep", usize::from(key == "right")),
            "left" | "right" => {
                if self.turns() {
                    self.turn(key == "right", cx);
                }
            }
            "space" if !lists => {
                if !event.is_held {
                    self.play_or_pause(cx);
                }
            }
            "escape" if self.of_one() && !lists => self.send("list", 0),
            "escape" => self.close(window, cx),
            "enter" if event.is_held || self.spec.button.is_none() => {}
            "enter" => self.does(false, false),
            // None of the editor's own keys work while it is open.
            _ => {}
        }
        true
    }
    /// A change of time shows both at once, and what isn't drawn can't be
    /// turned to, unless the film is what one sees.
    fn turns(&self) -> bool {
        let spec = &self.spec;
        spec.sides.len() == 2 && !spec.timed() && !chooses(spec) && (spec.live() || spec.sides.iter().all(|side| side.shown != Shown::Nothing))
    }

    // How it is drawn.

    /// What it comes from, in the window: the button for push and pull, a
    /// branch's name for its own, and the project's for the rest. Where it
    /// stands under that, and how high it may be there.
    fn stands_at(&self, window: &Window, cx: &App) -> (Bounds<Pixels>, [f32; 2], f32) {
        let size = window.viewport_size();
        let (wide, high) = (f32::from(size.width), f32::from(size.height));
        let (kind, of_branch) = {
            let asked = self.told.asked.borrow();
            (asked.kind, asked.of_branch)
        };
        let place = |id: &str| self.chrome.upgrade().and_then(|chrome| chrome.read(cx).place(id));
        let branch = || place("shell.toolbar.branch");
        let (anchor, ends) = match kind {
            Kind::Sync if !of_branch => match place("shell.toolbar.sync") {
                Some(button) => (Some(button), true),
                None => (branch(), false),
            },
            Kind::History => (None, false),
            _ => (branch(), false),
        };
        let bar = || Bounds::new(Point::default(), gpui::size(px(0.), px(super::title_bar::height(&self.tokens))));
        let anchor = anchor.or_else(|| place("shell.toolbar.project")).unwrap_or_else(bar);
        let left = if ends { f32::from(anchor.right()) - WIDE } else { f32::from(anchor.left()) };
        let x = left.min(wide - MARGIN - WIDE).max(MARGIN);
        let y = f32::from(anchor.bottom()) + UNDER;
        (anchor, [x.round(), y.round()], (high * 0.8).min(high - y - MARGIN).max(200.).round())
    }
    fn caption(&self) -> f32 {
        self.tokens.text(Text::Caption).size
    }
    /// Two of several stand in one's place, so that names line up.
    fn faces(people: &[Person]) -> Div {
        let side = if people.len() > 1 { 20. } else { FACE };
        let all = div().relative().flex_none().size(px(FACE));
        people.iter().take(2).enumerate().rev().fold(all, |all, (n, one)| {
            let by = n as f32 * (FACE - side);
            all.child(crate::avatar::element(&one.avatar, side).absolute().left(px(by)).top(px(by)))
        })
    }
    /// A row's ground: it comes up under the pointer, and stays while `lit`.
    fn press(&self, id: String, size: [f32; 4], radius: f32, lit: bool, says: String, kit: &Kit) -> Stateful<Div> {
        let id = SharedString::from(id);
        let (ink, k) = (self.tokens.colors.text, kit::key(&id));
        let share = if lit { 0.09 } else { 0.05 * kit.hovered(k) };
        kit.track_hover(at(size).id(id).rounded(px(radius)).role(Role::Button).aria_label(says).aria_selected(lit), k)
            .bg(kit::ink(ink, share)).active_style(move |d| d.bg(kit::ink(ink, 0.12)))
    }
    /// Who, when, and what in a few words.
    fn head(&self, n: usize, whose: (&[Person], &str, &str, &str), high: f32, kit: &Kit, cx: &Context<Self>) -> Div {
        let (people, name, when, about) = whose;
        let (t, caption) = (&self.tokens, self.caption());
        let (c, ty, opens) = (&t.colors, &t.typography, self.several());
        let lead = Self::lead(!people.is_empty());
        let right = INSET + PAD + if opens { 20. } else { 0. };
        let about = match high > PERSON {
            true => div().text_size(px(caption)).line_height(px(leading(caption))).text_color(rgb(c.muted)).child(about.to_owned()),
            false => line(about.to_owned(), caption, c.muted, ty.regular_weight),
        };
        let says = if opens { format!("{name}, {when}") } else { String::new() };
        let turned = self.unfolds.get(n).map_or(0., Animated::get);
        div().relative().w_full().h(px(high))
            .when(opens, |d| {
                let row = self.press(format!("changes-of-{n}"), [INSET, 0., WIDE - 2. * INSET, PERSON], ROUND, false, says, kit);
                d.child(row.aria_expanded(self.open == Some(n)).on_mouse_down(MouseButton::Left, cx.listener(move |panel, _, _, cx| panel.whose(n, cx))))
                    .child(at([WIDE - INSET - PAD - 12., (PERSON - 12.) / 2., 12., 12.]).flex().items_center().justify_center().child(chevron(turned, c.faint)))
            })
            .when(!people.is_empty(), |d| d.child(at([INSET + PAD, (PERSON - FACE) / 2., FACE, FACE]).child(Self::faces(people))))
            .child(
                at([lead, 0., WIDE - right - lead, high]).flex().flex_col().justify_center()
                    .child(
                        div().flex().items_baseline().gap(px(6.)).child(line(name.to_owned(), ty.body, c.text, ty.medium_weight))
                            .when(!when.is_empty(), |d| d.child(line(when.to_owned(), caption, c.muted, ty.regular_weight).flex_none())),
                    )
                    .when(high > PERSON || !whose.3.is_empty(), |d| d.child(about)),
            )
    }
    /// Said over the changes of one kind.
    fn heading(&self, says: &str) -> Div {
        let t = &self.tokens;
        div().w_full().h(px(HEADING)).pt(px(4.)).px(px(INSET + PAD)).flex().items_center()
            .child(line(says.to_owned(), self.caption(), t.colors.muted, t.typography.medium_weight))
    }
    fn change(&self, row: &Row, at_all: usize, y: f32, lead: f32, kit: &Kit, cx: &Context<Self>) -> [AnyElement; 2] {
        let t = &self.tokens;
        let (c, ty) = (&t.colors, &t.typography);
        let lit = self.ahead.or(self.spec.lit) == Some(at_all);
        // The ground goes as far round the words as the rows above it do.
        let ground = [lead - PAD, y + 1., WIDE - INSET - lead + PAD, CHANGE - 2.];
        let press = self.press(format!("change-{at_all}"), ground, 9., lit, format!("{}, {}", row.name, row.detail), kit)
            .on_mouse_down(MouseButton::Left, cx.listener(move |panel, _, _, _| panel.look(at_all)));
        let words = at([lead, y, WIDE - INSET - PAD - lead, CHANGE]).flex().items_center().gap(px(8.))
            .child(div().flex_none().size(px(MARK)).child(kit.symbol(&row.icon, MARK, Weight::Regular, c.muted)))
            .child(line(row.name.clone(), ty.body, c.text, ty.regular_weight).flex_1())
            .child(line(row.detail.clone(), ty.body, c.muted, ty.regular_weight).max_w(relative(0.6)));
        [press.into_any_element(), words.into_any_element()]
    }
    /// Everything that changed, as much of it as is open.
    fn changes(&self, laid: &Laid, kit: &Kit, cx: &Context<Self>) -> Stateful<Div> {
        let none = [Group::default()];
        let spec = &self.spec;
        let groups = if spec.groups.is_empty() { &none[..] } else { &spec.groups };
        let (flat, several, mut first) = (self.flat(), self.several(), 0);
        let whole = (spec.people.as_slice(), spec.title.as_str(), "", spec.note.as_str());
        let parts = groups.iter().zip(self.sections()).enumerate().map(|(n, (group, (high, rows)))| {
            let mut part = div().w_full();
            let lead = if flat { INSET + PAD } else { Self::lead(!if several { &group.people } else { &spec.people }.is_empty()) };
            if flat {
                if n == 0 && !self.of_one() {
                    part = part.child(self.head(0, whole, self.head_high(!spec.people.is_empty(), &spec.note), kit, cx));
                }
                part = part.children(group.heading.as_ref().map(|says| self.heading(says)));
            } else {
                let whose = if several { (group.people.as_slice(), group.name.as_str(), group.when.as_str(), group.about.as_str()) } else { whole };
                part = part.child(self.head(n, whose, high, kit, cx));
            }
            let share = self.unfolds.get(n).map_or(1., Animated::get).clamp(0., 1.1);
            let from = first;
            first += rows;
            let all = (share > 0.).then(|| {
                let rows = group.rows.iter().enumerate().flat_map(|(at, row)| self.change(row, from + at, at as f32 * CHANGE, lead, kit, cx));
                div().relative().w_full().h(px(Self::rows_high(group.rows.len()) * share)).overflow_hidden().opacity(share.min(1.)).children(rows)
            });
            part.children(all)
        });
        let parts: Vec<_> = parts.collect();
        let scrolls = laid.inner > laid.shown + 0.5;
        at([0., laid.list, WIDE, laid.shown]).id("changes-rows").overflow_y_scroll().track_scroll(&self.rows)
            .when(scrolls, |d| d.overflow_fade(soft(&self.rows, laid.shown, laid.inner))).child(div().w_full().h(px(laid.inner)).children(parts))
    }

    /// `picture` in the middle of `size`, in its own shape.
    fn drawn(picture: &Arc<RenderImage>, ratio: f32, size: [f32; 2]) -> Div {
        at(fitted(ratio, size)).child(img(picture.clone()).size_full().object_fit(ObjectFit::Fill))
    }
    /// What stands for the one on the page in the list.
    fn small(&self) -> Option<(Arc<RenderImage>, f32)> {
        let picture = self.spec.entries.get(self.spec.at)?.picture.as_ref()?;
        Some((self.read(picture, true)?, picture.ratio().unwrap_or(16. / 9.) as f32))
    }
    /// One side's picture in `size`, or why there is none. `n` is which.
    fn shown(&self, n: usize, side: &Side, size: [f32; 2]) -> Div {
        let t = &self.tokens;
        let all = div().relative().w(px(size[0])).h(px(size[1])).bg(rgb(t.colors.fill)).overflow_hidden();
        let waits = |all: Div| {
            let time = if self.still() { 0. } else { self.began.elapsed().as_secs_f64() };
            all.flex().items_center().justify_center().child(spinner_sized(time, t, 16.))
        };
        match &side.shown {
            Shown::Picture(picture) => {
                let read = self.read(picture, false).map(|read| (read, picture.ratio().unwrap_or(16. / 9.) as f32));
                let mut last = self.last.borrow_mut();
                let last = last.get_mut(n);
                // What was there stays until the next one is read.
                let shows = match (read, last) {
                    (Some(read), Some(last)) => last.insert(read).clone(),
                    (Some(read), None) => read,
                    (None, last) => match last.and_then(|last| last.clone()).or_else(|| self.small()) {
                        Some(last) => last,
                        None => return waits(all),
                    },
                };
                all.child(Self::drawn(&shows.0, shows.1, size))
            }
            Shown::Words(why) | Shown::Missing(why) => {
                let body = t.typography.body;
                all.flex().items_center().justify_center().child(
                    div().w(px(size[0] - 64.)).text_center().text_size(px(body)).line_height(px(leading(body))).text_color(rgb(t.colors.muted)).child(why.clone()),
                )
            }
            // The list's own picture of it, until the large one is drawn.
            Shown::Nothing => match self.small() {
                Some((small, ratio)) => all.child(Self::drawn(&small, ratio, size)),
                None => waits(all),
            },
            Shown::Strip(_) => all,
        }
    }
    fn lane(&self, strip: &Option<Strip>, other: &Option<Strip>, wide: f32) -> Div {
        let film = strip.iter().flat_map(|strip| &strip.film).map(|(_, picture)| self.read(picture, false)).collect();
        lane(strip.clone(), other.clone(), film, [wide, LANE], &self.tokens)
    }
    /// How it looks, now and after. A change of time is the clip on its track
    /// both times, one over the other; any other is one picture that turns.
    fn picture(&self, y: f32, kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let (spec, t) = (&self.spec, &self.tokens);
        let (mut size, high) = stands(spec);
        if let [mine, theirs] = spec.sides.as_slice() && mine.kept.is_some() {
            return self.choice([mine, theirs], y, [size[0], high], kit, cx);
        }
        // Nothing turns it, and nothing plays it.
        if spec.timed() && spec.film.is_none() {
            size[1] = high;
        }
        let said = |side: &Side| if side.note.is_empty() { side.caption.clone() } else { format!("{} {}", side.caption, side.note) };
        let holder = at([INSET, y, size[0], size[1]]).id("changes-picture").rounded(px(ROUND)).overflow_hidden().bg(rgb(t.colors.fill))
            .role(Role::Image).aria_label(spec.sides.iter().map(said).collect::<Vec<_>>().join(", "))
            // What a picture lacks is said where one wonders at it.
            .when_some(spec.sides.iter().find(|side| !side.note.is_empty()), |d, side| d.tooltip(kit.tooltip(said(side))));
        let holder = match spec.sides.as_slice() {
            _ if spec.live() => holder.children(self.film_seen()),
            [before, after] => match (&before.shown, &after.shown) {
                (Shown::Strip(was), Shown::Strip(is)) => {
                    // Closer together where that is needed.
                    let (words, x) = (if spec.film.is_some() { 18. } else { 22. }, 14.);
                    let gap = (size[1] - 2. * (LANE + words)).clamp(2., 10.);
                    let mut y = ((size[1] - 2. * (LANE + words) - gap) / 2. - 2.).floor().max(0.);
                    let mut holder = holder;
                    for (side, one, other) in [(before, was, is), (after, is, was)] {
                        let wide = size[0] - 2. * x;
                        holder = holder.child(at([x, y, wide, words]).flex().items_center().child(line(side.caption.clone(), self.caption(), t.colors.muted, t.typography.regular_weight)));
                        y += words;
                        holder = holder.child(at([x, y, wide, LANE]).child(self.lane(one, other, wide)));
                        y += LANE + gap;
                    }
                    holder
                }
                _ => {
                    let later = self.turned.get().clamp(0., 1.);
                    holder.child(self.shown(0, before, size)).when(later > 0., |d| d.child(at([0., 0., size[0], size[1]]).opacity(later).child(self.shown(1, after, size))))
                }
            },
            [one, ..] => holder.child(self.shown(0, one, size)),
            [] => holder,
        };
        let mut all = vec![holder.into_any_element()];
        all.extend(self.bar_of_film(y + size[1], kit, cx));
        if let Some(toggle) = self.toggle.as_ref().filter(|_| spec.sides.len() == 2 && !spec.timed()) {
            let (foot, most) = if spec.film.is_some() { (y + size[1] + film::ROOM_UNDER, film::MIDDLE) } else { (y + size[1], WIDE) };
            // Long names leave what plays it its place.
            all.push(at([(WIDE - most) / 2., foot, most, TURN]).flex().items_center().justify_center().child(toggle.clone()).into_any_element());
        }
        all
    }
    /// The two to choose from, one over the other, each all of a press.
    fn choice(&self, sides: [&Side; 2], top: f32, size: [f32; 2], kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = &self.tokens;
        let (c, ty, caption) = (&t.colors, &t.typography, self.caption());
        let high = ((size[1] - BETWEEN) / 2.).floor();
        let chosen = sides.iter().any(|side| side.kept == Some(true));
        let strips = sides.map(|side| if let Shown::Strip(strip) = &side.shown { strip.clone() } else { None });
        let ringed = self.rings.map_or(0., |since| {
            let gone = since.elapsed().as_secs_f32() / RINGS;
            (gone / 0.1).min((1. - gone) / 0.3).clamp(0., 1.)
        });
        sides.into_iter().enumerate().map(|(n, side)| {
            let kept = side.kept == Some(true);
            let (symbol, ink) = if kept { ("checkmark.circle.fill", c.accent) } else { ("choice", c.muted) };
            let mark = div().flex_none().size(px(16.)).child(kit.symbol(symbol, 16., Weight::Regular, ink));
            let name = line(side.caption.clone(), ty.body, c.text, ty.medium_weight);
            let note = (!side.note.is_empty()).then(|| line(side.note.clone(), caption, c.muted, ty.regular_weight));
            let shows = div().size_full();
            let shows = if let Shown::Strip(strip) = &side.shown {
                // Its words stand over the clip.
                shows.flex().flex_col().justify_center().gap(px(6.)).px(px(14.))
                    .child(div().h(px(20.)).flex().items_center().gap(px(8.)).child(mark).child(name.flex_none()).children(note))
                    .child(self.lane(strip, &strips[1 - n], size[0] - 28.))
            } else {
                // The picture, and its words beside it.
                let h = high - 2. * PAD;
                let w = (h * 16. / 9.).round();
                shows.flex().items_center().gap(px(12.)).p(px(PAD))
                    .child(self.shown(n, side, [w, h]).flex_none().rounded(px(ROUND - PAD)))
                    .child(div().flex_1().min_w(px(0.)).flex().items_center().gap(px(8.)).child(mark).child(div().flex_1().min_w(px(0.)).flex().flex_col().child(name).children(note)))
            };
            let says = if side.note.is_empty() { format!("Keep {}", side.caption) } else { format!("Keep {}: {}", side.caption, side.note) };
            let ring = if kept { 1. } else { ringed };
            at([INSET, top + n as f32 * (high + BETWEEN), size[0], high]).rounded(px(ROUND)).overflow_hidden().bg(rgb(c.fill))
                // The other one steps back.
                .child(shows.opacity(if chosen && !kept { 0.45 } else { 1. }))
                .child(
                    self.press(format!("changes-keep-{n}"), [0., 0., size[0], high], ROUND, false, says, kit).aria_selected(kept)
                        .on_mouse_down(MouseButton::Left, cx.listener(move |panel, _, _, _| panel.send("keep", n))),
                )
                .when(ring > 0., |d| d.child(div().absolute().inset_0().rounded(px(ROUND)).border(px(2.)).border_color(kit::ink(c.accent, ring))))
                .into_any_element()
        }).collect()
    }

    /// One of the panel's large buttons; the one that isn't the `other` is
    /// what Return does. One that is held fills from left to right, and does
    /// what it says once it is full.
    fn button(&self, title: &str, other: bool, wide: f32, kit: &Kit, cx: &Context<Self>) -> Div {
        let (spec, t) = (&self.spec, &self.tokens);
        let which = if other { Waits::Other } else { Waits::Button };
        let (waits, holds) = (spec.waits == which, spec.held == which);
        let kind = if other { kit::Button::Neutral } else { kit::Button::Primary };
        let weight = if other { t.typography.medium_weight } else { t.typography.display_weight };
        let size = ButtonSize { height: BUTTON, radius: BUTTON / 2., padding: 12., text: t.typography.body, flat: true, weight };
        let says = if holds { format!("Hold to {title}") } else { title.to_owned() };
        let share = self.held.filter(|held| held.other == other).map_or(0., |held| held.share);
        let fill = if spec.deletes { t.colors.danger } else { t.colors.accent };
        // On its own colour it is seen as a darker one.
        let fill = if other { fill } else { pm_design::mix(fill, 0x000000, 0.3) };
        let words = |ink: u32| div().flex_none().whitespace_nowrap().text_color(rgb(ink)).child(says.clone());
        let content = vec![words(Kit::button_ink(t, kind)).into_any_element()];
        let id = if other { "changes-other" } else { "changes-go" };
        let help = if waits && spec.choices { "First choose which to keep" } else if other && !waits { spec.other_help.as_str() } else { "" };
        let button = kit.push_button(id, title.to_owned(), kind, size, content, &ResolvedControlStyle::unmodified(t)).w_full()
            .when(!help.is_empty(), |d| d.tooltip(kit.tooltip(help.to_owned())))
            .when(share > 0., |d| {
                d.overflow_hidden().child(
                    at([0., 0., wide * share, BUTTON]).overflow_hidden().bg(rgb(fill))
                        .child(at([0., 0., wide, BUTTON]).flex().items_center().justify_center().child(words(0xffffff))),
                )
            });
        let button = if holds && !waits {
            button.on_mouse_down(MouseButton::Left, cx.listener(move |panel, _, _, cx| {
                panel.held = Some(Held { other, down: true, share: 0. });
                cx.notify();
            }))
            // Without a pointer it can't be held: the person is asked.
            .on_click(cx.listener(move |panel, click: &ClickEvent, _, _| {
                if !matches!(click, ClickEvent::Mouse(_)) {
                    panel.does(other, false);
                }
            }))
        } else {
            button.on_click(cx.listener(move |panel, _, _, _| panel.does(other, false)))
        };
        div().w(px(wide)).h(px(BUTTON)).when(waits, |d| d.opacity(0.45)).child(button)
    }
    fn foot(&self, y: f32, kit: &Kit, cx: &Context<Self>) -> Option<Div> {
        let w = WIDE - 2. * INSET;
        let high = self.foot_high();
        if high == 0. {
            return None;
        }
        let all = at([INSET, y, w, high]).flex().items_center().justify_center().gap(px(8.));
        let other = self.spec.other.as_deref().filter(|_| self.flat());
        let titles: Vec<_> = other.map(|title| (title, true)).into_iter().chain(self.spec.button.as_deref().map(|title| (title, false))).collect();
        if titles.is_empty() {
            return Some(all.child(line(self.spec.note.clone(), self.caption(), self.tokens.colors.muted, self.tokens.typography.regular_weight)));
        }
        let wide = (w - 8. * (titles.len() as f32 - 1.)) / titles.len() as f32;
        Some(all.children(titles.into_iter().map(|(title, other)| self.button(title, other, wide, kit, cx))))
    }

    /// Over one of them: back to the others, whose it is, and its menu.
    fn bar(&self, kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let (spec, t) = (&self.spec, &self.tokens);
        let button = |id: &'static str, symbol: &str, says: &'static str, x: f32, action: &'static str| {
            let inside = at([x, INSET + (BAR - ROUND_BUTTON) / 2., ROUND_BUTTON, ROUND_BUTTON]).id(id).rounded_full().bg(kit::plate(t, 0.))
                .flex().items_center().justify_center().role(Role::Button).aria_label(says).tooltip(kit.tooltip(says))
                .child(kit.symbol(symbol, 13., Weight::Medium, t.colors.text));
            let at = spec.at;
            kit.wash(inside, kit::key(id), ROUND_BUTTON / 2.).absolute().on_click(cx.listener(move |panel, _, _, _| panel.send(action, at))).into_any_element()
        };
        let mut all = vec![button("changes-list", "chevron.left", spec.kind.all(), INSET, "list")];
        let mut right = WIDE - INSET;
        if spec.menu {
            all.push(button("changes-menu", "ellipsis", "More", right - ROUND_BUTTON, "menu"));
            right -= ROUND_BUTTON + 8.;
        }
        // Nobody whose face isn't known leaves an empty square.
        let people: Vec<_> = spec.people.iter().filter(|one| one.avatar != Avatar::Unknown).cloned().collect();
        let mut x = INSET + ROUND_BUTTON + 10.;
        if !people.is_empty() {
            all.push(at([x, INSET + (BAR - FACE) / 2., FACE, FACE]).child(Self::faces(&people)).into_any_element());
            x = NAME;
        }
        if spec.naming == Some(spec.at) && !self.lists() && let Some(field) = &self.field {
            all.push(self.naming(field, spec.kind.names(), [x, INSET, right - x, BAR], kit, cx));
            return all;
        }
        all.push(self.lines(&spec.title, &spec.note, [x, INSET, right - x, BAR]).into_any_element());
        all
    }
    fn lines(&self, name: &str, about: &str, place: [f32; 4]) -> Div {
        let (c, ty) = (&self.tokens.colors, &self.tokens.typography);
        at(place).flex().flex_col().justify_center().child(line(name.to_owned(), ty.body, c.text, ty.medium_weight))
            .when(!about.is_empty(), |d| d.child(line(about.to_owned(), self.caption(), c.muted, ty.regular_weight)))
    }
    /// A name as it is written, and what says that it is done.
    fn naming(&self, field: &Entity<TextField>, does: &'static str, place: [f32; 4], kit: &Kit, cx: &Context<Self>) -> AnyElement {
        let done = kit.button("changes-name", does, kit::Button::Primary, None, None).on_click(cx.listener(|panel, _, _, cx| panel.named(cx)));
        at(place).flex().items_center().gap(px(8.)).child(div().flex_1().min_w(px(0.)).child(field.clone())).child(done).into_any_element()
    }
    /// A place for a picture as the list has them.
    fn frame(&self, y: f32) -> Div {
        at([INSET + PAD, y + (ENTRY - SMALL[1]) / 2., SMALL[0], SMALL[1]]).rounded(px(ROUND - PAD)).overflow_hidden().bg(kit::ink(self.tokens.colors.text, 0.07))
    }
    fn entry(&self, n: usize, entry: &Entry, y: f32, written: bool, kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = &self.tokens;
        let (c, ty) = (&t.colors, &t.typography);
        let mut says = format!("{}{}, {}", entry.name, if entry.current { ", open" } else { "" }, entry.about);
        if !entry.aside.is_empty() {
            says = format!("{says}, {}", entry.aside);
        }
        let press = self.press(format!("changes-entry-{n}"), [INSET, y, WIDE - 2. * INSET, ENTRY], ROUND, self.cursor == Some(n), says, kit)
            .on_mouse_down(MouseButton::Right, cx.listener(move |panel, _, _, _| panel.send("menu", n)));
        let picture = entry.picture.as_ref().and_then(|picture| Some(Self::drawn(&self.read(picture, true)?, picture.ratio().unwrap_or(16. / 9.) as f32, SMALL)));
        let (mark, side, ink) = if entry.current { ("checkmark", 13., c.text) } else { ("chevron.right", 10., c.faint) };
        let right = WIDE - INSET - PAD;
        let end = at([right - 6. - side / 2., y + (ENTRY - side) / 2., side, side]).child(kit.symbol(mark, side, Weight::Medium, ink));
        let mut all = vec![];
        if let (true, Some(field)) = (written, &self.field) {
            all.push(self.naming(field, self.told.asked.borrow().kind.names(), [NAME, y, right - NAME, ENTRY], kit, cx));
            all.insert(0, self.frame(y).children(picture).into_any_element());
            return all;
        }
        // The pointer is on the row wherever it is on it.
        all.push(press.on_click(cx.listener(move |panel, _, _, _| panel.send("pick", n))).into_any_element());
        all.push(self.frame(y).children(picture).into_any_element());
        all.push(end.into_any_element());
        let end = right - 13. - 8.;
        let aside = (!entry.aside.is_empty()).then(|| line(entry.aside.clone(), self.caption(), c.muted, ty.regular_weight).flex_none().max_w(px(ASIDE)));
        all.push(
            at([NAME, y, end - NAME, ENTRY]).flex().items_center().gap(px(10.))
                .child(self.lines(&entry.name, &entry.about, [0., 0., 0., ENTRY]).relative().w_auto().flex_1().min_w(px(0.)))
                .children(aside).into_any_element(),
        );
        all
    }
    /// The last row: a place that is still empty, or the way to other versions.
    fn new_one(&self, of: &Spec, more: &str, y: f32, kit: &Kit, cx: &Context<Self>) -> Vec<AnyElement> {
        let t = &self.tokens;
        // "New Branch from Main…" says both of its lines.
        let (name, from) = more.trim_end_matches('…').split_once(" from ").unwrap_or((more, ""));
        let (icon, side) = if of.kind == Kind::History { ("square.stack.3d.up", 16.) } else { ("plus", 13.) };
        let frame = self.frame(y).flex().items_center().justify_center().child(kit.symbol(icon, side, Weight::Regular, t.colors.muted)).into_any_element();
        let place = [NAME, y, WIDE - INSET - PAD - NAME, ENTRY];
        if let Some(field) = self.field.as_ref().filter(|_| of.naming == Some(of.entries.len())) {
            return vec![frame, self.naming(field, "Create", place, kit, cx)];
        }
        let from = if from.is_empty() { String::new() } else { format!("From {from}") };
        let press = self.press("changes-more".into(), [INSET, y, WIDE - 2. * INSET, ENTRY], ROUND, false, more.to_owned(), kit)
            .on_click(cx.listener(|panel, _, _, _| panel.send("more", 0)));
        vec![press.into_any_element(), frame, self.lines(name, &from, place).into_any_element()]
    }
    /// The list: only the rows that show are made, a history is long.
    fn all(&self, high: f32, kit: &Kit, cx: &Context<Self>) -> Stateful<Div> {
        let of = self.told.asked.borrow();
        let (places, inner) = Self::entries(&of);
        let shown = high.min(inner);
        let offset = -f32::from(self.list.offset().y);
        let seen = offset - 2. * ENTRY..offset + shown + 2. * ENTRY;
        let mut rows = vec![];
        for (n, (entry, y)) in of.entries.iter().zip(&places).enumerate().filter(|(_, (_, y))| seen.contains(*y)) {
            if let Some(heading) = &entry.heading {
                rows.push(at([0., y - HEADING, WIDE, HEADING]).child(self.heading(heading)).into_any_element());
            }
            rows.extend(self.entry(n, entry, *y, of.naming == Some(n) && of.title.is_empty(), kit, cx));
        }
        if let (Some(more), Some(y)) = (&of.more, places.last()) {
            rows.extend(self.new_one(&of, more, *y, kit, cx));
        }
        let scrolls = inner > shown + 0.5;
        div().absolute().left_0().top_0().w(px(WIDE)).h(px(shown)).id("changes-all").overflow_y_scroll().track_scroll(&self.list)
            .when(scrolls, |d| d.overflow_fade(soft(&self.list, shown, inner))).child(div().relative().w_full().h(px(inner)).children(rows))
    }

    /// The kit's own segmented control, under the picture.
    fn has_toggle(&mut self, window: &Window, cx: &mut Context<Self>) {
        let [before, after] = self.spec.sides.as_slice() else {
            self.toggle = None;
            return;
        };
        if before.kept.is_some() {
            self.toggle = None;
            return;
        }
        let options = vec![json!({"v": 0, "label": before.caption}), json!({"v": 1, "label": after.caption})];
        let (value, off) = (json!(usize::from(self.after)), !self.turns());
        if let Some(toggle) = &self.toggle {
            toggle.update(cx, |toggle, cx| {
                toggle.set_tokens(&self.tokens, cx);
                toggle.update(&value, &options, off, cx);
            });
            return;
        }
        let spec = ControlSpec {
            kind: native_control::Kind::Segmented, label: "Before or After", identifier: "changes-side", value: &value, options, disabled: off, default: false,
            destructive: false, inline: false, quiet: false, pull: false, tint: None, symbol: None, glass: false, well: false,
        };
        let toggle = cx.new(|cx| NativeControl::new(spec, &self.tokens, window, cx));
        cx.subscribe(&toggle, |panel, _, to: &Value, cx| panel.turn(to == &json!(1), cx)).detach();
        self.toggle = Some(toggle);
    }
    /// The held button goes on by `dt`; whether it still moves.
    fn holds(&mut self, dt: f32) -> bool {
        let Some(held) = &mut self.held else { return false };
        held.share += if held.down { dt / FILLS } else { -dt / EMPTIES };
        let (share, other, down) = (held.share, held.other, held.down);
        if share >= 1. {
            self.held = None;
            self.does(other, true);
        // The first frame of a press comes at once: nothing of it is full yet.
        } else if share <= 0. && !down {
            self.held = None;
        }
        self.held.is_some()
    }
}
/// What opens a line, as far on its way down as `turned` says.
fn chevron(turned: f32, ink: u32) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, _, window, _| {
        let angle = turned.clamp(0., 1.) * std::f32::consts::FRAC_PI_2;
        let to = |x: f32, y: f32| bounds.center() + point(px(x * angle.cos() - y * angle.sin()), px(x * angle.sin() + y * angle.cos()));
        let mut path = PathBuilder::stroke(px(1.5));
        path.move_to(to(-1.75, -3.5));
        path.line_to(to(1.75, 0.));
        path.line_to(to(-1.75, 3.5));
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(ink));
        }
    })
    .size(px(12.))
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.shown {
            return div().absolute();
        }
        let open = self.told.open.get();
        let passed = self.clock.tick(Instant::now());
        let dt = passed.min(1. / 30.);
        let (anchor, [x, y], most) = self.stands_at(window, cx);
        if self.most != most {
            self.most = most;
            self.fit(true);
        }
        let mut moves = self.there.step(dt) | self.into.step(dt) | self.tall.step(dt) | self.turned.step(dt) | self.step_film(dt) | self.holds(passed.min(STALL));
        for one in &mut self.unfolds {
            moves |= one.step(dt);
        }
        if self.rings.is_some_and(|since| since.elapsed().as_secs_f32() >= RINGS) {
            self.rings = None;
        }
        let waits = |side: &Side| side.shown == Shown::Nothing || matches!(&side.shown, Shown::Picture(picture) if self.read(picture, false).is_none());
        let spins = !self.still() && !self.lists() && self.spec.sides.iter().any(waits);
        if moves {
            window.request_animation_frame();
        } else {
            self.clock.rest();
            if !open && self.there.get() <= 0.01 {
                self.shown = false;
                // What was drawn last of a film was seen until now.
                self.told.screens.take();
                return div().absolute();
            }
            if self.lists() {
                self.told.screens.take();
            }
            if self.rings.is_some() || spins {
                window.request_animation_frame();
            }
        }
        if open && self.film_frame(window) {
            window.request_animation_frame();
        }
        self.motion.frame(window);
        self.has_toggle(window, cx);
        let t = self.tokens.clone();
        let kit = Kit::new(&t, &self.motion, |panel: &mut Self| &mut panel.motion, window, cx);
        let (there, into, tall) = (self.there.get().clamp(0., 1.), self.into.get().clamp(0., 1.), self.tall.get());
        let laid = self.laid(Animated::get);
        let lists = self.told.asked.borrow().kind.listed();
        // What one goes to comes as what one leaves is mostly gone.
        let ease = |from: f32, to: f32| {
            let x = ((into - from) / (to - from)).clamp(0., 1.);
            x * x * (3. - 2. * x)
        };
        let list = (lists && into < 1.).then(|| self.all(self.most, &kit, cx).opacity(1. - ease(0., 0.45)));
        let page = (into > 0.).then(|| {
            div().absolute().left_0().top_0().w(px(WIDE)).h(px(laid.high)).opacity(if lists { ease(0.3, 0.8) } else { 1. })
                .when(self.of_one(), |d| d.children(self.bar(&kit, cx)))
                .children(laid.picture.map(|y| self.picture(y, &kit, cx)).into_iter().flatten())
                .child(self.changes(&laid, &kit, cx)).children(self.foot(laid.foot, &kit, cx))
        });
        let says = match self.lists() {
            true => self.told.asked.borrow().kind.said().to_owned(),
            false => self.spec.title.clone(),
        };
        let (place, told, sender, weak) = (self.place.clone(), self.told.clone(), self.sender.clone(), cx.weak_entity());
        let watch = canvas(move |bounds, _, _| place.set(bounds), {
            let place = self.place.clone();
            move |_, _, window, cx| {
                let (panel, lets) = (weak.clone(), weak);
                // The bar was laid out after this was: it follows its button.
                if let Ok(true) = panel.read_with(cx, |panel, cx| panel.stands_at(window, cx).0 != anchor) {
                    let panel = panel.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = panel.update(cx, |_, cx| cx.notify());
                    });
                }
                // A press elsewhere closes it, and is heard there as well; but
                // what it came from would only open it again.
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !told.open.get() || place.get().contains(&event.position) || popup::is_open(window) || window.has_active_prompt() {
                        return;
                    }
                    told.close(&sender);
                    let _ = panel.update(cx, |panel, cx| panel.go(window, cx));
                    if anchor.contains(&event.position) {
                        cx.stop_propagation();
                    }
                });
                let pulls = lets.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.pressed_button == Some(MouseButton::Left) {
                        let _ = pulls.update(cx, |panel, cx| panel.film_pulled(event.position, cx));
                    }
                });
                // Let go, wherever that is, the button empties again.
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = lets.update(cx, |panel, cx| {
                            panel.film_let_go();
                            if let Some(held) = &mut panel.held {
                                held.down = false;
                                cx.notify();
                            }
                        });
                    }
                });
            }
        });
        let sheet = at([x, y - (1. - there) * 6., WIDE, tall]).id("changes-panel").track_focus(&self.focus).role(Role::Dialog).aria_label(says)
            .occlude().bg(rgb(t.colors.floating)).corner(&t, ROUND + INSET).elevated(&t, Elevation::Menu).overflow_hidden().opacity(there)
            .font_family(pm_design::TEXT_FONT)
            .on_mouse_down(MouseButton::Left, cx.listener(|panel, _, window, cx| {
                // The ground of it isn't the window's, and takes the keyboard.
                cx.stop_propagation();
                if panel.field.is_none() {
                    panel.focus.focus(window, cx);
                }
            }))
            .children(list).children(page).child(watch.absolute().inset_0());
        div().absolute().inset_0().child(sheet).child(kit.settle())
    }
}

#[cfg(test)]
mod tests;
