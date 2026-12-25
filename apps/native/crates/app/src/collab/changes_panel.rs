//! What a push would send and a pull would bring, as the panel under the
//! titlebar's button says and shows it. It is read and drawn as soon as the
//! button says there is something, so it is all there when it opens. All of it
//! is from this Mac's own history, and nothing is changed by looking.
use super::{avatars, clash_panel, compared::{Compared, Item, Part, Place, sorted}, conflict_sheet::counted};
use crate::{
    see_changes::Pulled,
    session::Controller,
    versions::{State, Versions},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::{
    shared::Behind,
    transfer::Took,
    wire::{Sha1, Uuid, avatar::Who, sync::WhoHas},
};
use pm_design::Tokens;
use pm_kernel::{project_changes::Change, project_merge::{self, Conflict}};
use pm_model::shared_tree::encode_name;
use pm_panel_timeline::changes::By;
use pm_project_history::{Files, ObjectId, ProjectHistory};
use pm_shell::{
    avatar::{Avatar, Person, names},
    versions::Spec,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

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

/// What is known of the two versions so far; the rest fills in.
#[derive(Debug, Default)]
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
    pub two: Compared,
    /// Only this person has the branch so far.
    pub first: bool,
    /// The cloud can't be reached, so nothing can go or come.
    pub offline: bool,
    /// Said in the heading, where there is more to it than when.
    pub note: String,
    /// When everybody made the last of it, by name, and the newest version.
    pub last: BTreeMap<String, i64>,
    pub when: Option<i64>,
}
/// "26 min ago"
pub(super) fn ago(at: i64) -> String {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at.max(0) as u64);
    match crate::error_log::age(at) {
        age if age == "Now" => "just now".into(),
        age => age,
    }
}
fn called(of: &[Person]) -> String {
    names(of.iter().map(|one| one.name.as_str()))
}

/// `people` as their changes stand in `items`.
fn first_first(people: &mut [Person], items: &[Item]) {
    people.sort_by_key(|one| items.iter().position(|item| item.by.as_ref() == Some(&one.name)).unwrap_or(usize::MAX));
}

/// The panel for what is `known`.
pub fn spec(way: Way, known: &Known, t: &Tokens) -> Spec {
    // What this person did on another Mac comes in as well, but is no news.
    let own = known.by.is_empty() && known.elsewhere;
    let who = if known.by.is_empty() { "Someone".into() } else { called(&known.by) };
    let own_name = known.me.as_ref().map(|me| &me.name);
    let (groups, lit) = known.two.groups(|part: &Part| {
        let name = match &part.by {
            Some(name) => name.clone(),
            None if part.mine => "You".into(),
            None => "You, on another Mac".into(),
        };
        let last = part.by.as_ref().or(own_name.filter(|_| !part.mine)).and_then(|name| known.last.get(name));
        last.map_or(name.clone(), |at| format!("{name} · {}", ago(*at)))
    });
    let alone = way == Way::Push && known.others.as_ref().is_some_and(Vec::is_empty);
    let note = match way {
        Way::Push if known.offline => "You’re offline. Push when you’re back.".into(),
        Way::Pull | Way::Both if known.offline => "You’re offline. Pull when you’re back.".into(),
        Way::Same if known.offline => "You’re offline, so there may be a newer one.".into(),
        _ if !known.note.is_empty() => known.note.clone(),
        _ if alone => "Nobody else is in this project yet.".into(),
        // Several people's each stand with their own.
        Way::Pull if groups.len() < 2 => known.when.map(ago).unwrap_or_default(),
        _ => String::new(),
    };
    // Offline it only shows: a press couldn't do it.
    let does = |button: &str| (!known.offline).then(|| button.to_owned());
    let me = || known.me.iter().cloned().collect::<Vec<_>>();
    let base = Spec { ratio: known.two.ratio, groups, lit, note, ..Spec::default() };
    match way {
        Way::Pull => Spec {
            people: if own { me() } else { known.by.clone() },
            title: if own { "You, on another Mac".into() } else { who },
            sides: known.two.sides("Now", "After", t),
            button: does("Pull"),
            ..base
        },
        // A branch goes to the others as it is, too.
        Way::Push if known.first && known.two.items().is_empty() => Spec {
            people: me(),
            title: "Only you have this branch".into(),
            sides: known.two.one("This version", t),
            button: does("Push"),
            ..base
        },
        Way::Push => Spec {
            people: me(),
            title: "Your changes".into(),
            sides: known.two.sides("Before", "Now", t),
            button: does("Push"),
            ..base
        },
        Way::Both => Spec {
            people: if own { me() } else { known.by.clone() },
            title: match known.by.as_slice() {
                _ if own => "You, here and on another Mac".into(),
                [one, two] => format!("{}, {} and you", one.name, two.name),
                [one, rest @ ..] if !rest.is_empty() => format!("{}, {} others and you", one.name, rest.len()),
                _ => format!("{who} and you"),
            },
            sides: known.two.sides("Now", "Together", t),
            button: does("Pull and Push"),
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
            sides: known.two.one("This version", t),
            ..base
        },
    }
}

