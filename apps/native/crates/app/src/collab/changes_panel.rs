//! What a push would send and a pull would bring, as the panel under the
//! titlebar's button says and shows it: the words at once, what changed and
//! the pictures as they are read and drawn. All of it is from this Mac's own
//! history, and nothing is changed by looking.
use super::{avatars, conflict_sheet::counted};
use crate::{
    see_changes::Pulled,
    session::Controller,
    versions::{NoFrame, State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::{
    shared::Behind,
    wire::{Sha1, Uuid, avatar::Who, sync::WhoHas},
};
use pm_design::Tokens;
use pm_kernel::{
    project_changes::{About, Change, Kind},
    project_merge,
};
use pm_model::shared_tree::encode_name;
use pm_panel_timeline::changes::By;
use pm_project_history::{ObjectId, ProjectHistory};
use pm_shell::{
    avatar::{Avatar, Person, names},
    versions::{Group, Look, Picture, Row, Side, Spec},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Of a frame's longer side: what the panel shows it at, on a Retina screen.
pub const LONGEST: u32 = 1280;

/// What a press of the panel's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Push,
    Pull,
    /// Others and this person both changed it: pull, then push.
    Both,
    /// Everybody has the same version.
    Same,
}
impl Way {
    pub fn of(behind: usize, ahead: usize) -> Self {
        match (behind > 0, ahead > 0) {
            (true, true) => Self::Both,
            (true, false) => Self::Pull,
            (false, true) => Self::Push,
            (false, false) => Self::Same,
        }
    }
}

/// One side's picture as far as it is known.
#[derive(Clone, Debug, Default)]
pub enum Frame {
    #[default]
    Drawing,
    /// And where the change shown stands in it.
    Drawn(Picture, Option<[[f64; 2]; 4]>),
    /// Of a sound: how loud it is along the stretch shown.
    Heard(Vec<f32>),
    /// Why it can't be drawn.
    Missing(String),
}
/// One change, and who made it.
#[derive(Clone, Debug)]
pub struct Item {
    pub change: Change,
    /// `None`: this person.
    pub by: Option<String>,
}
impl Item {
    /// A sound shows as how loud it is: its two pictures would be the same.
    pub fn heard(&self) -> Option<[f64; 2]> {
        stretch(&self.change).filter(|_| self.change.layer_type.as_deref() == Some("audio"))
    }
    /// It runs at another time, or for longer or shorter.
    fn retimed(&self) -> bool {
        matches!(self.change.spans, [Some(was), Some(is)] if was != is)
    }
}
/// The stretch of the composition around when `change` runs in either version.
fn stretch(change: &Change) -> Option<[f64; 2]> {
    let spans = || change.spans.iter().flatten();
    let from = spans().map(|span| span[0]).reduce(f64::min)?;
    let to = spans().map(|span| span[1]).reduce(f64::max).filter(|to| *to > from)?;
    let room = (to - from) * 0.08;
    Some([(from - room).max(0.), to + room])
}
/// What is known of the two versions so far; the rest fills in.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Who else made what a pull brings, the newest first.
    pub by: Vec<Person>,
    /// Some of it this person made, on another Mac.
    pub elsewhere: bool,
    /// Everybody else in the project, `None` until the cloud said.
    pub others: Option<Vec<Person>>,
    /// Those of them known to have the newest version, and an older one.
    pub have: Vec<Person>,
    pub older: Vec<Person>,
    pub me: Option<Person>,
    /// What the branch is called, once it is read.
    pub branch: Option<String>,
    pub look: Look,
    /// `None` while they are read.
    pub theirs: Option<Vec<Item>>,
    pub mine: Option<Vec<Item>>,
    /// Only this person has the branch so far.
    pub first: bool,
    /// The cloud can't be reached, so nothing can go or come.
    pub offline: bool,
    pub before: Frame,
    pub after: Frame,
    pub ratio: f64,
    /// The change picked, counted through both people's.
    pub lit: Option<usize>,
    /// The one `before` and `after` are of: they follow once drawn.
    pub drawn: Option<usize>,
    /// Said beside the button.
    pub note: String,
    /// What the pictures lack of the versions.
    pub lacks: Option<String>,
    /// "5 min ago"
    pub when: String,
}
impl Known {
    fn items(&self) -> impl Iterator<Item = &Item> {
        self.theirs.iter().chain(&self.mine).flatten()
    }
    fn shown(&self) -> Option<&Item> {
        self.items().nth(self.lit?)
    }
    /// The colour `by`'s changes are marked in: their picture's.
    fn ink(&self, by: Option<&String>, t: &Tokens) -> Option<u32> {
        let who = match by {
            Some(name) => self.by.iter().find(|one| one.name == *name),
            None => self.me.as_ref(),
        };
        who?.avatar.ink(t.scheme == pm_design::Scheme::Dark)
    }
}
fn called(of: &[Person]) -> String {
    names(of.iter().map(|one| one.name.as_str()))
}

/// How many changes the list shows one by one; past that, the same thing done
/// to many is one row.
const FEW: usize = 12;
/// One row of the list and the changes it stands for.
struct Line {
    row: Row,
    items: Vec<usize>,
}
/// One person's part of the list.
struct Part {
    by: Option<String>,
    mine: bool,
    lines: Vec<Line>,
}
/// The list as the panel shows it: by person, theirs first.
fn parts(known: &Known) -> Vec<Part> {
    let theirs = known.theirs.as_ref().map_or(0, Vec::len);
    let many = known.items().count() > FEW;
    let mut out: Vec<Part> = vec![];
    let mut kinds = vec![];
    for (at, item) in known.items().enumerate() {
        let mine = at >= theirs;
        let part = out.iter().position(|part| part.mine == mine && part.by == item.by).unwrap_or_else(|| {
            out.push(Part { by: item.by.clone(), mine, lines: vec![] });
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
    let items: Vec<&Item> = known.items().collect();
    for line in out.iter_mut().flat_map(|part| &mut part.lines).filter(|line| line.items.len() > 1) {
        let one = known.lit.filter(|lit| line.items.contains(lit)).unwrap_or(line.items[0]);
        let change = &items[one].change;
        line.row.name = format!("{} and {} more", change.name, line.items.len() - 1);
        line.row.detail = kind(change).1;
    }
    out
}
/// What was done to what, without how much: "Moved later", "Shorter".
fn kind(change: &Change) -> (String, String) {
    let Row { icon, detail, .. } = row(change);
    let much = |word: &&str| !word.starts_with(|c: char| c.is_ascii_digit()) && !matches!(*word, "s" | "frame" | "frames");
    (icon, capital(&detail.split(' ').filter(much).collect::<Vec<_>>().join(" ")))
}
fn capital(words: &str) -> String {
    let mut letters = words.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

/// A picture as far as it is known, under `caption`.
pub fn side_of(caption: &str, frame: &Frame) -> Side {
    let mut side = Side { caption: caption.into(), ..Side::default() };
    match frame {
        Frame::Drawing => {}
        Frame::Drawn(picture, outline) => (side.picture, side.outline) = (Some(picture.clone()), *outline),
        Frame::Heard(levels) => side.wave = Some(levels.clone()),
        Frame::Missing(why) => side.missing = Some(why.clone()),
    }
    side
}
/// The panel for what is `known`.
pub fn spec(way: Way, known: &Known, t: &Tokens) -> Spec {
    // What this person did on another Mac comes in as well, but is no news.
    let own = known.by.is_empty() && known.elsewhere;
    let who = if own { "You".into() } else { called(&known.by) };
    let count = |items: &Option<Vec<Item>>, of: fn(&Item) -> bool| {
        items.as_ref().map(|items| items.iter().filter(|item| of(item)).count())
    };
    let changed = |who: &str, count: Option<usize>| match count {
        Some(count) => format!("{who} changed {}", counted(count, "thing")),
        None => format!("{who} made changes"),
    };
    let item = known.drawn.and_then(|drawn| known.items().nth(drawn));
    let around = item.and_then(|item| stretch(&item.change));
    let side = |caption: &str, frame: &Frame, at: usize| {
        let mut side = side_of(caption, frame);
        let retimed = item.filter(|item| item.retimed() && item.heard().is_none());
        let runs = retimed.and_then(|item| item.change.spans[at]).zip(around);
        side.runs = runs.map(|(runs, [from, to])| runs.map(|at| (at - from) / (to - from)));
        side
    };
    let sides = |before: &str, after: &str| vec![side(before, &known.before, 0), side(after, &known.after, 1)];
    let parts = parts(known);
    let lit = known.lit.and_then(|lit| {
        parts.iter().flat_map(|part| &part.lines).position(|line| line.items.contains(&lit))
    });
    let several = parts.len() > 1;
    let groups = parts.into_iter().map(|part| {
        let heading = match &part.by {
            Some(name) => name.clone(),
            None if part.mine => "You".into(),
            None => "You, on another Mac".into(),
        };
        Group {
            heading: several.then_some(heading),
            rows: part.lines.into_iter().map(|line| line.row).collect(),
        }
    });
    let alone = way == Way::Push && known.others.as_ref().is_some_and(Vec::is_empty);
    let note = match (&known.lacks, way) {
        (_, Way::Push) if known.offline => "You’re offline. Push when you’re back.",
        (_, Way::Pull | Way::Both) if known.offline => "You’re offline. Pull when you’re back.",
        (_, Way::Same) if known.offline => "You’re offline, so there may be a newer one.",
        _ if !known.note.is_empty() => &known.note,
        (Some(why), _) => why,
        _ if alone => "Nobody else is in this project yet.",
        _ => "",
    };
    // Offline it only shows: a press couldn't do it.
    let does = |button: &str, onto: &str| {
        let onto = known.branch.as_ref().map(|branch| format!("{onto} {branch}")).unwrap_or_default();
        (!known.offline).then(|| format!("{button}{onto}"))
    };
    let me = || known.me.iter().cloned().collect::<Vec<_>>();
    let base = Spec {
        look: known.look,
        ratio: known.ratio,
        times: known.items().any(Item::retimed),
        groups: groups.collect(),
        lit,
        ink: item.and_then(|item| known.ink(item.by.as_ref(), t)),
        note: note.into(),
        aside: known.when.clone(),
        ..Spec::default()
    };
    match way {
        Way::Pull => Spec {
            people: if own { me() } else { known.by.clone() },
            title: match changed(&who, count(&known.theirs, if own { |_| true } else { |item| item.by.is_some() })) {
                title if own => format!("{title} on another Mac"),
                title => title,
            },
            sides: sides("Now", "After"),
            button: does("Pull", " into"),
            ..base
        },
        // A branch goes to the others as it is, too.
        Way::Push if known.first && known.mine.as_ref().is_none_or(Vec::is_empty) => Spec {
            title: "Only you have this branch".into(),
            sides: vec![side("This version", &known.after, 1)],
            button: does("Push", " to"),
            ..base
        },
        Way::Push => Spec {
            title: changed("You", count(&known.mine, |_| true)),
            sides: sides(if known.first { "Before" } else if alone { "Last push" } else { "Everyone’s" }, "Yours"),
            button: does("Push", " to"),
            ..base
        },
        Way::Both => Spec {
            people: if own { me() } else { known.by.clone() },
            title: match known.by.as_slice() {
                _ if own => "You changed it here and on another Mac".into(),
                [one, two] => format!("{}, {} and you changed it", one.name, two.name),
                _ => format!("{who} and you both changed it"),
            },
            sides: sides("Now", "Together"),
            button: does("Pull and Push", ""),
            ..base
        },
        Way::Same => Spec {
            people: me().into_iter().chain(known.have.iter().cloned()).collect(),
            title: match (known.others.as_ref().map_or(0, Vec::len), known.have.as_slice()) {
                (0, _) | (_, []) => "You have the newest version".into(),
                (all, have) if all == have.len() => "Everyone has this version".into(),
                (_, [one]) => format!("You and {} have this version", one.name),
                (_, have) => format!("You and {} others have this version", have.len()),
            },
            note: match known.older.as_slice() {
                _ if !base.note.is_empty() => base.note.clone(),
                [] => String::new(),
                [one] => format!("{} still has an older one.", one.name),
                older => format!("{} still have an older one.", called(older)),
            },
            sides: vec![side("This version", &known.after, 1)],
            ..base
        },
    }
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
            Some("null") => "null",
            Some("adjustment" | "effect" | "shader") => "wand.and.stars",
            Some("group") => "square.stack",
            _ => "shape",
        },
        About::Composition => "film.stack",
        About::File => "file",
        About::Comment => "comment",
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
    let value = |name: &str| {
        let part = change.parts.iter().find(|part| part.name == name)?;
        part.values.as_ref().map(|[was, is]| (was.as_str(), is.as_str()))
    };
    // What a text says now, and from what to what the only thing changed went.
    let detail = match (value("Text"), value(detail)) {
        (Some((_, is)), _) if detail.starts_with("new text") => format!("“{is}”"),
        (_, Some((was, is))) if was.len() + is.len() <= 24 => format!("{detail} {was} to {is}"),
        _ => capital(detail),
    };
    Row { icon: icon.into(), name: change.name.clone(), detail }
}

/// How a review launch asks the pictures to stand (`PM_REVIEW_PANEL`).
fn look() -> Look {
    #[cfg(debug_assertions)]
    match std::env::var("PM_REVIEW_PANEL").as_deref() {
        Ok("wipe") => return Look::Wipe,
        Ok("caption") => return Look::Caption,
        _ => {}
    }
    Look::default()
}
/// The open panel.
pub struct Panel {
    way: Way,
    known: Known,
    /// What the two pictures are of.
    states: Option<(State, State)>,
    /// `None` in a review launch, whose pictures are made up.
    versions: Option<Versions>,
    /// Ends what is still drawn for it.
    stop: Arc<AtomicBool>,
    /// Of the pictures asked for last.
    turn: u64,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
/// What of the two versions is read before anything is drawn.
struct Read {
    states: (State, State),
    theirs: Vec<Item>,
    mine: Vec<Item>,
    /// How many of the same things both changed.
    clashes: usize,
    when: Option<i64>,
    /// What the branch is called.
    branch: Option<String>,
}
/// Whose changes come in, as the cloud says it.
#[derive(Clone, Debug, Default)]
pub(super) struct Whose {
    by: Vec<Who>,
    /// Some are this person's own, from another Mac.
    elsewhere: bool,
}
impl Whose {
    pub(super) fn is(behind: &Behind) -> Self {
        Self { by: behind.by.clone(), elsewhere: behind.mine }
    }
    /// `changes`, each with whoever made it, one person's after another's.
    fn of(&self, changes: Vec<Change>, authors: impl FnOnce() -> BTreeMap<String, String>) -> Vec<Item> {
        let first = self.by.first().map(|who| who.name.clone());
        let everything = match (self.by.len(), self.elsewhere) {
            (0, true) => Some(None),
            (0, false) => Some(Some("Someone".to_owned())),
            (1, false) => Some(first.clone()),
            _ => None,
        };
        if let Some(by) = everything {
            return changes.into_iter().map(|change| Item { change, by: by.clone() }).collect();
        }
        // A thing's file is called after it, and so is a composition's folder.
        let authors = authors();
        let mut made: BTreeMap<&str, &str> = BTreeMap::new();
        for (path, author) in &authors {
            let mut names = path.trim_end_matches(".json").rsplit('/');
            made.insert(names.next().unwrap_or_default(), author);
            if let Some(folder) = names.next() {
                made.entry(folder).or_insert(author);
            }
        }
        let by = |change: &Change| {
            let author = made.get(encode_name(&change.id.as_str().into()).as_str());
            let named = author.and_then(|author| self.by.iter().find(|who| who.name == *author)).map(|who| who.name.clone());
            // Somebody the cloud doesn't name is this person, or can't be told.
            named.or_else(|| first.clone().filter(|_| author.is_none() || !self.elsewhere))
        };
        let mut items: Vec<Item> = changes.into_iter().map(|change| Item { by: by(&change), change }).collect();
        let place = |item: &Item| self.by.iter().position(|who| Some(&who.name) == item.by.as_ref()).unwrap_or(usize::MAX);
        items.sort_by_key(place);
        items
    }
}
fn read(
    way: Way,
    versions: &Versions,
    history: &ProjectHistory,
    newest: Option<ObjectId>,
    whose: &Whose,
) -> Result<Read, String> {
    let authors = |has: Option<ObjectId>, newest| move || history.authors(has, newest).unwrap_or_default();
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item { change, by: None }).collect();
    let said = |e: pm_project_history::Error| e.to_string();
    let open = State::Open;
    let newest = || newest.ok_or("The other version isn’t on this Mac yet.");
    let made = |id: ObjectId| Some(history.version(id).ok()?.time);
    let here = history.branches().ok().and_then(|all| all.into_iter().find(|branch| branch.current));
    let branch = here.map(|branch| branch.name);
    Ok(match way {
        Way::Same => {
            let when = history.head().map_err(said)?.and_then(made);
            Read { states: (open.clone(), open), theirs: vec![], mine: vec![], clashes: 0, when, branch }
        }
        Way::Push => {
            let sent = history.sent().map_err(said)?.ok_or("Nobody else has a version yet.")?;
            let mine = mine(versions.changes(&State::Version(sent), &open)?);
            Read { states: (State::Version(sent), open), theirs: vec![], mine, clashes: 0, when: None, branch }
        }
        Way::Pull => {
            let newest = newest()?;
            let theirs = versions.changes(&open, &State::Version(newest))?;
            let theirs = whose.of(theirs, authors(history.head().map_err(said)?, newest));
            Read { states: (open, State::Version(newest)), theirs, mine: vec![], clashes: 0, when: made(newest), branch }
        }
        Way::Both => {
            let newest = newest()?;
            let head = history.head().map_err(said)?.ok_or("This project has no version yet.")?;
            let base = history.merge_base(head, newest).map_err(said)?.ok_or("The two versions have nothing in common.")?;
            let sides = [State::Version(base), State::Open, State::Version(newest)];
            let [was, ours, theirs] = [&sides[0], &sides[1], &sides[2]].map(|side| versions.files(side));
            let (was, ours, theirs) = (was?, ours?, theirs?);
            let merged = project_merge::merge(&was, &ours, &theirs, &BTreeMap::new()).map_err(|e| e.to_string())?;
            Read {
                theirs: whose.of(versions.changes(&sides[0], &sides[2])?, authors(Some(head), newest)),
                mine: mine(versions.changes(&sides[0], &sides[1])?),
                clashes: merged.conflicts.len(),
                states: (open, State::Files(Arc::new(merged.files))),
                when: made(newest),
                branch,
            }
        }
    })
}
/// How many bars a sound shows as.
const BARS: usize = 56;
/// One side for the change `shown`, and what the picture lacks.
pub(super) fn draw(versions: &Versions, want: &Want, shown: Option<&Item>, stop: &(dyn Fn() -> bool + Sync)) -> (Frame, Option<String>) {
    let missing = |why: &str| (Frame::Missing(why.into()), None);
    if let Some((item, around)) = shown.and_then(|item| Some((item, item.heard()?))) {
        return match versions.sound(want, &item.change.id, around, BARS, stop) {
            Ok(levels) => (Frame::Heard(levels), None),
            Err(NoFrame::Stopped) => (Frame::Drawing, None),
            Err(NoFrame::NoComposition) => missing("Not in this version"),
            Err(NoFrame::Failed(why)) => (Frame::Missing(why), None),
        };
    }
    let frame = match versions.frame(want, stop) {
        Ok(frame) => frame,
        Err(NoFrame::Stopped) => return (Frame::Drawing, None),
        Err(NoFrame::NoComposition) => return missing("Not in this version"),
        Err(NoFrame::Failed(_)) => return missing("No picture of this version"),
    };
    let lacks = match (frame.clips, frame.fonts.as_slice()) {
        (Some(clips), _) if clips.contains(", ") => Some(format!("Without {clips}, which aren’t on this Mac yet.")),
        (Some(clip), _) => Some(format!("Without {clip}, which isn’t on this Mac yet.")),
        (None, []) => None,
        (None, [font]) => Some(format!("Drawn without the font {font}, which isn’t on this Mac.")),
        (None, _) => Some("Drawn without some fonts, which aren’t on this Mac.".into()),
    };
    let layer = shown.filter(|item| item.change.about == About::Layer);
    let outline = layer.and_then(|item| versions.outline(want, &item.change.id));
    (Frame::Drawn(Picture(frame.png), outline), lacks)
}

impl Controller {
    /// Shows what would go or come. Where there is nothing to show, a press
    /// does what the menu command does, unless it may `only` look: an agent
    /// pushes and pulls through its own calls.
    pub(crate) fn sync_looked(&mut self, only: bool, cx: &mut Context<Self>) {
        if self.host.borrow().versions_open() {
            return self.host.borrow_mut().close_versions();
        }
        let acts = |v: &mut Self, cx: &mut Context<Self>| {
            if !only {
                v.sync_clicked(cx);
            }
        };
        let closed = self.sync.panel_closed.take();
        if closed.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400)) {
            return;
        }
        let looks = self.sharing_status(cx).filter(|status| self.plain(status)).and_then(|status| {
            let state = self.sharing_state(cx)?;
            // What was undone counts as an edit, and isn't theirs to push.
            let ahead = if state.undone() { 0 } else { state.ahead + usize::from(self.edited()) };
            let main = state.branch.is_main().then(|| "Main".to_owned());
            let way = match Way::of(state.behind.count(), ahead) {
                Way::Same if !state.there => Way::Push,
                way => way,
            };
            Some((way, !state.there, Whose::is(&state.behind), state.newest, status.offline, main))
        });
        let Some((way, first, whose, newest, offline, branch)) = looks else {
            return acts(self, cx);
        };
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            return self.show_made_up(way, whose, offline, cx);
        }
        let Some(versions) = self.versions() else {
            return acts(self, cx);
        };
        let Some(history) = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published)) else {
            return acts(self, cx);
        };
        let known = Known {
            by: avatars::people(&whose.by),
            elsewhere: whose.elsewhere,
            me: avatars::me(cx),
            look: look(),
            branch,
            first,
            offline,
            ratio: self.frame_ratio(),
            ..Known::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.sync.panel =
            Some(Panel { way, known, states: None, versions: Some(versions.clone()), stop: stop.clone(), turn: 0 });
        self.show_changes();
        self.read_photos(cx);
        let work = cx.background_spawn(async move { read(way, &versions, &history, newest, &whose) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                if !stop.load(Ordering::Relaxed) {
                    v.changes_read(read, cx);
                }
            });
        })
        .detach();
        self.read_people(cx);
    }
    /// Width over height of the open composition: the pictures' places take
    /// it before there is a picture.
    pub(super) fn frame_ratio(&self) -> f64 {
        let size = self.published.as_ref().map(|published| crate::poster::frame_of(published).0);
        size.map_or(0., |(w, h)| f64::from(w) / f64::from(h))
    }
    /// The panel of a review launch.
    #[cfg(debug_assertions)]
    fn show_made_up(&mut self, way: Way, whose: Whose, offline: bool, cx: &mut Context<Self>) {
        let (me, others, [theirs, mine]) = super::fake_project::changes(way, &whose.by);
        let (me, others) = (avatars::person(&me), avatars::people(&others));
        let known = Known {
            me: Some(me),
            branch: Some("Main".into()),
            look: look(),
            have: others.iter().take(1).cloned().collect(),
            older: others.iter().skip(1).cloned().collect(),
            others: Some(others),
            by: avatars::people(&whose.by),
            lit: (theirs.len() + mine.len() > 0).then_some(0),
            when: "12 min ago".into(),
            offline,
            theirs: Some(theirs),
            mine: Some(mine),
            ..Known::default()
        };
        self.sync.panel = Some(Panel { way, known, states: None, versions: None, stop: Arc::default(), turn: 0 });
        self.show_changes();
        self.draw_changes(cx);
    }
    /// Has everybody's photo in the panel once it came.
    fn read_photos(&self, cx: &mut Context<Self>) {
        let Some(known) = self.sync.panel.as_ref().map(|panel| &panel.known) else { return };
        let people: Vec<Person> = known.by.iter().chain(&known.have).chain(&known.me).cloned().collect();
        let this = cx.entity().downgrade();
        avatars::photos(&people, cx, move |cx| {
            let _ = this.update(cx, |v, _| v.host.borrow().draw_versions_again());
        });
    }
    /// Who else is in the project, and which version they have.
    fn read_people(&mut self, cx: &mut Context<Self>) {
        let Some(here) = self.sharing(cx) else { return };
        let Some(stop) = self.sync.panel.as_ref().map(|panel| panel.stop.clone()) else { return };
        let me = crate::cloud::account_id(cx);
        let work = cx.background_spawn(async move {
            here.shared(pm_compat_runner::shared_mac::By::Person, |shared| {
                let newest = shared.history.cloud_head()?;
                let Some(link) = shared.link()? else { return Ok(vec![]) };
                let has = |one: WhoHas| {
                    let commit = one.has.and_then(|has| has.commit);
                    (one.user, commit.map(|commit| Some(commit.0) == newest))
                };
                Ok(shared.cloud.who_has(&link.project)?.into_iter().map(has).collect::<Vec<_>>())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(has) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                let Some(panel) = v.sync.panel.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                let with = |is: fn(Option<bool>) -> bool| {
                    avatars::people(has.iter().filter(|(who, newest)| Some(&who.id) != me.as_ref() && is(*newest)).map(|(who, _)| who))
                };
                panel.known.others = Some(with(|_| true));
                panel.known.have = with(|newest| newest == Some(true));
                panel.known.older = with(|newest| newest == Some(false));
                v.show_changes();
                v.read_photos(cx);
            });
        })
        .detach();
    }
    /// Marks what came in between two versions on the timeline, as `by`'s.
    pub(super) fn mark_pulled(&mut self, went: (ObjectId, ObjectId), whose: Whose, cx: &mut Context<Self>) {
        let Some(versions) = self.versions() else { return };
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        // The window hears of the pull a moment later than the kernel.
        let now = self.session.as_ref().and_then(|session| self.kernel.published(&session.project));
        let Some(at) = now.map(|now| (now.snapshot.doc_id, now.revision())) else { return };
        let work = cx.background_spawn(async move {
            let changes = versions.changes(&State::Version(went.0), &State::Version(went.1))?;
            let authors = || history.and_then(|history| history.authors(Some(went.0), went.1).ok()).unwrap_or_default();
            Ok::<_, String>((whose.of(changes, authors), whose))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok((items, whose)) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                let (dark, text) = {
                    let host = v.host.borrow();
                    (host.tokens.scheme == pm_design::Scheme::Dark, host.tokens.colors.text)
                };
                let by = |avatar: Avatar, name: String| By {
                    name,
                    color: avatar.ink(dark).unwrap_or(text),
                    avatar: serde_json::to_value(&avatar).unwrap_or_default(),
                };
                let me = crate::cloud::avatar(cx);
                let people = avatars::people(&whose.by);
                let own = |name: &Option<String>| match name {
                    Some(name) => {
                        let who = people.iter().find(|one| one.name == *name);
                        by(who.map(|one| one.avatar.clone()).unwrap_or_default(), name.clone())
                    }
                    None => by(me.clone(), "you".into()),
                };
                let changes = items.into_iter().map(|item| (item.change, own(&item.by))).collect();
                let by = match people.first() {
                    Some(first) => by(first.avatar.clone(), called(&people)),
                    None if whose.elsewhere => by(me, "You".into()),
                    None => by(Avatar::Unknown, "Someone".into()),
                };
                let this = cx.entity().downgrade();
                avatars::photos(&people, cx, move |cx| {
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                v.show_pulled(Pulled { by, changes: Arc::new(changes), at }, cx);
            });
        })
        .detach();
    }
    /// Tells the others which version this Mac took in.
    pub(super) fn tell_version(&mut self, cx: &mut Context<Self>) {
        let Some(here) = self.sharing(cx) else { return };
        let told = cx.background_spawn(async move {
            here.shared(pm_compat_runner::shared_mac::By::Person, |shared| {
                let (Some(link), Some(newest)) = (shared.link()?, shared.history.cloud_head()?) else { return Ok(()) };
                let branch = shared.history.branch()?;
                let branch = Uuid::new(branch.as_str()).filter(|_| !branch.is_main());
                shared.cloud.say_has(&link.project, &Sha1(newest), branch.as_ref())
            })
        });
        // The next one says it again.
        cx.spawn(async move |_, _| drop(told.await)).detach();
    }
    fn show_changes(&mut self) {
        let Some(panel) = &self.sync.panel else { return };
        let spec = spec(panel.way, &panel.known, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    fn changes_read(&mut self, read: Result<Read, String>, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.sync.panel else { return };
        let read = match read {
            Ok(read) => read,
            // What it would do is still true, and still works.
            Err(why) => {
                (panel.known.before, panel.known.after) = (Frame::Missing(why.clone()), Frame::Missing(why));
                return self.show_changes();
            }
        };
        let known = &mut panel.known;
        known.branch = read.branch.or(known.branch.take());
        (known.theirs, known.mine) = (Some(read.theirs), Some(read.mine));
        // The first there is a picture of, so they differ at once.
        let place = |item: &Item| item.change.place.is_some();
        let seen = known.items().position(|item| place(item) && item.heard().is_none());
        let first = seen.or_else(|| known.items().position(place));
        known.lit = first;
        known.when = read.when.map_or(String::new(), |at| {
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at.max(0) as u64);
            // "Now" is what a picture is called here.
            Some(crate::error_log::age(at)).filter(|age| age != "Now").unwrap_or_default()
        });
        if read.clashes > 0 {
            known.note = format!("You both changed {}. You choose next.", counted(read.clashes, "thing").replace("1 thing", "the same thing"));
        }
        panel.states = Some(read.states);
        self.show_changes();
        self.draw_changes(cx);
    }
    /// Draws both pictures where the lit change shows, or at the playhead.
    fn draw_changes(&mut self, cx: &mut Context<Self>) {
        let now = self.time();
        let Some(panel) = &mut self.sync.panel else { return };
        #[cfg(debug_assertions)]
        if panel.versions.is_none() {
            (panel.known.before, panel.known.after) = super::fake_project::frames(panel.known.shown());
            if let Frame::Drawn(picture, _) = &panel.known.before {
                panel.known.ratio = picture.ratio().unwrap_or_default();
            }
            panel.known.drawn = panel.known.lit;
            return self.show_changes();
        }
        let (Some((before, after)), Some(versions)) = (panel.states.clone(), panel.versions.clone()) else { return };
        let shown = panel.known.shown().cloned();
        let (composition, time) = shown.as_ref().and_then(|item| item.change.place.clone()).map_or((None, now), |place| (Some(place.composition), place.at));
        panel.turn += 1;
        let (turn, stop, lit) = (panel.turn, panel.stop.clone(), panel.known.lit);
        let compared = panel.way != Way::Same;
        let side = |state: State| {
            let (versions, shown, ends) = (versions.clone(), shown.clone(), stop.clone());
            let want = Want { state, composition: composition.clone(), time, longest: LONGEST };
            cx.background_spawn(async move { draw(&versions, &want, shown.as_ref(), &|| ends.load(Ordering::Relaxed)) })
        };
        let (after, before) = (side(after), compared.then(|| side(before)));
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            // Shown together: half of a pair compares nothing.
            let after = after.await;
            let before = match before {
                Some(before) => Some(before.await),
                None => None,
            };
            let _ = this.update(cx, |v, _| {
                let Some(panel) = v.sync.panel.as_mut().filter(|panel| panel.turn == turn) else { return };
                let known = &mut panel.known;
                known.drawn = lit;
                for (at, (frame, lacks)) in [(&mut known.after, Some(after)), (&mut known.before, before)].into_iter().filter_map(|(at, drawn)| Some((at, drawn?))) {
                    if let Frame::Drawn(picture, _) = &frame {
                        known.ratio = picture.ratio().unwrap_or(known.ratio);
                    }
                    known.lacks = lacks.or(known.lacks.take());
                    *at = frame;
                }
                v.show_changes();
            });
        })
        .detach();
    }
    /// What was pressed in the panel.
    pub(crate) fn changes_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        match args.first().and_then(|action| action.as_str()) {
            Some("look") => {
                let Some(panel) = &mut self.sync.panel else { return };
                let Some(line) = parts(&panel.known).into_iter().flat_map(|part| part.lines).nth(at) else { return };
                // Pressing a row that stands for many goes on to the next.
                let next = panel.known.lit.and_then(|lit| line.items.iter().position(|one| *one == lit));
                let next = line.items[next.map_or(0, |at| (at + 1) % line.items.len())];
                if panel.known.lit == Some(next) {
                    return;
                }
                panel.known.lit = Some(next);
                panel.known.lacks = None;
                self.show_changes();
                self.draw_changes(cx);
            }
            Some("go") => {
                let Some(panel) = self.sync.panel.take() else { return };
                self.host.borrow_mut().close_versions();
                self.sync.then_push = panel.way == Way::Both;
                self.sync_clicked(cx);
            }
            Some("closed") if self.sync.panel.take().is_some() => {
                self.sync.panel_closed = Some(std::time::Instant::now());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(name: &str, line: &str, layer: &str) -> Change {
        Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some(layer.into()),
            id: name.into(),
            name: name.into(),
            line: line.into(),
            parts: vec![],
            place: None,
            spans: [None; 2],
        }
    }
    fn item(name: &str, by: &str) -> Item {
        Item { change: change(name, &format!("{name} trimmed"), "video"), by: (!by.is_empty()).then(|| by.into()) }
    }
    fn who(name: &str) -> Who {
        serde_json::from_value(serde_json::json!({"id": name, "name": name, "avatar": {"face": "pip", "colour": "blue"}})).unwrap()
    }
    fn people(of: &[&str]) -> Vec<Person> {
        of.iter().map(|name| avatars::person(&who(name))).collect()
    }
    fn said(way: Way, known: &Known) -> Spec {
        spec(way, known, &Tokens::new(pm_design::Scheme::Light, Default::default()))
    }

    #[test]
    fn the_panel_says_whose_and_what_a_press_does() {
        let mut known = Known {
            by: people(&["ana"]),
            others: Some(people(&["ana", "kit"])),
            me: people(&["robin"]).pop(),
            branch: Some("Main".into()),
            ..Known::default()
        };
        // Before the changes are read nothing is counted: a version isn't a thing.
        let pull = said(Way::of(3, 0), &known);
        assert_eq!((pull.title.as_str(), pull.button.as_deref()), ("ana made changes", Some("Pull into Main")));
        // One place for faces, and never this person's own on a pull.
        assert_eq!(pull.people, people(&["ana"]));
        known.theirs = Some(vec![item("Title", "ana")]);
        assert_eq!(said(Way::Pull, &known).title, "ana changed 1 thing");
        known.mine = Some(vec![item("Pier", ""), item("Cranes", "")]);
        let both = said(Way::of(1, 2), &known);
        assert_eq!((both.title.as_str(), both.button.as_deref()), ("ana and you both changed it", Some("Pull and Push Main")));
        assert_eq!(both.people, people(&["ana"]));
        let headings: Vec<_> = both.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["ana", "You"]);
        known.theirs = None;
        known.branch = Some("Red Titles".into());
        let push = said(Way::of(0, 2), &known);
        assert_eq!((push.title.as_str(), push.button.as_deref()), ("You changed 2 things", Some("Push to Red Titles")));
        assert_eq!((push.people, push.note.as_str()), (vec![], ""));
        assert_eq!(said(Way::of(0, 0), &known).button, None);
        // Offline it still shows, and offers nothing it can't do.
        known.offline = true;
        let push = said(Way::Push, &known);
        assert_eq!((push.button, push.note.as_str()), (None, "You’re offline. Push when you’re back."));
        known.by = people(&["ana", "kit", "sam", "lee"]);
        assert_eq!(said(Way::Pull, &known).title, "ana and 3 others made changes");
    }
    #[test]
    fn several_peoples_changes_are_each_theirs_and_mine_are_never_counted_as_news() {
        let whose = Whose { by: ["ana", "sam"].map(who).into(), elsewhere: true };
        let authors = [("comps/main/layers/b.json", "sam"), ("comps/main/layers/a.json", "ana"), ("comps/main/layers/c.json", "robin")];
        let authors = || authors.map(|(path, by)| (path.to_owned(), by.to_owned())).into();
        let items = whose.of(["c", "b", "a", "d"].map(|name| change(name, name, "text")).into(), authors);
        let by: Vec<_> = items.iter().map(|item| (item.change.name.as_str(), item.by.as_deref())).collect();
        // Nobody is told apart from who made "d": it goes with the newest.
        assert_eq!(by, [("a", Some("ana")), ("d", Some("ana")), ("b", Some("sam")), ("c", None)]);
        let mut known = Known { by: avatars::people(&whose.by), elsewhere: true, theirs: Some(items), ..Known::default() };
        let pull = said(Way::Pull, &known);
        assert_eq!(pull.title, "ana and sam changed 3 things");
        let headings: Vec<_> = pull.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["ana", "sam", "You, on another Mac"]);
        known.by.clear();
        known.theirs = Some(vec![item("Title", "")]);
        assert_eq!(said(Way::Pull, &known).title, "You changed 1 thing on another Mac");
    }
    #[test]
    fn many_changes_of_one_kind_are_one_row_that_steps_through_them() {
        let later = |n: usize| {
            let name = format!("Shot {n}.mov");
            Item { change: change(&name, &format!("{name} moved {n} s later"), "video"), by: Some("ana".into()) }
        };
        let mut theirs: Vec<Item> = (1..=20).map(later).collect();
        theirs.push(Item { change: change("Title", "Title: new text", "text"), by: Some("ana".into()) });
        let mut known = Known { by: people(&["ana"]), theirs: Some(theirs), lit: Some(4), ..Known::default() };
        let rows = said(Way::Pull, &known).groups.remove(0).rows;
        assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["Shot 5.mov and 19 more", "Title"]);
        assert_eq!(rows[0].detail, "Moved later");
        known.lit = Some(20);
        assert_eq!(said(Way::Pull, &known).lit, Some(1));
        // A handful is said one by one, and by how much.
        known.theirs.as_mut().unwrap().truncate(5);
        assert_eq!(said(Way::Pull, &known).groups[0].rows[1].detail, "Moved 2 s later");
    }
    #[test]
    fn a_change_of_time_shows_as_the_clips_bar_before_and_after() {
        let mut shorter = item("Pier.mov", "ana");
        shorter.change.spans = [Some([0., 10.]), Some([0., 5.])];
        let mut known = Known { theirs: Some(vec![shorter]), lit: Some(0), ..Known::default() };
        assert_eq!(said(Way::Pull, &known).sides[1].runs, None, "it comes with the picture");
        known.drawn = Some(0);
        let spec = said(Way::Pull, &known);
        let [was, is] = [0, 1].map(|at| spec.sides[at].runs.unwrap());
        assert!(spec.times && was[0] == 0. && is[1] < was[1] && was[1] < 1., "{was:?} {is:?}");
        known.theirs.as_mut().unwrap()[0].change.spans = [None, Some([0., 5.])];
        let spec = said(Way::Pull, &known);
        assert!(spec.sides.iter().all(|side| side.runs.is_none()), "its picture says that it is new");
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
        let mut title = change("Title", "Title: new text and Size", "text");
        title.parts = vec![part("Text", "The Garden", "A Quiet Garden"), part("Size", "170", "190")];
        assert_eq!(said(title.clone()).2, "“A Quiet Garden”");
        (title.line, title.parts) = ("Title: Size".into(), title.parts.split_off(1));
        assert_eq!(said(title).2, "Size 170 to 190");
        assert_eq!(said(change("Rig", "Something else", "null")), is("null", "Rig", "Changed"));
    }
    #[test]
    fn up_to_date_says_who_has_it_and_never_guesses() {
        let mut known = Known { others: Some(people(&["ana", "kit"])), ..Known::default() };
        let title = |known: &Known| said(Way::Same, known).title;
        // Nobody said yet.
        assert_eq!(title(&known), "You have the newest version");
        known.have = people(&["ana"]);
        known.older = people(&["kit"]);
        let same = said(Way::Same, &known);
        assert_eq!((same.title.as_str(), same.note.as_str()), ("You and ana have this version", "kit still has an older one."));
        known.have = known.others.clone().unwrap();
        assert_eq!(title(&known), "Everyone has this version");
    }
    #[test]
    fn a_frame_that_cant_be_drawn_says_why_in_its_place() {
        let known = Known { after: Frame::Missing("Pier Night.mov isn’t here".into()), ..Known::default() };
        let after = said(Way::Pull, &known).sides.remove(1);
        assert_eq!((after.picture, after.missing.as_deref()), (None, Some("Pier Night.mov isn’t here")));
    }
}
