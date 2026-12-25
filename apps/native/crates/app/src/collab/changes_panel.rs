//! What a push would send and a pull would bring, as the panel under the
//! titlebar's button says and shows it: the words at once, what changed and
//! the pictures as they are read and drawn. All of it is from this Mac's own
//! history, and nothing is changed by looking.
use super::{conflict_sheet::counted, share_sheet::listed};
use crate::{
    see_changes::Pulled,
    session::Controller,
    versions::{Frame as Drawn, NoFrame, State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::wire::{Sha1, Uuid, sync::WhoHas};
use pm_kernel::{
    project_changes::{About, Change, Kind, Place},
    project_merge,
};
use pm_panel_timeline::changes::By;
use pm_project_history::{ObjectId, ProjectHistory};
use pm_shell::versions::{Face, Group, Picture, Row, Side, Spec};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Of a frame's longer side: what the panel shows it at, on a Retina screen.
const LONGEST: u32 = 640;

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

/// A frame as far as it is known.
#[derive(Clone, Debug, Default)]
pub enum Frame {
    #[default]
    Drawing,
    Drawn(Picture),
    /// Why it can't be drawn.
    Missing(String),
}
/// What is known of the two versions so far; the rest fills in.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Who made what a pull brings, the newest first.
    pub by: Vec<Face>,
    /// Everybody else in the project, `None` until the cloud said.
    pub others: Option<Vec<Face>>,
    /// Those of them known to have the newest version, and an older one.
    pub have: Vec<Face>,
    pub older: Vec<Face>,
    pub me: Option<Face>,
    /// `None` while they are read.
    pub theirs: Option<Vec<Row>>,
    pub mine: Option<Vec<Row>>,
    /// The cloud can't be reached, so nothing can go or come.
    pub offline: bool,
    pub before: Frame,
    pub after: Frame,
    pub ratio: f64,
    pub lit: Option<usize>,
    /// Said beside the button.
    pub note: String,
    /// What the pictures lack of the versions.
    pub lacks: Option<String>,
    /// "5 min ago"
    pub when: String,
}

fn names(faces: &[Face]) -> String {
    match faces {
        [] => "Someone".into(),
        faces if faces.len() > 3 => format!("{} people", faces.len()),
        faces => listed(&faces.iter().map(|face| face.name.as_str()).collect::<Vec<_>>()),
    }
}
fn side(caption: impl Into<String>, frame: &Frame, face: Option<Face>) -> Side {
    let (picture, missing) = match frame {
        Frame::Drawing => (None, None),
        Frame::Drawn(picture) => (Some(picture.clone()), None),
        Frame::Missing(why) => (None, Some(why.clone())),
    };
    Side { caption: caption.into(), picture, missing, face }
}

/// The panel for what is `known`.
pub fn spec(way: Way, known: &Known) -> Spec {
    let changed = |who: &str, rows: &Option<Vec<Row>>| match rows {
        Some(rows) => format!("{who} changed {}", counted(rows.len(), "thing")),
        None => format!("{who} made changes"),
    };
    // Offline it only shows: a press couldn't do it.
    let does = |button: &str| (!known.offline).then(|| button.to_owned());
    let detail = |detail: String| match way {
        _ if !known.offline => detail,
        Way::Push => "You’re offline. Push when you’re back.".into(),
        Way::Pull | Way::Both => "You’re offline. Pull when you’re back.".into(),
        Way::Same => "You’re offline, so there may be a newer one.".into(),
    };
    let group = |heading: Option<String>, rows: &Option<Vec<Row>>| Group {
        heading,
        rows: rows.clone().unwrap_or_default(),
    };
    let who = names(&known.by);
    let alone = known.others.as_ref().is_some_and(Vec::is_empty);
    let note = match &known.lacks {
        Some(why) if known.note.is_empty() => why.clone(),
        _ => known.note.clone(),
    };
    let base = Spec { ratio: known.ratio, lit: known.lit, note, ..Spec::default() };
    match way {
        Way::Pull => Spec {
            title: changed(&who, &known.theirs),
            detail: detail(known.when.clone()),
            sides: vec![
                side("Now", &known.before, None),
                side("After you pull", &known.after, known.by.first().cloned()),
            ],
            groups: vec![group(None, &known.theirs)],
            button: does("Pull"),
            faces: known.by.clone(),
            ..base
        },
        Way::Push => Spec {
            title: changed("You", &known.mine),
            detail: detail(match known.others.as_deref() {
                None => String::new(),
                Some([]) => "Nobody else is in this project yet.".into(),
                Some(others) => format!("{} can pull it once you push.", names(others)),
            }),
            sides: vec![
                side(if alone { "Last push" } else { "What everyone has" }, &known.before, None),
                side("Yours", &known.after, known.me.clone()),
            ],
            groups: vec![group(None, &known.mine)],
            button: does("Push"),
            faces: known.me.iter().cloned().collect(),
            ..base
        },
        Way::Both => Spec {
            title: format!("{who} and you both changed it"),
            detail: detail("Theirs comes in first, then yours goes out.".into()),
            sides: vec![
                side("Now", &known.before, None),
                side("Together", &known.after, None),
            ],
            groups: vec![
                group(Some(format!("From {who}")), &known.theirs),
                group(Some("From you".into()), &known.mine),
            ],
            button: does("Pull and Push"),
            faces: known.by.iter().chain(&known.me).cloned().collect(),
            ..base
        },
        Way::Same => Spec {
            title: match (known.others.as_ref().map_or(0, Vec::len), known.have.len()) {
                (0, _) => "You have the newest version".into(),
                (all, have) if all == have => "Everyone has this version".into(),
                (_, 0) => "You have the newest version".into(),
                _ => format!("You and {} have this version", names(&known.have)),
            },
            detail: detail(match known.older.as_slice() {
                [] => known.when.clone(),
                [one] => format!("{} still has an older one.", one.name),
                older => format!("{} still have an older one.", names(older)),
            }),
            sides: vec![side("", &known.after, None)],
            faces: known.me.iter().chain(&known.have).cloned().collect(),
            ..base
        },
    }
}

/// `name`'s colour among `people`: the same on every Mac, and nobody else's
/// while there are colours left.
pub fn color(name: &str, people: &[String], t: &pm_design::Tokens) -> u32 {
    // Grey is nobody's. Full enough to be told apart as a small dot.
    let labels = t.colors.labels.all();
    let shown = |at: usize| {
        let strip = t.strip(labels[at], pm_design::StripState::Rest);
        let pale = t.scheme == pm_design::Scheme::Light && !t.accessibility.increase_contrast;
        if pale { strip.primary } else { strip.bottom }
    };
    let start = |name: &str| name.bytes().fold(0usize, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into())) % 7;
    let mut all: Vec<&str> = people.iter().map(String::as_str).chain([name]).collect();
    all.sort_unstable();
    all.dedup();
    let mut taken = [false; 7];
    for one in all {
        let from = start(one);
        let at = (0..7).map(|step| (from + step) % 7).find(|at| !taken[*at]).unwrap_or(from);
        if one == name {
            return shown(at);
        }
        taken[at] = true;
    }
    shown(0)
}
/// A change as a row: what it is of, and what was done to it.
fn row(change: &Change) -> Row {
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
    let mut letters = detail.chars();
    let detail = letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect());
    Row { icon: icon.into(), name: change.name.clone(), detail }
}

