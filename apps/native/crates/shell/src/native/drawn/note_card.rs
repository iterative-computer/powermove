//! A client's note as a sheet over the picture, drawn by us where the Mac has
//! its glass. Who wrote it and where stands at its head, what they say under
//! that, and what can be done about it across its foot. From note to note the
//! sheet stays: its names and counts roll over, what is said fades into the
//! next, and its foot goes along with its edge. It is moved by its ground.
//!
//! How high it is its owner asks as soon as it was told what to say, so all of
//! it is measured then and not laid out while it is drawn.
pub use crate::note_says::{Act, Button, Card, Foot, Lead, Mark, PEN, Seen};
use crate::{
    MenuEntry,
    avatar::Person,
    kit::{self, ButtonSize, Kit, Recipes as _},
    motion::Motion,
    native_control::{ControlSpec, Kind, NativeControl},
    rolling::Rolling,
    spinner::spinner_sized,
    symbol::Weight,
};
use gpui::{prelude::*, *};
use pm_design::{Elevation, ResolvedControlStyle, Tokens, motion::{Animated, Clock, POINT_PRECISION, Spring}};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc, sync::Arc, time::Instant};

/// The Mac panel's own measures (`sync_panel`), which this is one of.
const WIDE: f32 = 360.;
const INSET: f32 = 10.;
const PAD: f32 = 8.;
const FACE: f32 = 32.;
const PERSON: f32 = 48.;
const MARK: f32 = 14.;
const TURN: f32 = 38.;
/// Round the sheet, for its shadow.
const MARGIN: f32 = 40.;
/// How wide and how high it is at first, of what it becomes.
const SPOUT: [f32; 2] = [0.42, 0.14];
/// Under the head, what is said is in line with the name.
const TOP: f32 = INSET + PERSON;
const UNDER: f32 = 12.;
const GAP: f32 = 8.;
/// No picture of what they saw is larger, and none smaller than `LOW` high.
const SEEN: [f32; 2] = [144., 96.];
const LOW: f32 = 44.;
/// Somebody who answered, beside what they say.
const SMALL: f32 = 20.;
const BADGE: f32 = 14.;
const TICK: f32 = 16.;
const LINE: f32 = 24.;
/// The buttons' heights, and the room at the ends of their words: in a small
/// viewer they are smaller, before their words are cut.
const SIZES: [(f32, f32); 3] = [(36., 16.), (32., 12.), (28., 9.)];
/// A button's end that drops a menu, and its arrow with the room before it.
const END: f32 = 34.;
const ARROW: f32 = 14.;
/// What scrolls fades out over this much.
const FADES: f32 = 20.;

/// Something that stands on the sheet, from its page's own corner.
enum Piece {
    /// Words of several lines, in the sheet's ink or the quiet one.
    Words { text: SharedString, quiet: bool, at: [f32; 4] },
    Seen(Seen, [f32; 4]),
    Face(Person, [f32; 2]),
    Tick(usize, SharedString, [f32; 3]),
    Rule([f32; 3]),
    /// It isn't the client who says what follows.
    Sign([f32; 2]),
}
/// What is said, and how high that is.
#[derive(Default)]
struct Page {
    pieces: Vec<Piece>,
    high: f32,
}
/// What can be done about it.
#[derive(Default)]
struct Stand {
    page: Page,
    toggle: Option<f32>,
    /// Who is at work, and from where to where that is said.
    works: Option<(SharedString, [f32; 4])>,
    buttons: Vec<(Button, [f32; 3])>,
    size: (f32, f32),
}
/// What goes while another comes in its place. Of words the first are mostly
/// gone before there is much of the second; what is as large and in the same
/// place never lets through what is under it.
struct Turn<T> {
    old: T,
    words: bool,
    way: Animated,
}
impl<T> Turn<T> {
    fn new(old: T, words: bool, t: &Tokens) -> Self {
        let mut way = Animated::unit(0.);
        way.to(1., Spring::perceptual(2. * t.motion.exit, 0.));
        Self { old, words, way }
    }
    /// How much is there of what goes, and of what comes.
    fn there(&self) -> [f32; 2] {
        let way = self.way.get();
        let (goes, comes) = if self.words { ([0., 0.6], [0.25, 1.]) } else { ([0.35, 1.], [0., 0.65]) };
        [1. - ease(way, goes), ease(way, comes)]
    }
}
fn ease(at: f32, [from, to]: [f32; 2]) -> f32 {
    let x = ((at - from) / (to - from)).clamp(0., 1.);
    x * x * (3. - 2. * x)
}
fn between(from: f32, to: f32, way: f32) -> f32 {
    from + (to - from) * way
}
fn leading(size: f32) -> f32 {
    (size * 1.35).round()
}

