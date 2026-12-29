//! Two versions of a project beside each other: what changed between them, a
//! row each, and how each looks before and after. What a push, a pull, a
//! branch and an old version show is all this. What both sides changed stands
//! first: there the two are to choose from.
use super::{
    clashes::{self, Asks},
    conflict_sheet::Side as Keep,
    playing::Playing,
};
use crate::{
    session::Controller,
    versions::{Clip, NoFrame, State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_project_history::BranchId;
use pm_design::Tokens;
use pm_panel_timeline::render::Label;
use pm_kernel::project_changes::{About, Change, Kind, Shows};
use pm_shell::versions::{Film, Group, Mark, Picture, Row, Shown, Side};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// One side as far as it is known.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Frame {
    #[default]
    Drawing,
    /// And where the change shown stands in it.
    Drawn(Picture),
    /// The layer in the timeline; `None` where it isn't in this version.
    Clip(Option<Clip>),
    /// What it is, where no picture shows it.
    Words(String),
    /// Why it can't be drawn.
    Missing(String),
}
/// Both sides of one change.
#[derive(Clone, Debug, Default)]
pub struct Pair {
    pub before: Frame,
    pub after: Frame,
    /// What the pictures lack of the versions.
    pub lacks: Option<String>,
    /// Where both are to be played from.
    pub stands: Option<Stands>,
}
/// A moment of a composition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stands {
    pub composition: String,
    pub at: f64,
    /// Of the composition, where it is longer.
    pub length: f64,
    /// Width over height.
    pub ratio: f64,
}
/// What is played in the pictures' place ([`super::playing`]), or is about to.
#[derive(Clone, Debug, PartialEq)]
pub struct Plays {
    pub stands: Stands,
    pub plays: bool,
    /// It is seen itself.
    pub live: bool,
}
impl Pair {
    /// Something is different to look at.
    fn differs(&self) -> bool {
        match (&self.before, &self.after) {
            (Frame::Drawn(was), Frame::Drawn(is)) => was.0 != is.0,
            _ => true,
        }
    }
}
/// One change, and who made it.
#[derive(Clone, Debug)]
pub struct Item {
    pub change: Change,
    /// Everybody who did, whoever did last first; none: this person.
    pub by: Vec<String>,
    /// It is what goes out, not what comes in.
    pub mine: bool,
    /// The two it is shown between, where they aren't the same for all.
    pub(super) of: Option<[Option<State>; 2]>,
}
impl Item {
    pub fn new(change: Change, by: Vec<String>, mine: bool) -> Self {
        Self { change, by, mine, of: None }
    }
}
/// Whether two changes are by the same people, whoever of them was last.
fn same_people(one: &[String], other: &[String]) -> bool {
    one.len() == other.len() && one.iter().all(|name| other.contains(name))
}
/// The stretch of the composition's time both versions of a clip are shown on:
/// always all of both, so that one is as much longer than the other as it is.
pub(super) fn stretch(change: &Change) -> Option<[f64; 2]> {
    let spans = || change.spans.iter().flatten();
    let from = spans().map(|span| span[0]).reduce(f64::min)?;
    let to = spans().map(|span| span[1]).reduce(f64::max).filter(|to| *to > from)?;
    let room = (to - from) * 0.04;
    Some([(from - room).max(0.), to + room])
}
/// How many changes the list shows one by one; past that, the same thing done
/// to many is one row.
const FEW: usize = 12;
/// One row of the list and the changes it stands for.
struct Line {
    row: Row,
    items: Vec<usize>,
}
/// One person's part of the list, or what the same several changed.
pub struct Part {
    pub by: Vec<String>,
    pub mine: bool,
    /// What both changed.
    asked: bool,
    lines: Vec<Line>,
}
/// `items` as the list shows them: what is asked of the first ones, then by
/// person, what comes in first.
fn parts(items: &[Item], asks: Option<&Asks>, lit: Option<usize>) -> Vec<Part> {
    let first = asks.map_or(0, Asks::len);
    let many = items.len() - first > FEW;
    let mut out: Vec<Part> = vec![];
    let mut kinds = vec![];
    if let Some(asks) = asks {
        let line = |(at, item): (usize, &Item)| Line { row: asks.row(at, &item.change), items: vec![at] };
        out.push(Part { by: vec![], mine: false, asked: true, lines: items.iter().take(first).enumerate().map(line).collect() });
        kinds.push(vec![]);
    }
    for (at, item) in items.iter().enumerate().skip(first) {
        let part = out.iter().position(|part| !part.asked && part.mine == item.mine && same_people(&part.by, &item.by)).unwrap_or_else(|| {
            out.push(Part { by: item.by.clone(), mine: item.mine, asked: false, lines: vec![] });
            kinds.push(vec![]);
            out.len() - 1
        });
        let kind = kind(&item.change);
        let lines = &mut out[part].lines;
        match kinds[part].iter().position(|one| *one == kind).filter(|_| many) {
            Some(line) => lines[line].items.push(at),
            None => {
                lines.push(Line { row: row(&item.change), items: vec![at] });
                kinds[part].push(kind);
            }
        }
    }
    for line in out.iter_mut().flat_map(|part| &mut part.lines).filter(|line| line.items.len() > 1) {
        let one = lit.filter(|lit| line.items.contains(lit)).unwrap_or(line.items[0]);
        let change = &items[one].change;
        line.row.name = format!("{} and {} more", change.name, line.items.len() - 1);
        line.row.detail = self::kind(change).1;
    }
    out
}
/// What was done to what, without how much: "Moved later", "Shorter".
fn kind(change: &Change) -> (String, String) {
    let Row { icon, detail, .. } = row(change);
    let much = |word: &&str| !word.starts_with(|c: char| c.is_ascii_digit()) && !matches!(*word, "s" | "dB" | "frame" | "frames" | "to" | "over");
    (icon, capital(&detail.split(' ').filter(much).collect::<Vec<_>>().join(" ")))
}
/// What `changes` are of, in a few words: "Title, Harbour Bells", or where
/// they are more, how many of each, the most first: "8 clips, 3 titles".
fn tally(changes: &[&Change]) -> String {
    if changes.len() <= 2 {
        return changes.iter().map(|change| change.name.as_str()).collect::<Vec<_>>().join(", ");
    }
    let mut kinds: Vec<(&str, usize)> = vec![];
    for change in changes {
        let noun = match change.about {
            About::Layer => match change.layer_type.as_deref() {
                Some("video") => "clip",
                Some("image") => "image",
                Some("audio") => "sound",
                Some("text") => "title",
                Some("caption" | "captions") => "caption",
                Some("camera") => "camera",
                Some("light") => "light",
                Some("adjustment" | "effect" | "shader") => "effect",
                Some("group") => "group",
                Some("shape") => "shape",
                _ => "layer",
            },
            About::Composition => "composition",
            About::File => "file",
            About::Comment => "comment",
            About::Project => "setting",
            About::Extensions => "extension",
            About::Fonts => "font",
        };
        match kinds.iter_mut().find(|(one, _)| *one == noun) {
            Some((_, n)) => *n += 1,
            None => kinds.push((noun, 1)),
        }
    }
    kinds.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    kinds.iter().map(|(noun, n)| format!("{n} {noun}{}", if *n == 1 { "" } else { "s" })).collect::<Vec<_>>().join(", ")
}
pub(crate) fn capital(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

/// A change as a row: what it is of, and what was done to it.
pub fn row(change: &Change) -> Row {
    let icon = match change.about {
        About::Layer => match change.layer_type.as_deref() {
            Some("video") => "film",
            Some("image") => "photo",
            Some("audio") => "waveform",
            Some("text" | "caption" | "captions") => "textformat",
            Some("camera") => "camera",
            Some("light") => "lightbulb",
            Some("null") => "circle.dashed",
            Some("adjustment" | "effect" | "shader") => "wand.and.stars",
            Some("group") => "square.stack",
            _ => "square.on.circle",
        },
        About::Composition => "film.stack",
        About::File => "file",
        About::Comment => "composer.comment",
        About::Project => "gearshape",
        About::Extensions => "square.stack.3d.up",
        About::Fonts => "textformat.size",
    };
    let detail = change.line.strip_prefix(&change.name).map(|rest| rest.trim_start_matches(':').trim());
    let detail = detail.filter(|rest| !rest.is_empty()).unwrap_or(match change.kind {
        Kind::Added => "added",
        Kind::Changed => "changed",
        Kind::Removed => "removed",
    });
    // What a text says now.
    let text = change.parts.iter().find(|part| part.name == "Text").and_then(|part| part.values.as_ref());
    let detail = match text {
        Some([_, is]) if detail.starts_with("new text") => format!("“{is}”"),
        _ => capital(detail),
    };
    Row { icon: icon.into(), name: change.name.clone(), detail }
}

/// What it has in the timeline, where it has a place there.
fn colour(change: &Change) -> Label {
    change.layer_type.as_deref().map_or(Label::Gray, |kind| Label::for_layer(kind, None))
}
/// A side as far as it is known, under `caption`.
pub fn side_of(caption: &str, frame: &Frame, t: &Tokens) -> Side {
    let shown = match frame {
        Frame::Drawing => Shown::Nothing,
        Frame::Drawn(picture) => Shown::Picture(picture.clone()),
        Frame::Clip(clip) => Shown::Strip(clip.as_ref().map(|clip| {
            let mut strip = clip.strip.clone();
            strip.fill = clip.label.color(t);
            strip
        })),
        Frame::Words(words) => Shown::Words(words.clone()),
        Frame::Missing(why) => Shown::Missing(why.clone()),
    };
    Side { caption: caption.into(), shown, ..Side::default() }
}
/// The two of them, as far as they are read and drawn.
#[derive(Debug, Default)]
pub struct Compared {
    /// `None` where there is nothing to compare with.
    states: [Option<State>; 2],
    /// What both changed: the first of the items, one for each.
    pub asks: Option<Asks>,
    /// `None` while they are read.
    pub items: Option<Vec<Item>>,
    /// By change; `None` is the project at the playhead.
    pub pairs: BTreeMap<Option<usize>, Pair>,
    /// Width over height of the pictures.
    pub ratio: f64,
    /// The change picked.
    pub lit: Option<usize>,
    /// The one that shows, row and pictures: it follows once those are drawn.
    drawn: Option<usize>,
    /// Shown for what it opens on until that is drawn: the small pictures of a
    /// list, and which change they are of.
    stands_in: Option<(Option<usize>, Pair)>,
    /// Where all of it is seen best: it opens on that, and on no change.
    whole: Option<(String, f64)>,
    /// It shows without being drawn: that took too long.
    late: bool,
    /// The person picked it.
    chosen: bool,
    /// What is played of it.
    pub(super) plays: Option<Plays>,
    drawing: Option<Drawing>,
}
/// What is being drawn; it ends with this.
#[derive(Debug)]
struct Drawing {
    of: Option<usize>,
    stop: Arc<AtomicBool>,
}
impl Drop for Drawing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
/// `items` with what is seen best first, one person's after another's: another
/// picture, then one that only looks another way, then a clip, then what is only
/// called something else. What goes out comes last.
pub(super) fn sorted(items: Vec<Item>) -> Vec<Item> {
    let renamed = |item: &Item| !item.change.parts.is_empty() && item.change.parts.iter().all(|part| part.name == "Name");
    let rank = |item: &Item| match item.change.shows {
        _ if item.change.place.is_none() || renamed(item) => 3,
        Shows::Picture => 0,
        Shows::Look => 1,
        Shows::Clip => 2,
    };
    // Whose each is: how well the best of theirs is seen, and which was first.
    let mut whose: Vec<(bool, Vec<String>, u8)> = vec![];
    let person = |whose: &[(bool, Vec<String>, u8)], item: &Item| whose.iter().position(|(mine, by, _)| *mine == item.mine && same_people(by, &item.by));
    for item in &items {
        match person(&whose, item) {
            Some(at) => whose[at].2 = whose[at].2.min(rank(item)),
            None => whose.push((item.mine, item.by.clone(), rank(item))),
        }
    }
    let mut all: Vec<_> = items.into_iter().map(|item| {
        let at = person(&whose, &item).unwrap_or_default();
        ((item.mine, whose[at].2, at, rank(&item)), item)
    }).collect();
    all.sort_by_key(|(order, _)| *order);
    all.into_iter().map(|(_, item)| item).collect()
}
/// Where `items` are seen best: a composition and a time in it.
pub(super) fn best_seen(items: &[Item]) -> Option<(String, f64)> {
    let place = items.iter().find_map(|item| item.change.place.as_ref())?;
    Some((place.composition.clone(), place.at))
}
/// Of the longer side of the frames in a list, on a Retina screen: as large as
/// the panel shows one, for the same picture to become that.
const SMALL: u32 = 680;
/// The frame that stands for `state` in a list: where `seen` is, or else at
/// `stands`, which stays the same wherever the playhead goes, so what was
/// drawn once is there again.
pub(super) fn small(state: State, seen: Option<(String, f64)>, stands: f64) -> Want {
    let (composition, time) = seen.map_or((None, stands), |(composition, at)| (Some(composition), at));
    Want { state, composition, time, longest: SMALL }
}
impl Compared {
    pub fn new(ratio: f64) -> Self {
        Self { ratio, ..Self::default() }
    }
    /// What there is to look at. It opens on what is seen best.
    pub fn read(&mut self, states: [Option<State>; 2], items: Vec<Item>) {
        self.read_asked(states, Asks::default(), vec![], items);
    }
    /// The same, with what is asked first: `asked` shows each of `asks`.
    pub(super) fn read_asked(&mut self, states: [Option<State>; 2], asks: Asks, asked: Vec<Item>, items: Vec<Item>) {
        self.pairs.clear();
        (self.stands_in, self.whole) = (None, None);
        for (at, _) in asked.iter().enumerate().filter(|(_, item)| matches!(item.of, Some([None, None]))) {
            let [before, after] = clashes::values(&asks, at).map(Frame::Words);
            self.pairs.insert(Some(at), Pair { before, after, lacks: None, stands: None });
        }
        self.states = states;
        self.items = Some(asked.into_iter().chain(sorted(items)).collect());
        self.asks = (asks.len() > 0).then_some(asks);
        self.lit = self.best();
    }
    /// The clash the `of`th change is, if it is one.
    fn asked(&self, of: Option<usize>) -> Option<(&Asks, usize)> {
        let of = of?;
        self.asks.as_ref().filter(|asks| of < asks.len()).map(|asks| (asks, of))
    }
    /// Said of the one shown, where the pictures can't.
    pub(super) fn about(&self) -> Option<String> {
        let (asks, at) = self.asked(self.showing())?;
        asks.about(at)
    }
    /// Whether everything that is asked is chosen.
    pub(super) fn settled(&self) -> bool {
        self.asks.as_ref().is_none_or(Asks::all_chosen)
    }
    /// Opened again, it opens where it did at first.
    pub fn afresh(&mut self) {
        (self.lit, self.chosen) = (self.best(), false);
    }
    /// Nobody looks at it any more: only what was read of it stays.
    pub(super) fn put_by(&mut self) {
        self.pairs.retain(|_, pair| matches!(pair.after, Frame::Words(_)));
        (self.drawn, self.late, self.plays) = (None, false, None);
        self.leave_off();
        self.afresh();
    }
    /// Ends what is drawn for it.
    pub(super) fn leave_off(&mut self) {
        self.drawing = None;
    }
    /// Back to what it opens on; whether that is another change.
    fn leave(&mut self) -> bool {
        let was = self.lit;
        self.afresh();
        self.lit != was
    }
    fn pair_of(&self, of: Option<usize>) -> Option<&Pair> {
        self.pairs.get(&of).or_else(|| self.stands_in.as_ref().filter(|(at, _)| of == *at).map(|(_, pair)| pair))
    }
    /// The change that is shown: what was picked, once there are pictures of it.
    fn showing(&self) -> Option<usize> {
        if self.live() {
            return self.lit;
        }
        if self.late || self.pair_of(self.drawn).is_some() { self.drawn } else { self.lit }
    }
    /// It has something to show.
    pub(super) fn shown(&self) -> bool {
        self.late || self.pair_of(self.drawn).is_some() || self.nothing()
    }
    /// What is picked is drawn, or there is nothing of it to draw.
    pub fn ready(&self) -> bool {
        self.live() || self.pair_of(self.lit).is_some() || self.nothing()
    }
    /// What is seen is played, and needs no pictures.
    pub(super) fn live(&self) -> bool {
        self.plays.as_ref().is_some_and(|plays| plays.live)
    }
    /// The changes seen in `composition` between the same two as the one that
    /// shows, in the order of its marks.
    fn seen_in(&self, composition: &str) -> Vec<usize> {
        let own = |at: Option<usize>| at.and_then(|at| self.items().get(at)).is_some_and(|item| item.of.is_some());
        let shows = own(self.showing());
        let there = |at: &usize| own(Some(*at)) == shows && self.asked(Some(*at)).is_none();
        let seen = self.items().iter().enumerate().filter(|(_, item)| item.change.place.as_ref().is_some_and(|place| place.composition == composition));
        seen.map(|(at, _)| at).filter(there).collect()
    }
    /// Where what shows is, as it is played or in its pictures.
    fn stands(&self) -> Option<&Stands> {
        let shows = self.showing();
        let drawn = || self.pair_of(shows)?.stands.as_ref();
        self.plays.as_ref().map(|plays| &plays.stands).or_else(drawn).filter(|_| self.asked(shows).is_none())
    }
    /// What the pictures are of, to be played; `None` where two are to choose
    /// from, or neither can be.
    pub fn film(&self, t: &Tokens) -> Option<Film> {
        let (shows, stands) = (self.showing(), self.stands()?);
        let (plays, live) = self.plays.as_ref().map_or((false, false), |plays| (plays.plays, plays.live));
        let seen = self.seen_in(&stands.composition);
        let mark = |at: &usize| {
            let change = &self.items()[*at].change;
            let (Row { name, detail, .. }, place) = (row(change), change.place.as_ref());
            place.map(|place| Mark { at: place.at, runs: [place.from, place.to], name: format!("{name} · {detail}"), fill: colour(change).color(t) })
        };
        Some(Film {
            length: stands.length,
            at: stands.at,
            plays,
            live,
            marks: seen.iter().filter_map(mark).collect(),
            lit: shows.and_then(|shows| seen.iter().position(|at| *at == shows)),
        })
    }
    /// What is to be played for what shows: between which two, and from where.
    pub(super) fn to_play(&self) -> Option<([Option<State>; 2], Stands)> {
        Some((self.between(), self.stands()?.clone()))
    }
    /// The two that what shows is seen between.
    pub(super) fn between(&self) -> [Option<State>; 2] {
        self.states(self.showing())
    }
    /// Where the picked change is seen.
    pub(super) fn picked(&self) -> Option<(String, f64)> {
        self.place_of(Some(self.lit?))
    }
    /// Picks the change of the `n`th mark.
    pub(super) fn pick_mark(&mut self, n: usize) {
        let at = self.stands().and_then(|stands| self.seen_in(&stands.composition).get(n).copied());
        if at.is_some() {
            (self.lit, self.chosen) = (at, true);
        }
    }
    /// Nobody's change is looked at, while it plays.
    pub(super) fn unpick(&mut self) {
        (self.lit, self.chosen) = (None, true);
    }
    /// It is read, and there is nothing of it to draw.
    fn nothing(&self) -> bool {
        self.items.is_some() && self.states(self.lit)[1].is_none()
    }
    /// Where the `of`th change is seen, or all of it.
    fn place_of(&self, of: Option<usize>) -> Option<(String, f64)> {
        let place = of.and_then(|of| self.items().get(of)?.change.place.as_ref());
        place.map(|place| (place.composition.clone(), place.at)).or_else(|| self.whole.clone().filter(|_| of.is_none()))
    }
    /// The small pictures that can stand in for what it opens on, and for which
    /// change.
    pub(super) fn small(&self) -> Option<(Option<usize>, [Option<Want>; 2])> {
        let at = self.best();
        let one = at.map(|at| &self.items()[at].change);
        if one.is_some_and(|change| self.asks.is_some() || change.shows == Shows::Clip) {
            return None;
        }
        let place = self.place_of(at)?;
        let want = |state: Option<State>| Some(small(state?, Some(place.clone()), 0.));
        let states = self.states(at);
        states[1].is_some().then(|| (at, states.map(want)))
    }
    /// Has it open on all of it, where a picture shows what is new.
    pub(super) fn open_whole(&mut self) {
        let seen = |item: &&Item| item.change.shows != Shows::Clip || item.change.layer_type.as_deref() != Some("audio");
        let seen: Vec<Item> = self.items().iter().filter(seen).cloned().collect();
        if self.asks.is_none() && self.has_two() {
            self.whole = best_seen(&seen);
            self.lit = self.best();
        }
    }
    /// Has those that are drawn already stand in; `None` where one isn't.
    pub(super) fn stand_in(&mut self, versions: &Versions) -> Option<()> {
        let (at, wants) = self.small()?;
        let [before, after] = wants.map(|want| match want {
            None => Some(Frame::Drawing),
            Some(want) => Some(Frame::Drawn(Picture(versions.kept_frame(&want)?.png))),
        });
        let (states, place) = (self.states(at), self.place_of(at));
        let stands = place.and_then(|place| stands(versions, &states, place));
        let pair = Pair { before: before?, after: after?, lacks: None, stands };
        self.stands_in = pair.differs().then_some((at, pair));
        self.stands_in.as_ref().map(|_| ())
    }
    /// Draws them for that.
    pub(super) fn draw_small(&self, versions: &Versions, stop: &(dyn Fn() -> bool + Sync)) {
        for want in self.small().into_iter().flat_map(|(_, wants)| wants).flatten() {
            let _ = versions.frame(&want, stop);
        }
    }
    fn states(&self, of: Option<usize>) -> [Option<State>; 2] {
        of.and_then(|of| self.items().get(of)?.of.as_ref()).unwrap_or(&self.states).clone()
    }
    /// There is something to compare with.
    pub(super) fn has_two(&self) -> bool {
        self.states[0].is_some()
    }
    /// Draws what it opens on, and the first of what it asks after that, for
    /// it to be there then.
    pub(super) fn keep(&self, versions: &Versions, now: f64, room: Room, stop: &(dyn Fn() -> bool + Sync)) {
        let asks = self.asks.as_ref().map_or(0, Asks::len).min(3);
        for of in std::iter::once(self.lit).chain((0..asks).map(Some)) {
            let states = self.states(of);
            if states[1].is_some() {
                pair(versions, states, of.and_then(|of| self.items().get(of)), (self.whole.clone(), now), room, stop);
            }
        }
    }
    /// Nothing of it can be read.
    pub fn failed(&mut self, why: String) {
        let why = Frame::Missing(why);
        self.pairs.insert(None, Pair { before: why.clone(), after: why, lacks: None, stands: None });
    }
    pub fn items(&self) -> &[Item] {
        self.items.as_deref().unwrap_or_default()
    }
    /// The change to open on: what is still asked, or the first there is, but
    /// one that turned out to look the same.
    fn best(&self) -> Option<usize> {
        if let Some(asks) = &self.asks {
            return asks.open_from(0).or(Some(0));
        }
        if self.whole.is_some() {
            return None;
        }
        let same = |at: usize| self.pairs.get(&Some(at)).is_some_and(|pair| !pair.differs());
        self.items().iter().enumerate().position(|(at, item)| item.change.place.is_some() && !same(at))
    }
    /// The change to draw next: the picked one, then with `ahead` the others
    /// from the top, so that stepping through them never waits.
    fn next(&self, ahead: bool) -> Option<Option<usize>> {
        if !self.pairs.contains_key(&self.lit) {
            return Some(self.lit);
        }
        let next = (0..self.items().len().min(FEW)).find(|at| !self.pairs.contains_key(&Some(*at)));
        next.filter(|_| ahead).map(Some)
    }
    fn drew(&mut self, at: Option<usize>, pair: Pair) {
        self.drawing = None;
        let differs = pair.differs();
        self.pairs.insert(at, pair);
        // It opens on a change there is something to see of.
        if !self.chosen && self.lit == at && at.is_some() && !differs && self.asks.is_none() {
            self.lit = self.best().or(self.lit);
            self.chosen = self.pairs.contains_key(&self.lit);
        }
    }
    /// Picks the `line`th row, or the next of the many it stands for; whether
    /// that is another change.
    pub fn pick(&mut self, line: usize) -> bool {
        let Some(line) = parts(self.items(), self.asks.as_ref(), self.lit).into_iter().flat_map(|part| part.lines).nth(line) else { return false };
        let at = self.lit.and_then(|lit| line.items.iter().position(|one| *one == lit));
        let next = Some(line.items[at.map_or(0, |at| (at + 1) % line.items.len())]);
        self.chosen = true;
        std::mem::replace(&mut self.lit, next) != next
    }
    /// Keeps `side` of the clash whose pictures show: that clash, and the next
    /// one nothing is chosen for.
    fn choose(&mut self, side: Keep) -> Option<(super::conflict_sheet::Clash, Option<usize>)> {
        let at = self.asked(self.drawn)?.1;
        let asks = self.asks.as_mut()?;
        let clash = asks.choose(at, side)?.clone();
        (self.lit, self.chosen) = (Some(at), true);
        Some((clash, asks.open_from(at)))
    }
    /// The rows, each person's under what `heading` calls them where there is
    /// more than one, and which of them is lit.
    pub fn groups(&self, whose: impl Fn(&Part) -> Group) -> (Vec<Group>, Option<usize>) {
        let lit = self.showing();
        let parts = parts(self.items(), self.asks.as_ref(), lit);
        let lit = lit.and_then(|lit| {
            parts.iter().flat_map(|part| &part.lines).position(|line| line.items.contains(&lit))
        });
        let several = parts.len() > 1;
        let group = |part: Part| {
            let whose = whose(&part);
            let of = part.lines.iter().flat_map(|line| &line.items).map(|at| &self.items()[*at].change).collect::<Vec<_>>();
            Group {
                heading: match &self.asks {
                    Some(asks) if part.asked => asks.heading.map(Into::into),
                    _ => whose.heading.clone().filter(|_| several),
                },
                about: tally(&of),
                rows: part.lines.into_iter().map(|line| line.row).collect(),
                ..whose
            }
        };
        (parts.into_iter().map(group).collect(), lit)
    }
    /// What shows follows what is picked, once all of that is there: never one
    /// change's row, or its before, beside another's after.
    pub fn follow(&mut self) {
        if self.pair_of(self.lit).is_some() {
            (self.drawn, self.late) = (self.lit, false);
        }
        if let Some(Plays { stands, live: true, .. }) = &self.plays {
            // A picture's own shape is a pixel off it.
            if (stands.ratio / self.ratio - 1.).abs() > 0.02 {
                self.ratio = stands.ratio;
            }
        } else if let Some(Pair { after: Frame::Drawn(picture), .. }) = self.pair_of(self.drawn) {
            // A small one is a pixel off at most: nothing moves for that.
            let other = picture.ratio().filter(|ratio| (ratio / self.ratio - 1.).abs() > 0.01);
            self.ratio = other.unwrap_or(self.ratio);
        }
    }
    /// It shows at once, and its pictures as they come.
    pub(super) fn at_once(&mut self) {
        if !self.ready() {
            self.go_ahead();
        }
    }
    /// It took too long: what is picked shows, and its pictures as they come.
    fn go_ahead(&mut self) {
        (self.drawn, self.late) = (self.lit, true);
    }
    pub fn sides(&self, before: &str, after: &str, t: &Tokens) -> Vec<Side> {
        let none = Pair::default();
        let (shows, none) = (self.showing(), &none);
        let pair = self.pair_of(shows).unwrap_or(none);
        let own = shows.and_then(|at| self.items().get(at)).is_some_and(|item| item.mine && item.of.is_some());
        let (before, after) = if own { ("Before", "Now") } else { (before, after) };
        let mut sides = vec![side_of(before, &pair.before, t), side_of(after, &pair.after, t)];
        // What plays may be of a change that isn't drawn: it lacks what the
        // others of its composition do.
        let film = self.plays.as_ref().filter(|plays| plays.live).map(|plays| &plays.stands.composition);
        let same = |pair: &&Pair| pair.stands.as_ref().map(|stands| &stands.composition) == film;
        let lacks = if film.is_some() { self.pairs.values().filter(same).find_map(|pair| pair.lacks.clone()) } else { pair.lacks.clone() };
        sides[1].note = lacks.unwrap_or_default();
        if let Some((asks, at)) = self.asked(shows) {
            asks.label(at, &mut sides);
        }
        sides
    }
    /// The later one alone.
    pub fn one(&self, caption: &str, t: &Tokens) -> Vec<Side> {
        self.sides("", caption, t).split_off(1)
    }
}
/// Whose the pictures being drawn are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// What a push or a pull changes.
    Sync,
    /// The `n`th branch.
    Branch(usize),
    /// The `n`th version of the history.
    Version(usize),
}
/// How long a choice is seen before the next clash comes.
const SEEN: std::time::Duration = std::time::Duration::from_millis(350);
/// The longest a panel waits for its pictures before it opens without.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(150);
/// And before it goes on to what was picked: what is shown is whole for as
/// long, so that is only for a picture that doesn't come at all.
const LONGEST: std::time::Duration = std::time::Duration::from_secs(6);
/// What waits for its pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits {
    /// The panel, to open.
    Panel,
    /// What was picked, while what was shown before still is.
    Picked,
}
impl Controller {
    /// What is compared at `place`, by what it is drawn, and whether all of it
    /// is wanted and not just what is picked.
    pub(super) fn compared(&mut self, place: Place) -> Option<(&mut Compared, Option<Versions>, bool)> {
        let playing = self.sync.playing.as_ref().filter(|playing| playing.is_of(place));
        let (two, versions, ahead) = match place {
            Place::Sync => self.sync.panel.as_mut().map(|panel| panel.compared()),
            Place::Branch(n) => self.sync.branches.as_mut()?.compared(n),
            Place::Version(n) => self.sync.history.as_mut()?.compared(n),
        }?;
        two.plays = playing.map(Playing::plays);
        Some((two, versions, ahead))
    }
    /// The same, as what is seen of it now follows what is picked.
    pub(super) fn follow_compared(&mut self, place: Place) {
        if let Some((two, ..)) = self.compared(place) {
            two.follow();
        }
    }
    pub(super) fn show_compared(&mut self, place: Place) {
        match place {
            Place::Sync => self.show_changes(),
            Place::Branch(_) => self.show_branches(),
            Place::Version(_) => self.show_history(),
        }
    }
    /// Picks the `line`th row of the panel of `place`.
    pub(super) fn look_in(&mut self, place: Place, line: usize, cx: &mut Context<Self>) {
        self.sync.next = None;
        if self.compared(place).is_some_and(|(two, ..)| two.pick(line)) {
            self.show_with_pictures(place, Waits::Picked, cx);
        }
    }
    /// Shows again what it opened on: nobody's changes are looked at any more.
    pub(super) fn look_away(&mut self, place: Place, cx: &mut Context<Self>) {
        self.sync.next = None;
        if self.compared(place).is_some_and(|(two, ..)| two.leave()) {
            self.show_with_pictures(place, Waits::Picked, cx);
        }
    }
    /// Shows what is picked at `place` once its pictures are there, and until
    /// then what was shown before.
    pub(super) fn show_with_pictures(&mut self, place: Place, waits: Waits, cx: &mut Context<Self>) {
        self.hold_open(place, waits, cx);
        self.show_compared(place);
        self.draw_compared(place, cx);
    }
    /// Keeps the first or the `other` side of the clash that is shown there,
    /// `of` the merge of a branch or of a pull, and goes on to the next one
    /// once that was seen.
    pub(super) fn keep_in(&mut self, place: Place, other: bool, of: Option<BranchId>, cx: &mut Context<Self>) {
        let side = if other { Keep::Theirs } else { Keep::Mine };
        let Some((clash, next)) = self.compared(place).and_then(|(two, ..)| two.choose(side)) else { return };
        self.sync.chosen.keep(of, &clash, side);
        self.sync.next = next.map(|next| {
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                cx.background_executor().timer(SEEN).await;
                let _ = this.update(cx, |v, cx| v.look_in(place, next, cx));
            })
        });
        self.show_compared(place);
        self.draw_compared(place, cx);
    }
    /// The button was pressed before everything was chosen: shows what isn't,
    /// or points at that where it is shown.
    pub(super) fn ask_undecided(&mut self, place: Place, cx: &mut Context<Self>) {
        let Some((two, ..)) = self.compared(place) else { return };
        let Some(open) = two.asks.as_ref().and_then(|asks| asks.open_from(0)) else { return };
        if two.asked(two.showing()).is_some_and(|(asks, at)| asks.open_from(at) == Some(at)) {
            return self.host.borrow().point_at_choice();
        }
        self.look_in(place, open, cx);
    }
    /// Has the panel of `place` stay as it is, or closed, until what it shows
    /// next is drawn, or without that where it takes long.
    pub(super) fn hold_open(&mut self, place: Place, waits: Waits, cx: &mut Context<Self>) {
        self.sync.held = Some((place, waits, cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(if waits == Waits::Panel { PATIENCE } else { LONGEST }).await;
            let _ = this.update(cx, |v, _| {
                if v.sync.held.take_if(|(held, ..)| *held == place).is_some() {
                    if let Some((two, ..)) = v.compared(place).filter(|_| waits != Waits::Panel) {
                        two.go_ahead();
                    }
                    v.show_compared(place);
                }
            });
        })));
    }
    /// The time in the composition that stands for all of it in a list.
    pub(super) fn stands(&self) -> f64 {
        (self.duration() / 3.).floor()
    }
    /// Whether the panel of `place` still waits.
    pub(super) fn held(&mut self, place: Place) -> bool {
        let waits = self.sync.held.as_ref().is_some_and(|(held, ..)| *held == place)
            && self.compared(place).is_some_and(|(two, versions, _)| versions.is_some() && !two.ready());
        if !waits {
            self.sync.held = None;
        }
        waits
    }
    /// Draws what isn't yet, the picked change first, one pair after another.
    pub(super) fn draw_compared(&mut self, place: Place, cx: &mut Context<Self>) {
        let now = self.time();
        let waits = self.sync.held.is_some() || self.host.borrow().versions_open();
        // What plays has the machine, and shows more than they would.
        let Some((of, versions, ahead)) = self.compared(place).filter(|(of, ..)| !of.live()) else { return };
        #[cfg(debug_assertions)]
        if versions.is_none() {
            let shown = of.lit.and_then(|lit| of.items().get(lit));
            let pair = super::fake_project::pair(shown, pm_shell::versions::room(0.).0);
            of.pairs.insert(of.lit, pair);
            return self.show_compared(place);
        }
        let Some(versions) = versions else { return };
        versions.waited_for(waits);
        let Some(next) = of.next(ahead) else { return };
        let states = of.states(next);
        if states[1].is_none() {
            return;
        }
        if of.drawing.as_ref().is_some_and(|drawing| drawing.of == next || next != of.lit) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        of.drawing = Some(Drawing { of: next, stop: stop.clone() });
        let shown = next.and_then(|at| of.items().get(at)).cloned();
        let room = pm_shell::versions::room(of.ratio);
        let now = (of.whole.clone(), now);
        let ends = stop.clone();
        // What stands there waits for no small picture of a list.
        let versions = if waits && ahead && next == of.lit { versions.first() } else { versions };
        let work = cx.background_spawn(async move {
            pair(&versions, states, shown.as_ref(), now, room, &|| ends.load(Ordering::Relaxed))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let pair = work.await;
            let _ = this.update(cx, |v, cx| {
                let Some((of, ..)) = v.compared(place).filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                of.drew(next, pair);
                v.show_compared(place);
                v.draw_compared(place, cx);
            });
        })
        .detach();
    }
}