/// The open panel.
pub struct Panel {
    way: Way,
    known: Known,
    /// Where each row's change shows, through both people's.
    places: Vec<Option<Place>>,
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
    theirs: Vec<Change>,
    mine: Vec<Change>,
    /// How many of the same things both changed.
    clashes: usize,
    when: Option<i64>,
}
fn read(way: Way, versions: &Versions, history: &ProjectHistory, newest: Option<ObjectId>) -> Result<Read, String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let open = State::Open;
    let newest = || newest.ok_or("The other version isn’t on this Mac yet.");
    let made = |id: ObjectId| Some(history.version(id).ok()?.time);
    Ok(match way {
        Way::Same => {
            let when = history.head().map_err(said)?.and_then(made);
            Read { states: (open.clone(), open), theirs: vec![], mine: vec![], clashes: 0, when }
        }
        Way::Push => {
            let sent = history.sent().map_err(said)?.ok_or("Nobody else has a version yet.")?;
            let mine = versions.changes(&State::Version(sent), &open)?;
            Read { states: (State::Version(sent), open), theirs: vec![], mine, clashes: 0, when: None }
        }
        Way::Pull => {
            let newest = newest()?;
            let theirs = versions.changes(&open, &State::Version(newest))?;
            Read { states: (open, State::Version(newest)), theirs, mine: vec![], clashes: 0, when: made(newest) }
        }
        Way::Both => {
            let newest = newest()?;
            let head = history.head().map_err(said)?.ok_or("This project has no version yet.")?;
            let base = history.merge_base(head, newest).map_err(said)?.ok_or("The two versions have nothing in common.")?;
            let sides = [State::Version(base), State::Open, State::Version(newest)];
            let [was, mine, theirs] = [&sides[0], &sides[1], &sides[2]].map(|side| versions.files(side));
            let (was, mine, theirs) = (was?, mine?, theirs?);
            let merged = project_merge::merge(&was, &mine, &theirs, &BTreeMap::new()).map_err(|e| e.to_string())?;
            Read {
                theirs: versions.changes(&sides[0], &sides[2])?,
                mine: versions.changes(&sides[0], &sides[1])?,
                clashes: merged.conflicts.len(),
                states: (open, State::Files(Arc::new(merged.files))),
                when: made(newest),
            }
        }
    })
}
/// `drawn` for the panel, and what it lacks.
fn picture(drawn: Result<Drawn, NoFrame>) -> (Frame, Option<String>) {
    match drawn {
        Ok(frame) => {
            let lacks = match (frame.clips, frame.fonts.as_slice()) {
                (Some(clips), _) if clips.contains(", ") => Some(format!("Without {clips}, which aren’t on this Mac yet.")),
                (Some(clip), _) => Some(format!("Without {clip}, which isn’t on this Mac yet.")),
                (None, []) => None,
                (None, [font]) => Some(format!("Drawn without the font {font}, which isn’t on this Mac.")),
                (None, _) => Some("Drawn without some fonts, which aren’t on this Mac.".into()),
            };
            (Frame::Drawn(Picture(frame.png)), lacks)
        }
        Err(NoFrame::Stopped) => (Frame::Drawing, None),
        Err(NoFrame::NoComposition) => (Frame::Missing("Not in this version".into()), None),
        Err(NoFrame::Failed(_)) => (Frame::Missing("No picture of this version".into()), None),
    }
}