/// Measures words as they are drawn.
struct Measures<'a> {
    system: &'a WindowTextSystem,
    t: &'a Tokens,
}
impl Measures<'_> {
    /// How high `text` is, broken into lines `wide`.
    fn high(&self, text: &str, wide: f32) -> f32 {
        let size = self.t.typography.body;
        let run = kit::text_style(self.t.typography.regular_weight, false).to_run(text.len());
        let one = leading(size);
        let shaped = self.system.shape_text(text.to_owned(), px(size), &[run], Some(px(wide)), None);
        shaped.map_or(one, |words| f32::from(words.size(px(one)).height).max(one))
    }
    fn words(&self, page: &mut Page, text: &str, quiet: bool, [x, y, w]: [f32; 3]) -> f32 {
        let high = self.high(text, w);
        page.pieces.push(Piece::Words { text: text.to_owned().into(), quiet, at: [x, y, w, high] });
        high
    }
    fn weight(&self, leads: bool) -> f32 {
        if leads { self.t.typography.display_weight } else { self.t.typography.medium_weight }
    }
    /// What they say, `wide`; the picture of what they saw may be as high as
    /// `room` lets it.
    fn said(&self, card: &Card, wide: f32, room: f32) -> Page {
        let right = wide - INSET - PAD;
        let left = INSET + PAD + if card.lead == Lead::None || !card.ticks.is_empty() { 0. } else { FACE + 10. };
        let (mut page, mut y) = (Page::default(), 2.);
        if !card.text.is_empty() {
            y += self.words(&mut page, &card.text, false, [left, y, right - left]) + UNDER;
        }
        if let Some(seen) = card.seen.as_ref().filter(|seen| seen.picture.exists()) {
            // Smaller where it would be cut off, unless all of it scrolls anyway.
            let room = room - y - UNDER;
            let high = if room < LOW { SEEN[1] } else { room.min(SEEN[1]) };
            let ratio = seen.ratio as f32;
            let w = (high * ratio).min(SEEN[0]);
            let size = [w.round(), (w / ratio).round()];
            page.pieces.push(Piece::Seen(seen.clone(), [left, y - 2., size[0], size[1]]));
            y += size[1] + UNDER - 2.;
        }
        for (person, text) in &card.replies {
            let from = left + SMALL + GAP;
            page.pieces.push(Piece::Face(person.clone(), [left, y]));
            let high = self.words(&mut page, text, false, [from, y + 2., right - from]);
            y += (high + 2.).max(SMALL) + UNDER - 2.;
        }
        for (n, (text, _)) in card.ticks.iter().enumerate() {
            // A line each, for as many of them as can be.
            page.pieces.push(Piece::Tick(n, text.replace('\n', " ").into(), [left, y, right - left]));
            y += LINE;
        }
        if !card.ticks.is_empty() {
            y += UNDER;
        }
        page.high = y.round();
        page
    }
    /// How wide a button is with either of its words.
    fn button(&self, says: &Button, pad: f32) -> f32 {
        let size = self.t.typography.body;
        let long = |text: &str| kit::text_width(self.system, text, size, self.weight(says.leads), false);
        long(&says.title).max(long(says.or)) + 2. * pad + if says.others.is_empty() { 0. } else { ARROW }
    }
    fn stand(&self, foot: &Foot, wide: f32) -> Stand {
        let (left, right) = (INSET + PAD, wide - INSET - PAD);
        let (mut page, mut y) = (Page::default(), 0.);
        if !foot.says.is_empty() {
            page.pieces.push(Piece::Rule([left, y, right - left]));
            y += UNDER;
            let lead = left + FACE + 10.;
            page.pieces.push(Piece::Sign([left + (FACE - MARK) / 2., y + 1.]));
            y += self.words(&mut page, &foot.says, false, [lead, y, right - lead]);
            for change in &foot.changes {
                y += self.words(&mut page, change, true, [lead, y + 4., right - lead]) + 4.;
            }
            y += UNDER;
        }
        let toggle = foot.after.map(|_| y);
        y += if toggle.is_some() { TURN } else { 0. };
        let count = foot.buttons.len() as f32;
        let room = wide - 2. * INSET - GAP * (count - 1.);
        let widths = |pad: f32| foot.buttons.iter().map(|says| self.button(says, pad).ceil()).collect::<Vec<_>>();
        let fits = |&(_, pad): &(f32, f32)| widths(pad).iter().sum::<f32>() <= room;
        let size = SIZES.into_iter().find(fits).unwrap_or(SIZES[2]);
        let own = widths(size.1);
        let mut stand = Stand { toggle, size, ..Stand::default() };
        if let Some(works) = &foot.works {
            let mut end = wide - INSET;
            for (says, own) in foot.buttons.iter().zip(own).rev() {
                stand.buttons.insert(0, (says.clone(), [end - own, y, own]));
                end -= own + GAP;
            }
            let from = left + FACE + 10.;
            stand.works = Some((works.clone().into(), [left, from, y, end - from]));
        } else {
            // As wide as their words need, and what is left over shared.
            let spare = (room - own.iter().sum::<f32>()) / count.max(1.);
            let even = own.iter().all(|one| *one <= room / count) && foot.buttons.len() < 3;
            let mut x = INSET;
            for (says, own) in foot.buttons.iter().zip(own) {
                let w = if even { room / count } else { own + spare };
                stand.buttons.push((says.clone(), [x.round(), y, (x + w).round() - x.round()]));
                x += w + GAP;
            }
        }
        y += if foot.buttons.is_empty() { INSET - 4. } else { size.0 + INSET };
        page.high = y.round();
        stand.page = page;
        stand
    }
}