/// The picture `want` asks for, where `shown` stands in it, and what it lacks.
pub(super) fn draw(versions: &Versions, want: &Want, stop: &(dyn Fn() -> bool + Sync)) -> (Frame, Option<String>) {
    let missing = |why: &str| (Frame::Missing(why.into()), None);
    let frame = match versions.frame(want, stop) {
        Ok(frame) => frame,
        Err(NoFrame::Stopped) => return (Frame::Drawing, None),
        Err(NoFrame::NoComposition) => return missing("Not in this version"),
        Err(NoFrame::Failed(_)) => return missing("No picture of this version"),
    };
    let lacks = match (frame.clips, frame.fonts.as_slice(), frame.extensions.as_slice()) {
        (Some(clips), ..) => Some(format!("without {clips}, not here yet")),
        (None, [font], _) => Some(format!("without the font {font}")),
        (None, [_, ..], _) => Some("without some of its fonts".into()),
        (None, [], []) => None,
        (None, [], [one]) => Some(format!("without its own {}", super::extensions::called(one))),
        (None, [], _) => Some("without some of its extensions".into()),
    };
    (Frame::Drawn(Picture(frame.png)), lacks)
}
/// What a pair is drawn for: how wide a clip's stretch is and a frame in it, in
/// points, and the longer side of a picture, in pixels.
pub(super) type Room = ((f64, f64), u32);
/// Both sides of `shown`, or of the project where `whole` is, or else at `now`. One that needn't be
/// finished has a side that is still drawn.
fn pair(versions: &Versions, [was, is]: [Option<State>; 2], shown: Option<&Item>, (whole, now): (Option<(String, f64)>, f64), (room, longest): Room, stop: &(dyn Fn() -> bool + Sync)) -> Pair {
    let place = shown.and_then(|item| item.change.place.clone()).map(|place| (place.composition, place.at));
    let place = place.or(whole.filter(|_| shown.is_none()));
    let (composition, time) = place.map_or((None, now), |(composition, at)| (Some(composition), at));
    let want = |state: State| Want { state, composition: composition.clone(), time, longest };
    let at = composition.clone().or_else(|| versions.composition()).map(|composition| (composition, time));
    let states = [was.clone(), is.clone()];
    let stands = at.and_then(|at| stands(versions, &states, at));
    if let (Some(item), Some(was), Some(is)) = (shown.filter(|item| item.change.shows == Shows::Clip), &was, &is)
        && let Some(around) = stretch(&item.change)
    {
        let clip = |state: &State| versions.clip(&want(state.clone()), &item.change.id, around, room, stop);
        return match (clip(was), clip(is)) {
            (Ok(mut was), Ok(mut is)) => {
                apart(&mut was, &mut is);
                let here = [&was, &is].into_iter().flatten().all(|clip| clip.here);
                let lacks = (!here).then(|| "its sound isn’t here yet".to_owned());
                Pair { before: Frame::Clip(was), after: Frame::Clip(is), lacks, stands }
            }
            (Err(NoFrame::Stopped), _) | (_, Err(NoFrame::Stopped)) => Pair::default(),
            (Err(why), _) | (_, Err(why)) => {
                let why = Frame::Missing(why.to_string());
                Pair { before: why.clone(), after: why, lacks: None, stands: None }
            }
        };
    }
    let (after, lacks) = is.map(|is| draw(versions, &want(is), stop)).unwrap_or_default();
    let (before, less) = was.map(|was| draw(versions, &want(was), stop)).unwrap_or_default();
    Pair { before, after, lacks: lacks.or(less), stands }
}
/// Where `states` are to be played from, to see what is at a moment of a
/// composition in them; `None` where the later one doesn't have it.
pub(super) fn stands(versions: &Versions, [was, is]: &[Option<State>; 2], (composition, at): (String, f64)) -> Option<Stands> {
    let shape = |state: &Option<State>| versions.shape(state.as_ref()?, &composition);
    let (was, is) = (shape(was), shape(is));
    let ratio = is.or(was)?.1;
    let length = was.into_iter().chain(is).map(|(length, _)| length).reduce(f64::max).filter(|length| *length > 0.)?;
    Some(Stands { at: at.clamp(0., length), length, ratio, composition })
}
/// Whether both are of the same two.
pub(super) fn same_two(one: &[Option<State>; 2], other: &[Option<State>; 2]) -> bool {
    one.iter().zip(other).all(|two| match two {
        (Some(State::Version(one)), Some(State::Version(other))) => one == other,
        (Some(State::Files(one)), Some(State::Files(other))) => Arc::ptr_eq(one, other),
        (Some(State::Open), Some(State::Open)) | (None, None) => true,
        _ => false,
    })
}
/// How loud each is shows where they aren't the same: by the line of it, and
/// the louder one's sound stands higher.
fn apart(was: &mut Option<Clip>, is: &mut Option<Clip>) {
    use pm_panel_timeline::level::{fader_position, gain_db};
    let (Some(was), Some(is)) = (was, is) else { return };
    let loudest = was.gain.max(is.gain);
    if was.gain == is.gain || loudest <= 0. {
        return;
    }
    for clip in [was, is] {
        clip.strip.level = Some(fader_position(gain_db(clip.gain)));
        // As peaks are drawn: by their root.
        let height = (clip.gain / loudest).sqrt() as f32;
        clip.strip.wave.iter_mut().flatten().flatten().for_each(|peak| *peak *= height);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn change(name: &str, line: &str, layer: &str) -> Change {
        Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some(layer.into()),
            id: name.into(),
            name: name.into(),
            line: line.into(),
            said: vec![],
            parts: vec![],
            place: None,
            spans: [None; 2],
            shows: Shows::Picture,
        }
    }
    #[test]
    fn it_opens_on_the_first_change_a_picture_shows() {
        let place = |at: f64| pm_kernel::project_changes::Place { composition: "main".into(), composition_name: "Main".into(), from: at, to: at + 1., at };
        let of = |name: &str, shows| {
            let mut change = change(name, name, "video");
            (change.shows, change.place) = (shows, Some(place(1.)));
            Item::new(change, vec![], false)
        };
        let drawn = |after: u8| Pair {
            before: Frame::Drawn(Picture(Arc::new(vec![1]))),
            after: Frame::Drawn(Picture(Arc::new(vec![after]))),
            ..Pair::default()
        };
        let mut two = Compared::default();
        let ana = |item: Item| Item { by: vec!["Ana".into()], ..item };
        let mine = Item { mine: true, ..of("Credit", Shows::Picture) };
        two.read([None, Some(State::Open)], vec![mine, of("Theme", Shows::Clip), ana(of("Grade", Shows::Look)), ana(of("Title", Shows::Picture))]);
        let names: Vec<&str> = two.items().iter().map(|item| item.change.name.as_str()).collect();
        assert_eq!(names, ["Title", "Grade", "Theme", "Credit"]);
        assert_eq!(two.next(false), Some(Some(0)));
        // Nothing is seen of the title, so it goes on to the grade.
        two.drew(Some(0), drawn(1));
        assert_eq!(two.next(false), Some(Some(1)));
        two.drew(Some(1), drawn(2));
        assert_eq!((two.lit, two.next(false), two.next(true)), (Some(1), None, Some(Some(2))));
        // What was picked stays, and its pictures come both at once.
        two.follow();
        assert!(two.pick(2) && !two.pick(2));
        two.follow();
        assert_eq!((two.lit, two.drawn), (Some(2), Some(1)));
        // The row that is lit is the one whose pictures show.
        assert_eq!((two.groups(|_| Group::default()).1, two.ready()), (Some(1), false));
        two.drew(Some(2), drawn(1));
        two.follow();
        assert_eq!((two.lit, two.drawn), (Some(2), Some(2)));
        assert_eq!((two.groups(|_| Group::default()).1, two.ready()), (Some(2), true));
        two.read([None, None], vec![of("Theme", Shows::Clip)]);
        assert_eq!(two.lit, Some(0));
    }
    /// Two titles and a grade in one composition, a title in another, and a
    /// file that stands nowhere.
    fn with_places() -> Compared {
        let of = |name: &str, shows, place: Option<(&str, f64)>| {
            let mut change = change(name, &format!("{name}: moved"), "text");
            let place = place.map(|(composition, at)| pm_kernel::project_changes::Place {
                composition: composition.into(), composition_name: composition.into(), from: at - 1., to: at + 1., at,
            });
            (change.shows, change.place) = (shows, place);
            Item::new(change, vec![], false)
        };
        let mut two = Compared::new(16. / 9.);
        two.read([Some(State::Files(Arc::default())), Some(State::Open)], vec![
            of("Title", Shows::Picture, Some(("main", 5.))),
            of("Intro", Shows::Picture, Some(("intro", 2.))),
            of("Subtitle", Shows::Picture, Some(("main", 8.))),
            of("Grade", Shows::Look, Some(("main", 3.))),
            of("Pier.mov", Shows::Picture, None),
        ]);
        two
    }
    fn at(composition: &str, at: f64) -> Stands {
        Stands { composition: composition.into(), at, length: 12., ratio: 16. / 9. }
    }
    fn drawn_at(stands: Stands) -> Pair {
        let drawn = |picture: u8| Frame::Drawn(Picture(Arc::new(vec![picture])));
        Pair { before: drawn(1), after: drawn(2), lacks: None, stands: Some(stands) }
    }
    #[test]
    fn a_film_has_a_mark_at_every_change_of_the_composition_it_is_of() {
        let mut two = with_places();
        assert_eq!(two.film(pm_shell::scale()), None, "nothing is known of it yet");
        two.drew(Some(0), drawn_at(at("main", 5.)));
        two.follow();
        let film = two.film(pm_shell::scale()).unwrap();
        assert_eq!((film.length, film.at, film.plays, film.live, film.lit), (12., 5., false, false, Some(0)));
        assert_eq!(film.marks.iter().map(|mark| (mark.name.as_str(), mark.at)).collect::<Vec<_>>(), [("Title · Moved", 5.), ("Subtitle · Moved", 8.), ("Grade · Moved", 3.)]);
        assert_eq!(film.marks[0].runs, [4., 6.]);
        // A mark picks its change, whose pictures are drawn before it shows.
        two.pick_mark(1);
        assert_eq!((two.items()[two.lit.unwrap()].change.name.as_str(), two.film(pm_shell::scale()).unwrap().lit), ("Subtitle", Some(0)));
        two.drew(two.lit, drawn_at(at("main", 8.)));
        two.follow();
        assert_eq!((two.film(pm_shell::scale()).unwrap().lit, two.film(pm_shell::scale()).unwrap().at), (Some(1), 8.));
        // One in another composition is in another film.
        two.pick(1);
        two.drew(two.lit, drawn_at(at("intro", 2.)));
        two.follow();
        assert_eq!(two.film(pm_shell::scale()).unwrap().marks.iter().map(|mark| mark.name.as_str()).collect::<Vec<_>>(), ["Intro · Moved"]);
        // What stands nowhere is of no film.
        two.pick(4);
        two.drew(two.lit, Pair { stands: None, ..drawn_at(at("main", 0.)) });
        two.follow();
        assert_eq!(two.film(pm_shell::scale()), None);
    }
    #[test]
    fn while_it_plays_what_is_picked_shows_at_once_and_nothing_is_drawn() {
        let mut two = with_places();
        two.drew(Some(0), Pair { lacks: Some("without Pier.mov, not here yet".into()), ..drawn_at(at("main", 5.)) });
        two.follow();
        let ratio = two.ratio;
        two.plays = Some(Plays { stands: at("main", 7.25), plays: true, live: true });
        two.pick(2);
        two.follow();
        assert!(two.ready());
        let film = two.film(pm_shell::scale()).unwrap();
        assert_eq!((film.at, film.plays, film.live, film.lit), (7.25, true, true, Some(1)));
        assert_eq!((two.groups(|_| Group::default()).1, two.picked(), two.ratio), (Some(2), Some(("main".into(), 8.)), ratio));
        // It still says what isn't seen of it.
        assert_eq!(two.sides("Main", "After", pm_shell::scale())[1].note, "without Pier.mov, not here yet");
        // Pressed again nothing is lit, and it plays on.
        two.unpick();
        assert_eq!((two.film(pm_shell::scale()).unwrap().lit, two.film(pm_shell::scale()).unwrap().at, two.picked()), (None, 7.25, None));
        assert!(same_two(&two.between(), &two.between()));
        assert!(!same_two(&two.between(), &[None, Some(State::Open)]));
    }
    #[test]
    fn a_change_of_time_is_shown_on_one_scale_with_all_of_both() {
        let mut clip = change("Pier.mov", "Pier.mov: shorter", "video");
        clip.spans = [Some([10., 20.]), Some([10., 15.])];
        assert_eq!(stretch(&clip), Some([9.6, 20.4]));
        // However little it is: 3.4 s are as much of 3.92 s as they are.
        clip.spans = [Some([4., 7.92]), Some([4., 7.4])];
        let [from, to] = stretch(&clip).unwrap();
        assert!(from < 4. && to > 7.92);
        clip.spans = [None, Some([1., 1.])];
        assert_eq!(stretch(&clip), None);
    }
    #[test]
    fn the_quieter_of_two_sounds_stands_lower_and_two_alike_say_nothing() {
        let clip = |gain| Some(Clip {
            label: pm_panel_timeline::render::Label::Green,
            strip: pm_shell::versions::Strip { wave: Some(vec![vec![0.6]]), ..Default::default() },
            gain,
            here: true,
        });
        let (mut was, mut is) = (clip(1.), clip(0.25));
        apart(&mut was, &mut is);
        let (was, is) = (was.unwrap().strip, is.unwrap().strip);
        assert_eq!((was.wave, is.wave), (Some(vec![vec![0.6]]), Some(vec![vec![0.3]])));
        assert!(was.level > is.level && is.level > Some(0.));
        let (mut was, mut is) = (clip(1.), clip(1.));
        apart(&mut was, &mut is);
        assert_eq!((was.unwrap().strip.level, is.unwrap().strip.level), (None, None));
    }
    #[test]
    fn a_change_reads_as_what_it_is_of_and_what_was_done() {
        let said = |change: Change| {
            let Row { icon, name, detail } = row(&change);
            (icon, name, detail)
        };
        let is = |icon: &str, name: &str, detail: &str| (icon.to_owned(), name.to_owned(), detail.to_owned());
        assert_eq!(said(change("Pier.mp4", "Pier.mp4: 2 s shorter", "video")), is("film", "Pier.mp4", "2 s shorter"));
        assert_eq!(said(change("Title", "Title: new text", "text")), is("textformat", "Title", "New text"));
        let part = |name: &str, was: &str, is: &str| pm_kernel::project_changes::Part {
            kind: Kind::Changed,
            name: name.into(),
            values: Some([was.into(), is.into()]),
        };
        let mut title = change("Title", "Title: new text and larger text", "text");
        title.parts = vec![part("Text", "The Garden", "A Quiet Garden"), part("Size", "170", "190")];
        assert_eq!(said(title.clone()).2, "“A Quiet Garden”");
        title.line = "Title: larger text".into();
        assert_eq!(said(title).2, "Larger text");
        assert_eq!(said(change("Rig", "Something else", "null")), is("circle.dashed", "Rig", "Changed"));
    }
    #[test]
    fn whatever_a_change_is_of_its_row_has_a_picture() {
        let layers = [
            "video", "image", "audio", "text", "caption", "captions", "camera", "light", "null", "adjustment", "effect",
            "shader", "group", "shape", "composition", "model", "something new",
        ];
        let of = |about| Change { about, ..change("Rig", "Rig: moved", "null") };
        let rest = [About::Composition, About::File, About::Comment, About::Project, About::Extensions, About::Fonts];
        for change in layers.map(|kind| change("Rig", "Rig: moved", kind)).into_iter().chain(rest.map(of)) {
            let icon = row(&change).icon;
            assert!(pm_shell::icons::glyph(&icon).is_some(), "{icon}");
        }
    }
}