/// What the panel is of: the same is the same panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    way: Way,
    first: bool,
    newest: Option<ObjectId>,
    whose: Whose,
    /// The project as it is open.
    open: Option<(u64, u64)>,
    name: Option<String>,
}
/// What there is to look at, whether or not the panel is open.
pub struct Panel {
    key: Key,
    known: Known,
    /// It is on the screen.
    open: bool,
    /// `None` in a review launch, whose pictures are made up.
    versions: Option<Versions>,
    /// What it asks once it is pressed, until that is drawn.
    both: Option<Both>,
    /// Ends what is still read for it.
    stop: Arc<AtomicBool>,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Panel {
    pub(super) fn compared(&mut self) -> (&mut Compared, Option<Versions>, bool) {
        // What one works on changes too often to have all of it ready.
        let ahead = self.open || self.key.way != Way::Push;
        (&mut self.known.two, self.versions.clone(), ahead)
    }
}
/// The same things both changed.
#[derive(Clone, Debug)]
struct Both {
    /// Base, ours and theirs.
    three: [Arc<Files>; 3],
    clashes: Vec<Conflict>,
}
/// What of the two versions is read before anything is drawn.
struct Read {
    states: [Option<State>; 2],
    /// What comes in, then what goes out.
    items: Vec<Item>,
    clash: Option<Both>,
    when: Option<i64>,
    last: BTreeMap<String, i64>,
}
/// Whose changes come in, as the cloud says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Whose {
    by: Vec<Who>,
    /// Some are this person's own, from another Mac.
    elsewhere: bool,
}
impl Whose {
    pub(super) fn is(behind: &Behind) -> Self {
        Self { by: behind.by.clone(), elsewhere: behind.mine }
    }
    /// The same for a branch that `names` worked on, one of them maybe `me`.
    pub(super) fn named(names: &[String], me: Option<&str>) -> Self {
        let others = names.iter().filter(|name| Some(name.as_str()) != me);
        let by: Vec<Who> = others.map(|name| Who { id: String::new(), name: name.clone(), avatar: None }).collect();
        Self { elsewhere: by.len() < names.len(), by }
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
            return changes.into_iter().map(|change| Item { change, by: by.clone(), mine: false }).collect();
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
        let mut items: Vec<Item> = changes.into_iter().map(|change| Item { by: by(&change), change, mine: false }).collect();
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
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item { change, by: None, mine: true }).collect::<Vec<_>>();
    let said = |e: pm_project_history::Error| e.to_string();
    let open = State::Open;
    let newest = || newest.ok_or("The other version isn’t on this Mac yet.");
    let made = |id: ObjectId| Some(history.version(id).ok()?.time);
    let last = |has, newest| history.last_by(has, newest).unwrap_or_default();
    Ok(match way {
        Way::Same => {
            let when = history.head().map_err(said)?.and_then(made);
            Read { states: [None, Some(open)], items: vec![], clash: None, when, last: BTreeMap::new() }
        }
        Way::Push => {
            let sent = history.sent().map_err(said)?.ok_or("Nobody else has a version yet.")?;
            let items = mine(versions.changes(&State::Version(sent), &open)?);
            Read { states: [Some(State::Version(sent)), Some(open)], items, clash: None, when: None, last: BTreeMap::new() }
        }
        Way::Pull => {
            let newest = newest()?;
            let theirs = versions.changes(&open, &State::Version(newest))?;
            let head = history.head().map_err(said)?;
            let theirs = whose.of(theirs, authors(head, newest));
            let states = [Some(open), Some(State::Version(newest))];
            Read { states, items: theirs, clash: None, when: made(newest), last: last(head, newest) }
        }
        Way::Both => {
            let newest = newest()?;
            let head = history.head().map_err(said)?.ok_or("This project has no version yet.")?;
            let base = history.merge_base(head, newest).map_err(said)?.ok_or("The two versions have nothing in common.")?;
            let sides = [State::Version(base), State::Open, State::Version(newest)];
            let [was, ours, theirs] = [&sides[0], &sides[1], &sides[2]].map(|side| versions.files(side));
            let (was, ours, theirs) = (was?, ours?, theirs?);
            let merged = project_merge::merge(&was, &ours, &theirs, &BTreeMap::new()).map_err(|e| e.to_string())?;
            let mut items = whose.of(versions.changes(&sides[0], &sides[2])?, authors(Some(head), newest));
            items.extend(mine(versions.changes(&sides[0], &sides[1])?));
            Read {
                items,
                clash: (!merged.conflicts.is_empty()).then(|| Both { three: [was, ours, theirs], clashes: merged.conflicts }),
                states: [Some(open), Some(State::Files(Arc::new(merged.files)))],
                when: made(newest),
                last: last(Some(head), newest),
            }
        }
    })
}
impl Controller {
    /// What there is to push or pull; `None` where a press does it itself.
    fn looks(&self, cx: &gpui::App) -> Option<(Key, bool)> {
        let status = self.sharing_status(cx).filter(|status| self.plain(status))?;
        let state = self.sharing_state(cx)?;
        // What was undone counts as an edit, and isn't theirs to push.
        // Nor is what a pull has put in the project and is still saving.
        let own = !state.undone() && super::sync::took(status).is_none();
        let ahead = if own { state.ahead + usize::from(self.edited()) } else { 0 };
        let way = match Way::of(state.behind.count(), ahead) {
            Way::Same if !state.there => Way::Push,
            way => way,
        };
        let key = Key {
            way,
            first: !state.there,
            newest: state.newest,
            whose: Whose::is(&state.behind),
            open: self.published.as_ref().map(|published| (published.snapshot.doc_id, published.revision())),
            name: self.sharing_name().map(|name| name.to_string()),
        };
        Some((key, status.offline))
    }
    /// Shows what would go or come. Where there is nothing to show, a press
    /// does what the menu command does, unless it may `only` look: an agent
    /// pushes and pulls through its own calls.
    pub(crate) fn sync_looked(&mut self, only: bool, cx: &mut Context<Self>) {
        if self.host.borrow().versions_open() {
            return self.host.borrow_mut().close_versions();
        }
        let closed = self.sync.panel_closed.take();
        if closed.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(400)) {
            return;
        }
        let ready = self.looks(cx).is_some_and(|(key, offline)| {
            #[cfg(debug_assertions)]
            if super::fake_project::project().is_some() {
                self.make_up(key, offline, cx);
                return true;
            }
            if self.sync.panel.as_ref().is_none_or(|panel| panel.key != key) && !self.read_changes(key, cx) {
                return false;
            }
            if let Some(panel) = &mut self.sync.panel {
                panel.known.offline = offline;
            }
            true
        });
        if !ready {
            if !only {
                self.sync_clicked(cx);
            }
            return;
        }
        if let Some(panel) = &mut self.sync.panel {
            panel.open = true;
            panel.known.two.afresh();
        }
        self.show_changes();
        self.draw_compared(Place::Sync, cx);
        self.read_people(cx);
    }
    /// Has what the button would show ready, once nothing changed for a moment.
    pub(crate) fn warm_changes(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            return;
        }
        if self.sync.panel.as_ref().is_some_and(|panel| panel.open) {
            return;
        }
        let looks = self.looks(cx).map(|(key, _)| key).filter(|key| key.way != Way::Same);
        if self.sync.panel.as_ref().map(|panel| &panel.key) == looks.as_ref() {
            return;
        }
        (self.sync.panel, self.sync.warming) = (None, None);
        let Some(key) = looks else { return };
        let wait = std::time::Duration::from_millis(if key.way == Way::Push { 2500 } else { 300 });
        self.sync.warming = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |v, cx| {
                if v.sync.panel.is_none() && v.looks(cx).is_some_and(|(now, _)| now == key) {
                    v.read_changes(key, cx);
                }
            });
        }));
    }
    /// Starts to read and draw what `key` is of; whether there is a history to
    /// read it from.
    fn read_changes(&mut self, key: Key, cx: &mut Context<Self>) -> bool {
        let Some(versions) = self.versions() else { return false };
        let Some(history) = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published)) else {
            return false;
        };
        let known = Known {
            by: avatars::people(&key.whose.by),
            elsewhere: key.whose.elsewhere,
            me: avatars::me(cx),
            first: key.first,
            two: Compared::new(self.frame_ratio()),
            ..Known::default()
        };
        let (way, newest, whose) = (key.way, key.newest, key.whose.clone());
        let stop = Arc::new(AtomicBool::new(false));
        self.sync.panel = Some(Panel {
            key,
            known,
            open: false,
            versions: Some(versions.clone()),
            both: None,
            stop: stop.clone(),
        });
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
        true
    }
    /// Width over height of the open composition: the pictures' places take
    /// it before there is a picture.
    pub(super) fn frame_ratio(&self) -> f64 {
        let size = self.published.as_ref().map(|published| crate::poster::frame_of(published).0);
        size.map_or(0., |(w, h)| f64::from(w) / f64::from(h))
    }
    /// The panel of a review launch.
    #[cfg(debug_assertions)]
    fn make_up(&mut self, key: Key, offline: bool, cx: &mut Context<Self>) {
        let (me, others, items) = super::fake_project::changes(key.way, &key.whose.by);
        let (me, others) = (avatars::person(&me), avatars::people(&others));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs() as i64);
        let by = avatars::people(&key.whose.by);
        let mut known = Known {
            me: Some(me),
            have: others.iter().take(1).cloned().collect(),
            older: others.iter().skip(1).cloned().collect(),
            others: Some(others),
            last: by.iter().zip([12, 47, 125]).map(|(one, ago)| (one.name.clone(), now - ago * 60)).collect(),
            when: Some(now - 12 * 60),
            by,
            offline,
            ..Known::default()
        };
        known.two.read([None, None], items);
        self.sync.panel = Some(Panel { key, known, open: true, versions: None, both: None, stop: Arc::default() });
        self.draw_compared(Place::Sync, cx);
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
    /// Marks what came in between two versions on the timeline, as theirs who
    /// made it: with a pull, or a branch that was `merged`.
    pub(crate) fn pull_took(&mut self, took: Took, merged: bool, cx: &mut Context<Self>) {
        let Some(whose) = self.sync.pulling.take() else { return };
        let Took { went, label } = took;
        let Some(versions) = self.versions() else { return };
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        // The window hears of the pull a moment later than the kernel.
        let now = self.session.as_ref().and_then(|session| self.kernel.published(&session.project));
        let Some(at) = now.map(|now| (now.snapshot.doc_id, now.revision())) else { return };
        let work = cx.background_spawn(async move {
            let changes = versions.changes(&State::Version(went.0), &State::Version(went.1))?;
            let authors = || history.and_then(|history| history.authors(Some(went.0), went.1).ok()).unwrap_or_default();
            // Named in the order the panel had them.
            let items = sorted(whose.of(changes, authors));
            let mut people = avatars::people(&whose.by);
            first_first(&mut people, &items);
            Ok::<_, String>((items, people, whose.elsewhere))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok((items, mut people, elsewhere)) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                for one in people.iter_mut().filter(|one| matches!(one.avatar, Avatar::Unknown)) {
                    if let Some(known) = v.sync.people.get(&one.name) {
                        one.avatar = known.avatar.clone();
                    }
                }
                let by = |avatar: Avatar, name: String| By { name, avatar: serde_json::to_value(&avatar).unwrap_or_default() };
                let me = crate::cloud::avatar(cx);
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
                    None if elsewhere => by(me, "You".into()),
                    None => by(Avatar::Unknown, "Someone".into()),
                };
                let this = cx.entity().downgrade();
                avatars::photos(&people, cx, move |cx| {
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                if !v.show_pulled(Pulled { by, changes: Arc::new(changes), at, merged }, cx) {
                    v.say(format!("{label}."), cx);
                }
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
    pub(super) fn show_changes(&mut self) {
        let Some(panel) = self.sync.panel.as_mut().filter(|panel| panel.open) else { return };
        panel.known.two.follow();
        let spec = spec(panel.key.way, &panel.known, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    fn changes_read(&mut self, read: Result<Read, String>, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.sync.panel else { return };
        let known = &mut panel.known;
        match read {
            Ok(read) => {
                known.two.read(read.states, read.items);
                first_first(&mut known.by, known.two.items());
                (known.when, known.last) = (read.when, read.last);
                panel.both = read.clash.clone();
                if let Some(both) = &read.clash {
                    known.note = format!("You both changed {}. You choose next.", counted(both.clashes.len(), "thing").replace("1 thing", "the same thing"));
                }
            }
            // What it would do is still true, and still works.
            Err(why) => known.two.failed(why),
        }
        self.show_changes();
        self.draw_compared(Place::Sync, cx);
    }
    /// The panel's own pictures are drawn: what it asks next is.
    pub(super) fn draw_both(&mut self, cx: &mut Context<Self>) {
        let (ratio, room) = (self.frame_ratio(), pm_shell::versions::room(&self.host.borrow().tokens, self.frame_ratio(), true, false));
        let Some(panel) = &mut self.sync.panel else { return };
        let (Some(both), Some(versions), stop) = (panel.both.take(), panel.versions.clone(), panel.stop.clone()) else { return };
        let work = cx.background_spawn(async move {
            clash_panel::draw_first(&versions, &both.three, both.clashes, ratio, room, &|| stop.load(Ordering::Relaxed))
        });
        // What can't be read now is said when it asks.
        cx.spawn(async move |_, _| drop(work.await)).detach();
    }
    /// What was pressed in the panel.
    pub(crate) fn changes_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        match args.first().and_then(|action| action.as_str()) {
            Some("look") => {
                let Some(panel) = &mut self.sync.panel else { return };
                if panel.known.two.pick(at) {
                    self.show_changes();
                    self.draw_compared(Place::Sync, cx);
                }
            }
            Some("go") => {
                let Some(panel) = self.sync.panel.take() else { return };
                self.host.borrow_mut().close_versions();
                self.sync.then_push = panel.key.way == Way::Both;
                self.sync_clicked(cx);
            }
            Some("closed") => {
                // It stays ready: closed isn't pulled.
                let Some(panel) = &mut self.sync.panel else { return };
                panel.open = false;
                self.sync.panel_closed = Some(std::time::Instant::now());
                self.warm_changes(cx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{*, super::compared::{Frame, Pair, tests::change}};
    use pm_shell::versions::Shown;

    fn item(name: &str, by: &str) -> Item {
        Item { change: change(name, &format!("{name} trimmed"), "video"), by: (!by.is_empty()).then(|| by.into()), mine: by.is_empty() }
    }
    fn two(items: Vec<Item>) -> Compared {
        let mut two = Compared::default();
        two.read([None, None], items);
        two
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
            ..Known::default()
        };
        let pull = said(Way::of(3, 0), &known);
        assert_eq!((pull.title.as_str(), pull.button.as_deref()), ("ana", Some("Pull")));
        // One place for faces, and never this person's own on a pull.
        assert_eq!(pull.people, people(&["ana"]));
        known.two = two(vec![item("Title", "ana"), item("Pier", ""), item("Cranes", "")]);
        let both = said(Way::of(1, 2), &known);
        assert_eq!((both.title.as_str(), both.button.as_deref()), ("ana and you", Some("Pull and Push")));
        assert_eq!(both.people, people(&["ana"]));
        let headings: Vec<_> = both.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["ana", "You"]);
        known.two = two(vec![item("Pier", ""), item("Cranes", "")]);
        let push = said(Way::of(0, 2), &known);
        assert_eq!((push.title.as_str(), push.button.as_deref()), ("Your changes", Some("Push")));
        assert_eq!((push.people, push.note.as_str()), (people(&["robin"]), ""));
        assert_eq!(said(Way::of(0, 0), &known).button, None);
        // Offline it still shows, and offers nothing it can't do.
        known.offline = true;
        let push = said(Way::Push, &known);
        assert_eq!((push.button, push.note.as_str()), (None, "You’re offline. Push when you’re back."));
        known.by = people(&["ana", "kit", "sam", "lee"]);
        assert_eq!(said(Way::Pull, &known).title, "ana and 3 others");
        known.offline = false;
        assert_eq!(said(Way::Both, &known).title, "ana, 3 others and you");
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
        let mut known = Known { by: avatars::people(&whose.by), elsewhere: true, two: two(items), ..Known::default() };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
        known.last = [("ana".to_owned(), now - 26 * 60), ("sam".to_owned(), now)].into();
        let pull = said(Way::Pull, &known);
        // When stands with each, so the heading has nothing to add.
        assert_eq!((pull.title.as_str(), pull.note.as_str()), ("ana and sam", ""));
        let headings: Vec<_> = pull.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["ana · 26 min ago", "sam · just now", "You, on another Mac"]);
        known.by.clear();
        known.two = two(vec![]);
        assert_eq!(said(Way::Pull, &known).title, "You, on another Mac");
    }
    #[test]
    fn many_changes_of_one_kind_are_one_row_that_steps_through_them() {
        let later = |n: usize| {
            let name = format!("Shot {n}.mov");
            Item { change: change(&name, &format!("{name} moved {n} s later"), "video"), by: Some("ana".into()), mine: false }
        };
        let mut theirs: Vec<Item> = (1..=20).map(later).collect();
        theirs.push(Item { change: change("Title", "Title: new text", "text"), by: Some("ana".into()), mine: false });
        let mut known = Known { by: people(&["ana"]), two: two(theirs.clone()), ..Known::default() };
        known.two.lit = Some(4);
        let rows = said(Way::Pull, &known).groups.remove(0).rows;
        assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["Shot 5.mov and 19 more", "Title"]);
        assert_eq!(rows[0].detail, "Moved later");
        known.two.lit = Some(20);
        assert_eq!(said(Way::Pull, &known).lit, Some(1));
        // A handful is said one by one, and by how much.
        theirs.truncate(5);
        known.two = two(theirs);
        assert_eq!(said(Way::Pull, &known).groups[0].rows[1].detail, "Moved 2 s later");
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
        let why = "Pier Night.mov isn’t here".to_owned();
        let pair = Pair { after: Frame::Missing(why.clone()), lacks: Some("without Pier.mov".into()), ..Pair::default() };
        let mut known = Known::default();
        known.two.pairs.insert(None, pair);
        let after = said(Way::Pull, &known).sides.remove(1);
        assert_eq!((after.shown, after.note.as_str()), (Shown::Missing(why), "without Pier.mov"));
    }
}