pub struct NoteCard {
    sender: async_channel::Sender<Act>,
    system: Arc<WindowTextSystem>,
    motion: Motion<u64>,
    card: Card,
    tokens: Option<Tokens>,
    wide: f32,
    most: f32,
    title: Rolling,
    detail: Rolling,
    count: Rolling,
    said: Page,
    foot: Stand,
    lead_was: Option<Turn<Lead>>,
    /// What was said, and whether the client's own words stay.
    said_was: Option<Turn<(Page, bool)>>,
    foot_was: Option<Turn<Stand>>,
    /// The foot is new: it doesn't come up over what is said while there is no
    /// room for it yet.
    fresh: bool,
    toggle: Option<Entity<NativeControl>>,
    scroll: ScrollHandle,
    /// Where the hand that moves it was last.
    held: Rc<Cell<Option<Point<Pixels>>>>,
    /// Where the button with a menu stands, in the window.
    drops: Rc<Cell<Bounds<Pixels>>>,
    began: Instant,
    tall: Animated,
    /// From the spout to the sheet, and how much of it is there.
    grown: Animated,
    there: Animated,
    /// It was opened, and isn't gone yet.
    shown: bool,
    clock: Clock,
}
impl EventEmitter<Act> for NoteCard {}

impl NoteCard {
    /// How wide the sheet is where there is room.
    pub const WIDE: f32 = WIDE;
    /// Narrower than this its foot has no room.
    pub const LEAST: f32 = 280.;
    /// From the slot's corner to the sheet's.
    pub const MARGIN: f32 = MARGIN;