impl Controller {
    /// The titlebar's button: what would go or come, and the button to do it.
    /// Whatever needs an answer first is asked as before.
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
            let state = status.state.as_ref()?;
            let ahead = state.ahead + usize::from(self.edited());
            Some((state.behind.count(), ahead, state.behind.by.clone(), state.newest, status.offline))
        });
        let Some((behind, ahead, by, newest, offline)) = looks else {
            return acts(self, cx);
        };
        let tokens = self.host.borrow().tokens.clone();
        let way = Way::of(behind, ahead);
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            return self.show_made_up(way, offline, cx);
        }
        let Some(versions) = self.versions() else {
            return acts(self, cx);
        };
        let Some(history) = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published)) else {
            return acts(self, cx);
        };
        let me = crate::cloud::shared_account(cx).map(|account| account.name);
        let everyone: Vec<String> = by.iter().chain(&me).cloned().collect();
        let face = |name: &String| Face { name: name.clone(), color: color(name, &everyone, &tokens) };
        let known = Known {
            by: by.iter().map(face).collect(),
            me: me.as_ref().map(face),
            offline,
            ..Known::default()
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.sync.panel =
            Some(Panel { way, known, places: vec![], states: None, versions: Some(versions.clone()), stop: stop.clone(), turn: 0 });
        self.show_changes();
        let work = cx.background_spawn(async move { read(way, &versions, &history, newest) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                if !stop.load(Ordering::Relaxed) {
                    v.changes_read(read, cx);
                }
            });
        })
        .detach();
        self.read_people(me, cx);
    }
    /// The panel of a review launch.
    #[cfg(debug_assertions)]
    fn show_made_up(&mut self, way: Way, offline: bool, cx: &mut Context<Self>) {
        let (people, rows) = super::fake_project::changes(way);
        let tokens = self.host.borrow().tokens.clone();
        let face = |name: &str| Face { name: name.into(), color: color(name, &people, &tokens) };
        let [others, have, older] = match people.as_slice() {
            [_, ana, more @ ..] => [
                people[1..].iter().map(|name| face(name)).collect(),
                vec![face(ana)],
                more.iter().map(|name| face(name)).collect(),
            ],
            _ => [vec![], vec![], vec![]],
        };
        let [theirs, mine] = rows;
        let places = vec![None; theirs.len() + mine.len()];
        let known = Known {
            me: Some(face(&people[0])),
            by: people.get(1).map(|ana| face(ana)).into_iter().collect(),
            others: Some(others),
            have,
            older,
            lit: (!places.is_empty()).then_some(0),
            when: "12 min ago".into(),
            offline,
            theirs: Some(theirs),
            mine: Some(mine),
            ..Known::default()
        };
        self.sync.panel = Some(Panel { way, known, places, states: None, versions: None, stop: Arc::default(), turn: 0 });
        self.show_changes();
        self.draw_changes(cx);
    }
    /// Who else is in the project, for their places in the panel.
    fn read_people(&mut self, me: Option<String>, cx: &mut Context<Self>) {
        let Some(here) = self.sharing(cx) else { return };
        let Some(stop) = self.sync.panel.as_ref().map(|panel| panel.stop.clone()) else { return };
        let work = cx.background_spawn(async move {
            here.shared(pm_compat_runner::shared_mac::By::Person, |shared| {
                let newest = shared.history.cloud_head()?;
                let Some(link) = shared.link()? else { return Ok(vec![]) };
                let has = |one: WhoHas| {
                    let commit = one.has.and_then(|has| has.commit);
                    (one.user.name, commit.map(|commit| Some(commit.0) == newest))
                };
                Ok(shared.cloud.who_has(&link.project)?.into_iter().map(has).collect::<Vec<_>>())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(has) = work.await else { return };
            let people: Vec<String> = has.iter().map(|(name, _)| name.clone()).collect();
            let _ = this.update(cx, |v, _| {
                let tokens = v.host.borrow().tokens.clone();
                let Some(panel) = v.sync.panel.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                let face = |name: &String| Face { name: name.clone(), color: color(name, &people, &tokens) };
                let with = |is: fn(Option<bool>) -> bool| {
                    let others = has.iter().filter(|(name, newest)| Some(name) != me.as_ref() && is(*newest));
                    others.map(|(name, _)| face(name)).collect()
                };
                panel.known.others = Some(with(|_| true));
                panel.known.have = with(|newest| newest == Some(true));
                panel.known.older = with(|newest| newest == Some(false));
                for face in panel.known.by.iter_mut().chain(&mut panel.known.me) {
                    face.color = color(&face.name, &people, &tokens);
                }
                v.sync.people = people;
                v.show_changes();
            });
        })
        .detach();
    }
    /// Marks what came in between two versions on the timeline, as `by`'s.
    pub(super) fn mark_pulled(&mut self, went: (ObjectId, ObjectId), by: Vec<String>, cx: &mut Context<Self>) {
        let Some(versions) = self.versions() else { return };
        // The window hears of the pull a moment later than the kernel.
        let now = self.session.as_ref().and_then(|session| self.kernel.published(&session.project));
        let Some(at) = now.map(|now| (now.snapshot.doc_id, now.revision())) else { return };
        let work = cx.background_spawn(async move { versions.changes(&State::Version(went.0), &State::Version(went.1)) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(changes) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                let everyone: Vec<String> = v.sync.people.iter().chain(&by).cloned().collect();
                let first = by.first().cloned().unwrap_or_else(|| "Someone".into());
                let face = Face { color: color(&first, &everyone, &v.host.borrow().tokens), name: first };
                let faces: Vec<_> = by.iter().map(|name| Face { name: name.clone(), color: face.color }).collect();
                let by = By { name: names(&faces), initial: face.initial(), color: face.color };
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
        let spec = spec(panel.way, &panel.known);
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
        let rows = |changes: &[Change]| Some(changes.iter().map(row).collect());
        (known.theirs, known.mine) = (rows(&read.theirs), rows(&read.mine));
        panel.places = read.theirs.iter().chain(&read.mine).map(|change| change.place.clone()).collect();
        // The first that shows anywhere: the pictures differ at once.
        known.lit = panel.places.iter().position(Option::is_some);
        known.when = read.when.map_or(String::new(), |at| {
            let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at.max(0) as u64);
            crate::error_log::age(at)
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
            (panel.known.before, panel.known.after) = super::fake_project::frames(panel.known.lit);
            return self.show_changes();
        }
        let (Some((before, after)), Some(versions)) = (panel.states.clone(), panel.versions.clone()) else { return };
        let place = panel.known.lit.and_then(|lit| panel.places.get(lit)?.clone());
        let (composition, time) = place.map_or((None, now), |place| (Some(place.composition), place.at));
        panel.turn += 1;
        let (turn, stop) = (panel.turn, panel.stop.clone());
        let mut wants = vec![(true, after)];
        if panel.way != Way::Same {
            wants.push((false, before));
        }
        for (after, state) in wants {
            let versions = versions.clone();
            let want = Want { state, composition: composition.clone(), time, longest: LONGEST };
            let ends = stop.clone();
            let work = cx.background_spawn(async move { versions.frame(&want, &|| ends.load(Ordering::Relaxed)) });
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let drawn = work.await;
                let _ = this.update(cx, |v, _| {
                    let Some(panel) = v.sync.panel.as_mut().filter(|panel| panel.turn == turn) else { return };
                    let (frame, lacks) = picture(drawn);
                    if let Frame::Drawn(picture) = &frame {
                        panel.known.ratio = picture.ratio().unwrap_or(panel.known.ratio);
                    }
                    if let Some(clips) = lacks {
                        panel.known.lacks = Some(clips);
                    }
                    *(if after { &mut panel.known.after } else { &mut panel.known.before }) = frame;
                    v.show_changes();
                });
            })
            .detach();
        }
    }
    /// What was pressed in the panel.
    pub(crate) fn changes_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        match args.first().and_then(|action| action.as_str()) {
            Some("look") => {
                let Some(panel) = &mut self.sync.panel else { return };
                if panel.known.lit == Some(at) || at >= panel.places.len() {
                    return;
                }
                panel.known.lit = Some(at);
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

    fn face(name: &str) -> Face {
        Face { name: name.into(), color: 0 }
    }
    fn row(name: &str) -> Row {
        Row { icon: "film".into(), name: name.into(), detail: "Trimmed".into() }
    }

    #[test]
    fn the_panel_says_whose_and_what_a_press_does() {
        let mut known = Known {
            by: vec![face("ana")],
            others: Some(vec![face("ana"), face("kit")]),
            me: Some(face("robin")),
            ..Known::default()
        };
        // Before the changes are read nothing is counted: a version isn't a thing.
        let pull = spec(Way::of(3, 0), &known);
        assert_eq!((pull.title.as_str(), pull.button.as_deref()), ("ana made changes", Some("Pull")));
        known.theirs = Some(vec![row("Title")]);
        assert_eq!(spec(Way::Pull, &known).title, "ana changed 1 thing");
        known.mine = Some(vec![row("Pier"), row("Cranes")]);
        let push = spec(Way::of(0, 2), &known);
        assert_eq!((push.title.as_str(), push.detail.as_str()), ("You changed 2 things", "ana and kit can pull it once you push."));
        let both = spec(Way::of(1, 2), &known);
        assert_eq!(both.button.as_deref(), Some("Pull and Push"));
        assert_eq!(both.groups.iter().map(|group| group.rows.len()).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(spec(Way::of(0, 0), &known).button, None);
        // Offline it still shows, and offers nothing it can't do.
        known.offline = true;
        let push = spec(Way::Push, &known);
        assert_eq!((push.detail.as_str(), push.button), ("You’re offline. Push when you’re back.", None));
        assert_eq!(push.groups[0].rows.len(), 2);
    }
    #[test]
    fn everybody_has_a_colour_of_their_own_and_the_same_on_every_mac() {
        let tokens = pm_design::Tokens::default();
        let people = ["ana", "kit", "robin", "sam", "ada", "lee", "max"].map(String::from);
        let mut colors: Vec<_> = people.iter().map(|name| color(name, &people, &tokens)).collect();
        let mut turned = people.clone();
        turned.reverse();
        assert_eq!(colors[0], color("ana", &turned, &tokens));
        colors.sort_unstable();
        colors.dedup();
        assert_eq!(colors.len(), 7);
    }
    #[test]
    fn a_change_reads_as_what_it_is_of_and_what_was_done() {
        let change = |name: &str, line: &str, layer: &str| Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some(layer.into()),
            id: "a".into(),
            name: name.into(),
            line: line.into(),
            parts: vec![],
            place: None,
        };
        let said = |change: Change| {
            let Row { icon, name, detail } = row(&change);
            (icon, name, detail)
        };
        let is = |icon: &str, name: &str, detail: &str| (icon.to_owned(), name.to_owned(), detail.to_owned());
        assert_eq!(said(change("Pier.mp4", "Pier.mp4 trimmed", "video")), is("film", "Pier.mp4", "Trimmed"));
        assert_eq!(said(change("Title", "Title: new text", "text")), is("textformat", "Title", "New text"));
        assert_eq!(said(change("Rig", "Something else", "null")), is("null", "Rig", "Changed"));
    }
    #[test]
    fn up_to_date_says_who_has_it_and_never_guesses() {
        let mut known = Known { me: Some(face("robin")), others: Some(vec![face("ana"), face("kit")]), ..Known::default() };
        let title = |known: &Known| spec(Way::Same, known).title;
        // Nobody said yet.
        assert_eq!(title(&known), "You have the newest version");
        known.have = vec![face("ana")];
        known.older = vec![face("kit")];
        let same = spec(Way::Same, &known);
        assert_eq!((same.title.as_str(), same.detail.as_str()), ("You and ana have this version", "kit still has an older one."));
        known.have = known.others.clone().unwrap();
        assert_eq!(title(&known), "Everyone has this version");
    }
    #[test]
    fn a_frame_that_cant_be_drawn_says_why_in_its_place() {
        let known = Known { after: Frame::Missing("Pier Night.mov isn’t here".into()), ..Known::default() };
        let after = spec(Way::Pull, &known).sides.remove(1);
        assert_eq!((after.picture, after.missing.as_deref()), (None, Some("Pier Night.mov isn’t here")));
    }
}