    pub fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let (sender, acts) = async_channel::bounded(64);
        cx.spawn(async move |this, cx| {
            while let Ok(act) = acts.recv().await {
                if this.update(cx, |_, cx| cx.emit(act)).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            sender, system: window.text_system().clone(), motion: Motion::default(), card: Card::default(), tokens: None, wide: WIDE, most: f32::MAX,
            title: Rolling::default(), detail: Rolling::default(), count: Rolling::default(), said: Page::default(), foot: Stand::default(),
            lead_was: None, said_was: None, foot_was: None, fresh: false, toggle: None, scroll: ScrollHandle::new(), held: Rc::default(), drops: Rc::default(),
            began: Instant::now(), tall: Animated::new([0.], Spring::SNAP, POINT_PRECISION), grown: Animated::new([0.], Spring::SNAP, 0.0003),
            there: Animated::unit(0.), shown: false, clock: Clock::default(),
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
        if anew {
            (self.lead_was, self.said_was, self.foot_was) = (None, None, None);
        }
        self.title.say(&card.title, rolls);
        self.detail.say(&card.detail, rolls);
        self.count.say(&card.count.map(|(one, all)| format!("{one} of {all}")).unwrap_or_default(), rolls);
        if rolls && was.lead != card.lead {
            self.lead_was = Some(Turn::new(was.lead.clone(), false, t));
        }
        let system = self.system.clone();
        let measures = Measures { system: &system, t };
        if anew || !was.stands_as(&card) {
            let old = std::mem::replace(&mut self.foot, measures.stand(&card.foot, wide));
            if seen {
                let buttons = |foot: &Foot| if foot.says.is_empty() { foot.buttons.len() } else { 0 };
                let words = buttons(&was.foot) == 0 || buttons(&was.foot) != buttons(&card.foot);
                self.foot_was = Some(Turn::new(old, words, t));
            }
            self.fresh = seen;
        }
        let says = anew || resized || !was.said_as(&card);
        if says {
            let old = std::mem::replace(&mut self.said, measures.said(&card, wide, most - TOP - self.foot.page.high));
            if seen {
                let stays = !card.text.is_empty() && was.text == card.text;
                self.said_was = Some(Turn::new((old, stays), true, t));
            }
            self.scroll.set_offset(Point::default());
        }
        let high = TOP + self.said_high() + self.foot.page.high;
        if self.tall.target[0] != high {
            if rolls { self.tall.to(high, Spring::perceptual(0.38, 0.1)) } else { self.tall.snap([high]) }
        }
    }
    /// How much of what is said shows: the rest of it scrolls.
    fn said_high(&self) -> f32 {
        self.said.high.min((self.most - TOP - self.foot.page.high).max(48.)).round()
    }
    /// For checks: the names of its buttons, and a press of one.
    pub fn pressed(&self, name: &str) -> Vec<String> {
        let card = &self.card;
        let mut all: Vec<(String, Act)> = vec![];
        if card.count.is_some_and(|(_, all)| all > 1) {
            all.extend([("Previous Comment".into(), Act::Back), ("Next Comment".into(), Act::Next)]);
        }
        if card.closes {
            all.push(("Close".into(), Act::Close));
        }
        if card.seen.is_some() {
            all.push((SHOWS.into(), Act::Picture));
        }
        all.extend(card.ticks.iter().enumerate().map(|(n, (text, _))| (text.clone(), Act::Tick(n))));
        if let Some(after) = card.foot.after {
            all.push((if after { "Before" } else { "After" }.into(), Act::Side(!after)));
        }
        all.extend(card.foot.buttons.iter().enumerate().map(|(n, button)| (button.title.clone(), Act::Button(n))));
        if let Some((_, act)) = all.iter().find(|(own, _)| own == name) {
            let _ = self.sender.try_send(*act);
        }
        all.into_iter().map(|(name, _)| name).collect()
    }
    /// `d` does `act` when it is pressed, and doesn't move the sheet.
    fn does(&self, d: Stateful<Div>, act: Act) -> Stateful<Div> {
        let sender = self.sender.clone();
        d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = sender.try_send(act);
        })
    }

    fn lead(&self, lead: &Lead, kit: &Kit) -> Div {
        let c = &kit.t.colors;
        let disc = |name: &str, side: f32, ground: u32| {
            div().size(px(side)).rounded_full().bg(rgb(ground)).flex().items_center().justify_center()
                .child(kit.symbol(name, (side * 0.5).round(), Weight::Semibold, 0xffffff))
        };
        let all = div().absolute().left(px(INSET + PAD)).top(px((PERSON - FACE) / 2.)).size(px(FACE));
        match lead {
            Lead::None => all,
            Lead::Check => all.child(disc("checkmark", FACE, c.success)),
            Lead::Face(person, mark) => {
                let sign = match mark {
                    Mark::None => None,
                    Mark::Done => Some(("checkmark", c.success)),
                    Mark::Dismissed => Some(("minus", c.muted)),
                };
                all.child(crate::avatar::element(&person.avatar, FACE).when(sign.is_some(), |face| face.opacity(0.6)))
                    // Cut out of the face by a ring of the sheet's own colour.
                    .children(sign.map(|(name, ground)| {
                        div().absolute().left(px(FACE - BADGE)).top(px(FACE - BADGE)).p(px(2.)).rounded_full().bg(rgb(c.floating)).child(disc(name, BADGE, ground))
                    }))
            }
        }
    }
    /// Who, where and which.
    fn head(&self, kit: &Kit) -> Div {
        let (t, card) = (&kit.t, &self.card);
        let (c, ty) = (&t.colors, &t.typography);
        let caption = t.text(pm_design::Text::Caption).size;
        let icon = t.metrics.control;
        let button = |id: &'static str, symbol, label: &'static str, act| self.does(kit.icon_button(id, symbol, label, false), act);
        // As wide as the longest there is, for the arrows to stay where they
        // are while one goes through them.
        let count = card.count.filter(|(_, all)| *all > 1).map(|(_, all)| {
            let longest = "0".repeat(all.to_string().len());
            kit::text_width(&self.system, &format!("{longest} of {all}"), caption, ty.regular_weight, true) + 4.
        });
        let buttons = div().absolute().right(px(INSET)).top_0().h_full().flex().items_center()
            .children(count.map(|wide| {
                div().flex().items_center()
                    .child(button("note-back", "chevron.left", "Previous Comment", Act::Back))
                    .child(div().w(px(wide)).flex().justify_center().font_features(kit::even_digits()).child(self.count.element(caption, c.muted)))
                    .child(button("note-next", "chevron.right", "Next Comment", Act::Next))
            }))
            .children(card.closes.then(|| button("note-close", "xmark", "Close", Act::Close)));
        let taken = count.map_or(0., |wide| wide + 2. * icon) + if card.closes { icon } else { 0. };
        let x = INSET + PAD + if card.lead == Lead::None { 0. } else { FACE + 10. };
        let room = (self.wide - INSET - taken - 6. - x).max(0.);
        let line = |id: &'static str, rolls: &Rolling, text: &str, size: f32, ink: u32, weight: f32| {
            let cut = kit::text_width(&self.system, text, size, weight, false) > room;
            div().id(id).w_full().overflow_hidden().line_height(px(leading(size))).font_weight(FontWeight(weight))
                .when(cut, |d| d.tooltip(kit.tooltip(text.to_owned())))
                .child(rolls.element(size, ink))
        };
        let [goes, comes] = self.lead_was.as_ref().map_or([0., 1.], Turn::there);
        div().absolute().left_0().top(px(INSET)).w(px(self.wide)).h(px(PERSON))
            .children(self.lead_was.as_ref().map(|turn| self.lead(&turn.old, kit).opacity(goes)))
            .child(self.lead(&card.lead, kit).opacity(comes))
            .child(
                div().absolute().left(px(x)).top_0().w(px(room)).h_full().flex().flex_col().justify_center()
                    .child(line("note-title", &self.title, &card.title, ty.body, c.text, ty.medium_weight))
                    .when(!card.detail.is_empty(), |d| d.child(line("note-detail", &self.detail, &card.detail, caption, c.muted, ty.regular_weight))),
            )
            .child(buttons)
    }
    /// A page's pieces. `stays` is how much is there of its first words, which
    /// stay while what is round them changes.
    fn page(&self, page: &Page, there: f32, stays: f32, kit: &Kit) -> Vec<AnyElement> {
        let t = &kit.t;
        let (c, size) = (&t.colors, t.typography.body);
        page.pieces.iter().enumerate().map(|(n, piece)| {
            let at = |x: f32, y: f32| div().absolute().left(px(x)).top(px(y)).opacity(if n == 0 { stays } else { there });
            match piece {
                Piece::Words { text, quiet, at: [x, y, w, h] } => at(*x, *y).w(px(*w)).h(px(*h)).text_size(px(size)).line_height(px(leading(size)))
                    .text_color(rgb(if *quiet { c.muted } else { c.text })).child(text.clone()).into_any_element(),
                Piece::Seen(seen, [x, y, w, h]) => {
                    let radius = t.radius.nested(self.radius(), INSET + PAD).max(t.radius.sm);
                    let (ink, size) = (seen.ink.clone(), [*w, *h]);
                    let id: SharedString = "note-seen".into();
                    let press = div().id(id.clone()).size_full().relative().rounded(px(radius)).overflow_hidden()
                        .role(Role::Button).aria_label("What they saw").tooltip(kit.tooltip(SHOWS))
                        .child(img(seen.picture.clone()).absolute().inset_0().size_full().object_fit(ObjectFit::Fill).rounded(px(radius)))
                        .child(canvas(|_, _, _| (), move |bounds, _, window, _| draw(&ink, bounds.origin, size, 1.5, window)).absolute().inset_0());
                    at(*x, *y).w(px(*w)).h(px(*h)).child(self.does(kit.wash(press, kit::key(&id), radius), Act::Picture)).into_any_element()
                }
                Piece::Face(person, [x, y]) => at(*x, *y).child(crate::avatar::element(&person.avatar, SMALL)).into_any_element(),
                Piece::Tick(n, text, [x, y, w]) => {
                    let id: SharedString = format!("note-tick-{n}").into();
                    let on = self.card.ticks.get(*n).is_some_and(|(_, on)| *on);
                    let check = self.does(kit.track_hover(kit.check(id.clone(), on, false), kit::key(&id)).aria_label(text.clone()), Act::Tick(*n));
                    at(*x, *y).w(px(*w)).h(px(LINE)).flex().items_center().gap(px(6.)).child(check)
                        .child(div().w(px(w - TICK - 6.)).text_size(px(size)).text_color(rgb(c.text)).truncate().child(text.clone())).into_any_element()
                }
                Piece::Rule([x, y, w]) => at(*x, *y).w(px(*w)).h(px(1.)).bg(kit::ink(c.text, 0.1)).into_any_element(),
                Piece::Sign([x, y]) => at(*x, *y).child(kit.symbol("sparkles", MARK, Weight::Regular, c.muted)).into_any_element(),
            }
        }).collect()
    }
    /// What can be done. Only the one that `lives` is pressed.
    fn stand(&self, stand: &Stand, lives: bool, kit: &Kit) -> Vec<AnyElement> {
        let t = &kit.t;
        let (c, body) = (&t.colors, t.typography.body);
        let (high, pad) = stand.size;
        let mut all = self.page(&stand.page, 1., 1., kit);
        if let Some(y) = stand.toggle && let Some(toggle) = self.toggle.as_ref().filter(|_| lives) {
            all.push(
                div().absolute().left_0().top(px(y - 6.)).w(px(self.wide)).h(px(TURN)).flex().items_center().justify_center()
                    .child(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(toggle.clone())).into_any_element(),
            );
        }
        if let Some((works, [left, from, y, room])) = &stand.works {
            let time = if t.accessibility.reduce_motion { 0. } else { self.began.elapsed().as_secs_f64() };
            all.push(div().absolute().left(px(*left)).top(px(*y)).w(px(FACE)).h(px(high)).flex().items_center().justify_center()
                .child(spinner_sized(time, t, TICK)).into_any_element());
            all.push(div().absolute().left(px(*from)).top(px(*y)).w(px(room.max(0.))).h(px(high)).flex().items_center()
                .text_size(px(body)).text_color(rgb(c.muted)).child(div().w_full().truncate().child(works.clone())).into_any_element());
        }
        let plain = ResolvedControlStyle::unmodified(t);
        for (n, (says, [x, y, w])) in stand.buttons.iter().enumerate() {
            let kind = if says.leads { kit::Button::Primary } else { kit::Button::Neutral };
            let size = ButtonSize {
                height: high, radius: high / 2., padding: pad, text: body, flat: true,
                weight: if says.leads { t.typography.display_weight } else { t.typography.medium_weight },
            };
            let ink = Kit::button_ink(t, kind);
            let drops = lives && !says.others.is_empty();
            let mut content = vec![div().whitespace_nowrap().child(says.title.clone()).into_any_element()];
            if !says.others.is_empty() {
                content.push(div().w(px(ARROW - t.space.xs)).flex().justify_end().child(kit.symbol("chevron.down", 9., Weight::Semibold, ink)).into_any_element());
            }
            let button = kit.push_button(format!("note-button-{n}"), says.title.clone(), kind, size, content, &plain).w_full();
            let button = if lives { self.does(button, Act::Button(n)) } else { button };
            let place = self.drops.clone();
            all.push(
                div().absolute().left(px(*x)).top(px(*y)).w(px(*w)).h(px(high)).child(button)
                    .when(drops, |d| {
                        d.child(canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {}).absolute().inset_0()).child(self.others(&says.others))
                    })
                    .into_any_element(),
            );
        }
        all
    }
    /// Its end drops a menu, where there is something else it can be.
    fn others(&self, others: &[String]) -> Stateful<Div> {
        let entries: Vec<_> = others.iter().enumerate().map(|(n, other)| MenuEntry::item(other, n.to_string())).collect();
        let (sender, place) = (self.sender.clone(), self.drops.clone());
        div().id("note-others").absolute().right_0().top_0().h_full().w(px(END)).role(Role::Button).aria_label("Fix with Another Agent")
            // It drops as the button goes down, as any menu.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let sender = sender.clone();
                crate::show_popup(entries.clone(), place.get(), window, cx, move |chosen, _, _| {
                    if let Some(n) = chosen.and_then(|n| n.parse().ok()) {
                        let _ = sender.try_send(Act::Other(n));
                    }
                });
            })
            .on_click(|_, _, cx| cx.stop_propagation())
    }
    /// Its corners are concentric with the buttons at its foot.
    fn radius(&self) -> f32 {
        let high = if self.foot.buttons.is_empty() { SIZES[0].0 } else { self.foot.size.0 };
        high / 2. + INSET
    }
    /// Before and after, while there are both.
    fn has_toggle(&mut self, t: &Tokens, window: &Window, cx: &mut Context<Self>) {
        let Some(after) = self.card.foot.after else {
            self.toggle = None;
            return;
        };
        // The control knows its sides by their place.
        let at = json!(usize::from(after));
        let options = || vec![json!({"v": 0, "label": "Before"}), json!({"v": 1, "label": "After"})];
        if let Some(toggle) = &self.toggle {
            toggle.update(cx, |toggle, cx| toggle.update(&at, &options(), false, cx));
            return;
        }
        let spec = ControlSpec {
            kind: Kind::Segmented, label: "Before or After", identifier: "note-side", value: &at, options: options(), disabled: false, default: false,
            destructive: false, inline: false, quiet: false, pull: false, tint: None, symbol: None, glass: false, well: false,
        };
        let toggle = cx.new(|cx| NativeControl::new(spec, t, window, cx));
        cx.subscribe(&toggle, |_, _, to: &Value, cx| cx.emit(Act::Side(to == &json!(1)))).detach();
        self.toggle = Some(toggle);
    }
}
/// What the picture of what they saw does.
const SHOWS: &str = "Show in Review Link";

/// What was drawn on a picture `size` large, `line` thick.
fn draw(ink: &[Vec<[f64; 2]>], from: Point<Pixels>, size: [f32; 2], line: f32, window: &mut Window) {
    let to = |[x, y]: &[f64; 2]| from + point(px(*x as f32 * size[0]), px(*y as f32 * size[1]));
    for stroke in ink {
        if let [tap] = stroke.as_slice() {
            let r = line * 1.5;
            window.paint_quad(PaintQuad::new(Bounds::centered_at(to(tap), gpui::size(px(2. * r), px(2. * r)))).corner_radii(px(r)).background(rgb(PEN)));
            continue;
        }
        let mut path = PathBuilder::stroke(px(line));
        for (n, at) in stroke.iter().enumerate() {
            if n == 0 { path.move_to(to(at)) } else { path.line_to(to(at)) }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, rgb(PEN));
        }
    }
}

impl Render for NoteCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(t) = self.tokens.clone() else { return div() };
        let dt = self.clock.tick(Instant::now()).min(1. / 30.);
        fn step<T>(turn: &mut Option<Turn<T>>, dt: f32) -> bool {
            let moves = turn.as_mut().is_some_and(|turn| turn.way.step(dt));
            if !moves {
                *turn = None;
            }
            moves
        }
        let moves = [
            step(&mut self.lead_was, dt), step(&mut self.said_was, dt), step(&mut self.foot_was, dt),
            self.tall.step(dt), self.grown.step(dt), self.there.step(dt),
        ];
        if moves.contains(&true) {
            window.request_animation_frame();
        } else {
            self.clock.rest();
            self.fresh = false;
            if self.there.target[0] == 0. && std::mem::take(&mut self.shown) {
                cx.emit(Act::Gone);
            }
            if self.foot.works.is_some() && !t.accessibility.reduce_motion {
                window.request_animation_frame();
            }
        }
        self.motion.frame(window);
        self.has_toggle(&t, window, cx);
        let kit = Kit::new(&t, &self.motion, |s: &mut Self| &mut s.motion, window, cx);
        let (wide, tall, grown) = (self.wide, self.tall.get(), self.grown.get());
        let (w, h) = (wide * between(SPOUT[0], 1., grown), tall * between(SPOUT[1], 1., grown));
        let radius = (self.radius() * between(0.6, 1., grown.clamp(0., 1.))).min(w.min(h) / 2.);
        // The foot goes along with the edge, and what is said ends over it.
        let said_high = self.said_high();
        let edge = tall - self.foot.page.high;
        let foot = if self.fresh { edge.max(TOP + said_high) } else { edge };
        let [goes, comes] = self.said_was.as_ref().map_or([0., 1.], Turn::there);
        let stays = self.said_was.as_ref().is_some_and(|turn| turn.old.1);
        let scrolls = self.said.high > said_high;
        let offset = -f32::from(self.scroll.offset().y);
        let ends = [offset.min(FADES) / FADES, (self.said.high - said_high - offset).clamp(0., FADES) / FADES];
        let floating = t.colors.floating;
        let fade = |angle: f32, there: f32| {
            div().absolute().left_0().right_0().h(px(FADES)).bg(linear_gradient(
                angle,
                linear_color_stop(kit::ink(floating, there), 0.),
                linear_color_stop(kit::ink(floating, 0.), 1.),
            ))
        };
        let said = div().absolute().left_0().top(px(TOP)).w(px(wide)).h(px((foot - TOP).max(0.))).overflow_hidden()
            .children(self.said_was.as_ref().map(|turn| {
                let hides = if stays { 0. } else { goes };
                div().absolute().inset_0().children(self.page(&turn.old.0, goes, hides, &kit))
            }))
            .child(
                div().id("note-said").w_full().h_full().when(scrolls, |d| d.overflow_y_scroll().track_scroll(&self.scroll))
                    .child(div().relative().w_full().h(px(self.said.high)).children(self.page(&self.said, comes, if stays { 1. } else { comes }, &kit))),
            )
            .when(scrolls, |d| d.child(fade(180., ends[0]).top_0()).child(fade(0., ends[1]).bottom_0()));
        let [goes, comes] = self.foot_was.as_ref().map_or([0., 1.], Turn::there);
        let feet = self.foot_was.as_ref().map(|turn| {
            div().absolute().left_0().top(px(foot)).w(px(wide)).h(px(turn.old.page.high)).opacity(goes).children(self.stand(&turn.old, false, &kit))
        });
        let standing = div().absolute().left_0().top(px(foot)).w(px(wide)).h(px(self.foot.page.high)).opacity(comes).children(self.stand(&self.foot, true, &kit));
        let all = div().absolute().left(px((w - wide) / 2.)).top_0().w(px(wide)).h(px(tall.max(self.tall.target[0])))
            .child(said).children(feet).child(standing).child(self.head(&kit));
        let (held, sender) = (self.held.clone(), self.sender.clone());
        let follows = canvas(|_, _, _| (), move |_, _, window, _| {
            let (hand, tells) = (held.clone(), sender.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                let Some(was) = hand.get().filter(|_| phase == DispatchPhase::Capture) else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    hand.set(None);
                    let _ = tells.try_send(Act::Placed);
                    return;
                }
                hand.set(Some(event.position));
                let by = event.position - was;
                let _ = tells.try_send(Act::Moved(by.x.into(), by.y.into()));
                cx.stop_propagation();
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase == DispatchPhase::Capture && held.take().is_some() {
                    let _ = sender.try_send(Act::Placed);
                }
            });
        });
        let held = self.held.clone();
        let sheet = div().id("note-card").absolute().left(px(MARGIN + (wide - w) / 2.)).top(px(MARGIN)).w(px(w)).h(px(h))
            .role(Role::Dialog).aria_label([&self.card.title, &self.card.detail, &self.card.text].map(String::as_str).join(", "))
            .occlude().bg(rgb(floating)).corner(&t, radius).elevated(&t, Elevation::Menu).overflow_hidden()
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                held.set(Some(event.position));
                cx.stop_propagation();
            })
            .child(all).child(follows.absolute().size_0());
        div().relative().w(px(wide + 2. * MARGIN)).h(px(tall.max(self.tall.target[0]).round() + 2. * MARGIN))
            .font_family(pm_design::TEXT_FONT).opacity(self.there()).child(sheet).child(kit.settle())
    }
}

#[cfg(test)]
mod tests;
