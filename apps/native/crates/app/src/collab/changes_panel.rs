//! What a push would send and a pull would bring, as the panel under the
//! titlebar's button says and shows it. It is read and drawn as soon as the
//! button says there is something, so it is all there when it opens. All of it
//! is from this Mac's own history, and nothing is changed by looking. What
//! both sides changed is chosen here, before anything is pulled; a pull or a
//! merge that stops at some of it comes back to this panel.
use super::{
    asking, avatars,
    clashes::{self, Asks, Naming, Two},
    compared::{Compared, Item, Part, Place, Waits, sorted},
    conflict_sheet::{Settled, counted},
    told::Told,
};
use crate::{
    see_changes::Pulled,
    session::Controller,
    sharing::Ask,
    versions::{State, Versions},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::{
    shared::{Asked, Behind, Conflicts, Goes, Presence, Question},
    transfer::Took,
    wire::{Sha1, Uuid, avatar::Who, sync::WhoHas},
};
use pm_design::Tokens;
use pm_kernel::project_changes::{About, Change, Kind, Shows};
use pm_model::shared_tree::encode_name;
use pm_panel_timeline::changes::{By, Came};
use pm_project_history::{
    BranchId, ObjectId, ProjectHistory,
    undone::{pulled_in, undone},
};
use pm_shell::{
    avatar::{Avatar, Person, names},
    versions::{self, Spec},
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
    /// One branch comes into another.
    Merge,
    /// The branch was taken away for everyone, and can come back.
    Back,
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
    /// The branch that goes to them, where it isn't Main.
    pub branch: Option<String>,
    /// Only this person has it so far.
    pub first: bool,
    /// It was taken away: what it is called, and by whom.
    pub gone: Option<[String; 2]>,
    /// The cloud can't be reached, so nothing can go or come.
    pub offline: bool,
    /// The branches of a merge, the one it goes into first.
    pub merges: Option<[String; 2]>,
    /// An agent asked for the pull alone.
    pub only_pull: bool,
    /// When everybody made the last of it, by name, and the newest version.
    pub last: BTreeMap<String, i64>,
    pub when: Option<i64>,
    /// What somebody of the workspace looks at before it is theirs.
    pub waits: Option<String>,
}
/// "26 min ago"
pub(super) fn ago(at: i64) -> String {
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at.max(0) as u64);
    match crate::error_log::age(at) {
        age if age == "Now" => "just now".into(),
        age => age,
    }
}
pub(super) fn called(of: &[Person]) -> String {
    names(of.iter().map(|one| one.name.as_str()))
}

/// `people` as their changes stand in `items`.
fn first_first(people: &mut [Person], items: &[Item]) {
    people.sort_by_key(|one| items.iter().position(|item| item.by.as_ref() == Some(&one.name)).unwrap_or(usize::MAX));
}

/// "You and Ana Reyes both changed 3 things".
fn clashing(by: &[Person], own: bool, n: usize) -> String {
    let what = if n == 1 { "this".to_owned() } else { format!("{n} things") };
    match by {
        _ if own => format!("You changed {what} on both Macs"),
        [] => format!("You and someone else both changed {what}"),
        [one] => format!("You and {} both changed {what}", one.name),
        more => format!("You and {} others changed {}", more.len(), if n == 1 { "this".into() } else { format!("the same {n} things") }),
    }
}
/// The panel for what is `known`.
pub fn spec(way: Way, known: &Known, t: &Tokens) -> Spec {
    // What this person did on another Mac comes in as well, but is no news.
    let own = known.by.is_empty() && known.elsewhere;
    let who = if known.by.is_empty() { "Someone".into() } else { called(&known.by) };
    let own_name = known.me.as_ref().map(|me| &me.name);
    let (groups, lit) = known.two.groups(|part: &Part| {
        let name = match &part.by {
            _ if known.merges.is_some() => known.merges.iter().map(|[_, from]| from.clone()).collect(),
            Some(name) => name.clone(),
            None if part.mine => "You".into(),
            None => "You, on another Mac".into(),
        };
        let last = part.by.as_ref().or(own_name.filter(|_| !part.mine)).and_then(|name| known.last.get(name));
        last.map_or(name.clone(), |at| format!("{name} · {}", ago(*at)))
    });
    // A press takes all of it, whichever is looked at.
    let many = Some(known.two.items().len()).filter(|n| *n > 1).map(|n| counted(n, "change"));
    let note = match way {
        Way::Push if known.offline => "You’re offline. Push when you’re back.".into(),
        Way::Pull | Way::Both if known.offline => "You’re offline. Pull when you’re back.".into(),
        Way::Same if known.offline => "You’re offline, so there may be a newer one.".into(),
        _ if known.two.about().is_some() => known.two.about().unwrap_or_default(),
        // Several people's each stand with their own.
        Way::Pull | Way::Merge if groups.len() < 2 => {
            let when = known.when.map(ago);
            many.clone().filter(|_| way == Way::Pull).into_iter().chain(when).collect::<Vec<_>>().join(" · ")
        }
        Way::Pull | Way::Both => many.clone().unwrap_or_default(),
        _ => String::new(),
    };
    let all = |does: &str| if many.is_some() { format!("{does} All") } else { does.to_owned() };
    // Offline it only shows: a press couldn't do it.
    let does = |button: &str| (!known.offline).then(|| button.to_owned());
    let me = || known.me.iter().cloned().collect::<Vec<_>>();
    let clashes = known.two.asks.as_ref().map_or(0, Asks::len);
    let asks = clashes > 0;
    let base = Spec {
        ratio: known.two.ratio,
        groups,
        lit,
        note,
        choices: asks,
        waits: if known.two.settled() { versions::Waits::No } else { versions::Waits::Button },
        other: (asks && !known.offline).then(|| "Ask the Agent".into()),
        other_help: "The agent keeps what fits the edit best, and asks you when it isn’t clear.".into(),
        ..Spec::default()
    };
    match way {
        Way::Pull => Spec {
            people: if own { me() } else { known.by.clone() },
            title: if own { "You, on another Mac".into() } else { who },
            sides: known.two.sides("Now", "After", t),
            button: does(&all("Pull")),
            ..base
        },
        Way::Push => {
            // A branch goes to the others as it is, too.
            let whole = known.first && known.two.items().is_empty();
            let what = match (&known.two.items, whole) {
                (_, true) => "Only you have this branch".to_owned(),
                (Some(items), _) if !items.is_empty() => counted(items.len(), "change"),
                (Some(_), _) => "Nothing looks different".into(),
                (None, _) => "Your changes".into(),
            };
            let what = known.waits.iter().fold(what, |what, waits| format!("{what} · {waits}"));
            // Who gets it, where there is anybody else.
            let to = known.others.clone().unwrap_or_default();
            let push = |to| match &known.branch {
                Some(branch) => format!("Push {branch} to {}", called(to)),
                None => format!("Push to {}", called(to)),
            };
            let (title, note) = match to.as_slice() {
                [] => (what, base.note.clone()),
                to if base.note.is_empty() => (push(to), what),
                to => (push(to), base.note.clone()),
            };
            Spec {
                people: to,
                title,
                note,
                sides: if whole { known.two.one("This version", t) } else { known.two.sides("Before", "Now", t) },
                button: does(&all("Push")),
                ..base
            }
        }
        Way::Both => Spec {
            // Whose is whose stands over the pictures.
            people: if asks { vec![] } else if own { me() } else { known.by.clone() },
            title: match known.by.as_slice() {
                by if asks => clashing(by, own, clashes),
                _ if own => "You, here and on another Mac".into(),
                [one, two] => format!("{}, {} and you", one.name, two.name),
                [one, rest @ ..] if !rest.is_empty() => format!("{}, {} others and you", one.name, rest.len()),
                _ => format!("{who} and you"),
            },
            sides: known.two.sides("Now", "After", t),
            button: does(&if known.only_pull { all("Pull") } else { "Pull and Push".into() }),
            ..base
        },
        Way::Merge => {
            let [into, from] = known.merges.clone().unwrap_or_default();
            Spec {
                people: known.by.clone(),
                title: from,
                sides: known.two.sides(&into, "After", t),
                button: does(&format!("Merge into {into}")),
                of_branch: true,
                ..base
            }
        }
        Way::Back => {
            let [title, note] = known.gone.clone().unwrap_or_default();
            Spec { title, note, sides: known.two.one("This version", t), button: does("Bring Back"), ..base }
        }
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
    going: Vec<Goes>,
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
    /// The pull or merge that stopped at what it asks, and who asked for it.
    stopped: Option<(Ask, Asked, Told)>,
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
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
    /// It was closed in the middle of choosing.
    pub(super) fn half(&self) -> bool {
        !self.open && self.known.two.asks.as_ref().is_some_and(Asks::any_chosen)
    }
    /// The branch whose merge it is.
    fn branch(&self) -> Option<BranchId> {
        match &self.stopped {
            Some((Ask::Merge { from, .. }, ..)) => Some(from.clone()),
            _ => None,
        }
    }
}
/// What of the two versions is read before anything is drawn.
#[derive(Default)]
struct Read {
    states: [Option<State>; 2],
    /// What both changed, and what shows each.
    asks: Asks,
    asked: Vec<Item>,
    /// What comes in, then what goes out.
    items: Vec<Item>,
    /// Who made what a merge brings.
    by: Option<Vec<String>>,
    when: Option<i64>,
    last: BTreeMap<String, i64>,
    /// The branch a push is of, where it isn't Main.
    branch: Option<String>,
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
            return changes.into_iter().map(|change| Item::new(change, by.clone(), false)).collect();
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
        let mut items: Vec<Item> = changes.into_iter().map(|change| Item { by: by(&change), ..Item::new(change, None, false) }).collect();
        let place = |item: &Item| self.by.iter().position(|who| Some(&who.name) == item.by.as_ref()).unwrap_or(usize::MAX);
        items.sort_by_key(place);
        items
    }
}
/// Has `items` name the extensions that go too. A version that was saved may
/// name one already.
fn take_along(items: &mut Vec<Item>, going: &[Goes]) {
    items.retain(|item| !item.mine || item.change.about != About::Extensions || going.iter().all(|one| one.cloud_id.as_str() != item.change.id));
    items.extend(going.iter().map(|one| {
        let name = super::extensions::called(one.id.as_str());
        let done = if one.lets_go { "uses the newest version again" } else { "updated" };
        let change = Change {
            kind: Kind::Changed,
            about: About::Extensions,
            layer_type: None,
            id: one.cloud_id.to_string(),
            line: format!("{name} {done}"),
            name,
            said: vec![],
            parts: vec![],
            place: None,
            spans: [None; 2],
            shows: Shows::Picture,
        };
        Item::new(change, None, true)
    }));
}
/// Who looks at what a guest changed in `going`, of the extensions of
/// `workspace`.
fn waits(going: &[Goes], workspace: &str) -> Option<String> {
    let names: Vec<String> = going.iter().filter(|one| !one.lets_go).map(|one| super::extensions::called(one.id.as_str())).collect();
    let what = if names.len() == 1 { "change" } else { "changes" };
    (!names.is_empty()).then(|| format!("Someone at {workspace} reviews your {what} to {}", super::share_sheet::listed(&names)))
}
fn read(
    way: Way,
    versions: &Versions,
    history: &ProjectHistory,
    newest: Option<ObjectId>,
    held: Option<ObjectId>,
    whose: &Whose,
) -> Result<Read, String> {
    let authors = |has: Option<ObjectId>, newest| move || history.authors(has, newest).unwrap_or_default();
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item::new(change, None, true)).collect::<Vec<_>>();
    let said = |e: pm_project_history::Error| e.to_string();
    let open = State::Open;
    let newest = || newest.ok_or("The other version isn’t on this Mac yet.");
    let made = |id: ObjectId| Some(history.version(id).ok()?.time);
    let last = |has, newest| history.last_by(has, newest).unwrap_or_default();
    Ok(match way {
        Way::Same | Way::Back => {
            let when = history.head().map_err(said)?.and_then(made);
            Read { states: [None, Some(open)], when, ..Read::default() }
        }
        Way::Push => {
            let sent = history.sent().map_err(said)?.ok_or("Nobody else has a version yet.")?;
            let items = mine(versions.changes(&State::Version(sent), &open)?);
            let branch = history.branches().map_err(said)?.into_iter().find(|branch| branch.current && !branch.id.is_main());
            Read { states: [Some(State::Version(sent)), Some(open)], items, branch: branch.map(|branch| branch.name), ..Read::default() }
        }
        Way::Pull => {
            let newest = newest()?;
            // One that was undone comes again. What this person did since isn't
            // taken back by it, so it is looked at as if there had been none.
            let pulls = history.pulls().map_err(said)?;
            if let Some(first) = undone(&pulls, held).first() {
                let base = history.merge_base(first.from, newest).map_err(said)?;
                let two = Two { base, ours: (open, first.from), theirs: (State::Version(newest), newest) };
                let mut come = both(versions, history, two, None, whose)?;
                come.items.retain(|item| !item.mine);
                return Ok(come);
            }
            let theirs = versions.changes(&open, &State::Version(newest))?;
            let head = history.head().map_err(said)?;
            let theirs = whose.of(theirs, authors(head, newest));
            let states = [Some(open), Some(State::Version(newest))];
            Read { states, items: theirs, when: made(newest), last: last(head, newest), ..Read::default() }
        }
        Way::Both => {
            let newest = newest()?;
            let head = history.head().map_err(said)?.ok_or("This project has no version yet.")?;
            let base = history.merge_base(head, newest).map_err(said)?.ok_or("The two versions have nothing in common.")?;
            let two = Two { base: Some(base), ours: (open, head), theirs: (State::Version(newest), newest) };
            both(versions, history, two, None, whose)?
        }
        Way::Merge => return Err("There is no merge to look at.".into()),
    })
}
/// What `two` come to, theirs by whoever made it.
fn both(versions: &Versions, history: &ProjectHistory, two: Two, asked: Option<Conflicts>, whose: &Whose) -> Result<Read, String> {
    let (base, ours, theirs) = (two.base, two.ours.1, two.theirs.1);
    let come = clashes::together(versions, history, two, asked)?;
    let mut items = whose.of(come.theirs, || history.authors(Some(ours), theirs).unwrap_or_default());
    items.extend(come.ours.into_iter().map(|change| Item { of: Some(come.own.clone()), ..Item::new(change, None, true) }));
    let mut by: Vec<String> = history.authors(base, theirs).unwrap_or_default().into_values().collect();
    by.sort();
    by.dedup();
    Ok(Read {
        states: come.states,
        asks: come.asks,
        asked: come.asked,
        items,
        by: Some(by),
        when: history.version(theirs).ok().map(|version| version.time),
        last: history.last_by(Some(ours), theirs).unwrap_or_default(),
        branch: None,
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
        let ahead = if own { state.ahead + usize::from(self.edited_here()) } else { 0 };
        let way = match Way::of(state.behind.count(), ahead) {
            _ if matches!(state.presence, Presence::Removed(_)) => Way::Back,
            Way::Same if state.presence != Presence::Shared => Way::Push,
            way => way,
        };
        let key = Key {
            way,
            first: state.presence != Presence::Shared,
            newest: state.newest,
            whose: Whose::is(&state.behind),
            going: state.going,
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
        self.open_changes(cx);
        // Somebody may have pushed since this Mac last asked.
        self.look_at_sharing(cx);
    }
    fn open_changes(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.sync.panel {
            panel.open = true;
            panel.known.two.afresh();
        }
        self.show_with_pictures(Place::Sync, Waits::Panel, cx);
        self.read_people(cx);
    }
    /// Has what the button would show ready, once nothing changed for a moment.
    pub(crate) fn warm_changes(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            return;
        }
        let looks = self.looks(cx).map(|(key, _)| key).filter(|key| key.way != Way::Same);
        if let Some(panel) = self.sync.panel.as_ref().filter(|panel| panel.open) {
            // Nobody chooses or presses anything in one that has nothing to
            // show, so it goes on to what there is now.
            if panel.key.way == Way::Same
                && let Some(key) = looks
                && self.read_changes(key, cx)
            {
                self.open_changes(cx);
            }
            return;
        }
        if self.sync.panel.as_ref().map(|panel| &panel.key) == looks.as_ref() {
            return;
        }
        (self.sync.panel, self.sync.warming) = (None, None);
        let Some(key) = looks else { return };
        let wait = std::time::Duration::from_millis(if key.way == Way::Push { 800 } else { 300 });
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
            others: self.sync.others.clone(),
            first: key.first,
            gone: self.gone(cx).map(|branch| [branch.name.clone(), super::branches::gone(&branch)]),
            waits: self.sharing_state(cx).filter(|state| state.role.is_guest()).and_then(|_| waits(&key.going, &self.shared_workspace(cx)?)),
            two: Compared::new(self.frame_ratio()),
            ..Known::default()
        };
        let (way, newest, whose, going) = (key.way, key.newest, key.whose.clone(), key.going.clone());
        let held = self.published.as_ref().and_then(|published| pulled_in(&published.snapshot));
        let stop = Arc::new(AtomicBool::new(false));
        self.sync.panel = Some(Panel {
            key,
            known,
            open: false,
            versions: Some(versions.clone()),
            stopped: None,
            stop: stop.clone(),
        });
        self.read_photos(cx);
        if way == Way::Push && self.sync.others.is_none() {
            // Who gets it is said as it opens.
            self.read_people(cx);
        }
        let work = cx.background_spawn(async move {
            let mut read = read(way, &versions, &history, newest, held, &whose)?;
            if matches!(way, Way::Push | Way::Both) {
                take_along(&mut read.items, &going);
            }
            Ok(read)
        });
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
        self.sync.panel = Some(Panel { key, known, open: true, versions: None, stopped: None, stop: Arc::default() });
        self.draw_compared(Place::Sync, cx);
    }
    /// Has everybody's photo in the panel once it came.
    fn read_photos(&self, cx: &mut Context<Self>) {
        let Some(known) = self.sync.panel.as_ref().map(|panel| &panel.known) else { return };
        let people: Vec<Person> = known.by.iter().chain(&known.have).chain(&known.me).chain(known.others.iter().flatten()).cloned().collect();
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
                // One this Mac never saw may as well be newer than its own.
                let has = |one: WhoHas| {
                    let commit = one.has.and_then(|has| has.commit).map(|commit| commit.0);
                    let known = commit.filter(|commit| shared.history.cloud_has(*commit).unwrap_or(false));
                    (one.user, known.map(|commit| Some(commit) == newest))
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
                // By name: the same one is named first on every Mac.
                let mut others = with(|_| true);
                others.sort_by_key(|one| one.name.to_lowercase());
                panel.known.others = Some(others);
                v.sync.others = panel.known.others.clone();
                panel.known.have = with(|newest| newest == Some(true));
                panel.known.older = with(|newest| newest == Some(false));
                v.show_changes();
                v.read_photos(cx);
            });
        })
        .detach();
    }
    /// Marks what came in between two versions on the timeline, as theirs who
    /// made it: with a pull, or with a branch that was `merged` into another.
    pub(crate) fn pull_took(&mut self, took: Took, merged: Option<[BranchId; 2]>, cx: &mut Context<Self>) {
        let Took { went, label } = took;
        // The window hears of the pull a moment later than the kernel.
        let now = self.session.as_ref().and_then(|session| self.kernel.published(&session.project));
        let at = now.map(|now| (now.snapshot.doc_id, now.revision()));
        // Told more than once, and an edit may follow the first time.
        if merged.is_none() && self.sync.brought.as_ref().is_none_or(|(version, ..)| *version != went.1) {
            self.sync.brought = at.clone().map(|(doc, revision)| (went.1, doc, revision));
        }
        let (Some(whose), Some(at)) = (self.sync.pulling.take(), at) else { return };
        let Some(versions) = self.versions() else { return };
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let work = cx.background_spawn(async move {
            let changes = versions.changes(&State::Version(went.0), &State::Version(went.1))?;
            let came = merged.map_or(Came::Pulled, |merged| {
                let branches = history.as_ref().and_then(|history| history.branches().ok()).unwrap_or_default();
                let [from, into] = merged.map(|id| branches.iter().find(|branch| branch.id == id).map_or_else(|| "a branch".into(), |branch| branch.name.clone()));
                Came::Merged { from, into }
            });
            let authors = || history.and_then(|history| history.authors(Some(went.0), went.1).ok()).unwrap_or_default();
            // Named in the order the panel had them.
            let items = sorted(whose.of(changes, authors));
            let mut people = avatars::people(&whose.by);
            first_first(&mut people, &items);
            Ok::<_, String>((items, people, whose.elsewhere, came))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok((items, mut people, elsewhere, came)) = work.await else { return };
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
                // This person stands among them where some of it is theirs.
                let mine = items.iter().any(|item| item.by.is_none()) || people.is_empty() && elsewhere;
                let changes = items.into_iter().map(|item| (item.change, Some(own(&item.by)))).collect();
                let you = mine.then(|| Person { name: "You".into(), avatar: me.clone() });
                let all: Vec<Person> = you.into_iter().chain(people.iter().cloned()).collect();
                let by = by(all.first().map(|one| one.avatar.clone()).unwrap_or_default(), called(&all));
                let faces = all.iter().map(|one| serde_json::to_value(&one.avatar).unwrap_or_default()).collect();
                let this = cx.entity().downgrade();
                avatars::photos(&people, cx, move |cx| {
                    let timeline = this.read_with(cx, |v, _| v.builtins.timeline.clone());
                    if let Ok(Some(timeline)) = timeline {
                        timeline.update(cx, |_, cx| cx.notify());
                    }
                });
                if !v.show_pulled(Pulled { came, by: Some(by), faces, changes: Arc::new(changes), at, sent: false }, cx) {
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
        if self.held(Place::Sync) {
            return;
        }
        let Some(panel) = self.sync.panel.as_mut().filter(|panel| panel.open) else { return };
        panel.known.two.follow();
        let spec = spec(panel.key.way, &panel.known, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    fn changes_read(&mut self, read: Result<Read, String>, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.sync.panel else { return };
        let branch = panel.branch();
        let known = &mut panel.known;
        match read {
            Ok(mut read) => {
                self.sync.chosen.restore(branch.as_ref(), &mut read.asks);
                known.two.read_asked(read.states, read.asks, read.asked, read.items);
                if known.merges.is_some() {
                    let person = |name: String| self.sync.people.get(&name).cloned().unwrap_or(Person { name, avatar: Avatar::Unknown });
                    known.by = read.by.unwrap_or_default().into_iter().map(person).collect();
                }
                first_first(&mut known.by, known.two.items());
                (known.when, known.last, known.branch) = (read.when, read.last, read.branch);
            }
            // Without it nothing could be chosen: a sheet asks instead.
            Err(_) if panel.stopped.is_some() => {
                self.sync.held = None;
                let stopped = self.sync.panel.take().and_then(|mut panel| panel.stopped.take());
                return stopped.into_iter().for_each(|(ask, asked, told)| self.ask_in_sheet(ask, asked, told, cx));
            }
            // What it would do is still true, and still works.
            Err(why) => known.two.failed(why),
        }
        self.name_asks(cx);
        self.show_changes();
        self.draw_compared(Place::Sync, cx);
        self.show_sync(cx);
    }
    /// Puts names and faces to what is asked, as far as they are known.
    pub(super) fn name_asks(&mut self, cx: &mut Context<Self>) {
        let me = avatars::me(cx);
        let sync = &mut self.sync;
        if let Some(Known { by, two, merges, .. }) = sync.panel.as_mut().map(|panel| &mut panel.known)
            && let Some(asks) = &mut two.asks
        {
            asks.name(&Naming { me: me.clone(), by, branches: merges.clone() });
        }
        if let Some(open) = &mut sync.branches {
            open.name_asks(me);
        }
    }
    /// The branches `ask` would merge, the one it goes into first.
    pub(super) fn merges(&self, ask: &Ask) -> Option<[String; 2]> {
        let Ask::Merge { from, into, .. } = ask else { return None };
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let all = history.and_then(|history| history.branches().ok()).unwrap_or_default();
        Some([into, from].map(|id| all.iter().find(|one| one.id == *id).map_or_else(|| "Main".into(), |one| one.name.clone())))
    }
    /// Puts what `ask` stopped at to the person in the panel. Gives `told` back
    /// where no picture would show any of it.
    pub(super) fn ask_in_panel(&mut self, ask: &Ask, asked: &Asked, told: Told, cx: &mut Context<Self>) -> Result<(), Told> {
        let Question::Conflicts(conflicts) = &asked.question else { return Err(told) };
        #[cfg(debug_assertions)]
        let made_up = super::fake_project::project().is_some();
        #[cfg(not(debug_assertions))]
        let made_up = false;
        if conflicts.project.is_empty() {
            return Err(told);
        }
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let whose = self.sharing_state(cx).map(|state| Whose::is(&state.behind)).unwrap_or_default();
        let branches = self.merges(ask);
        let known = Known {
            by: avatars::people(&whose.by),
            elsewhere: whose.elsewhere,
            me: avatars::me(cx),
            only_pull: told.agent(),
            merges: branches,
            two: Compared::new(self.frame_ratio()),
            ..Known::default()
        };
        let key = Key {
            way: if known.merges.is_some() { Way::Merge } else { Way::Both },
            first: false,
            newest: conflicts.sides.as_ref().map(|sides| sides.theirs),
            whose: whose.clone(),
            going: vec![],
            open: None,
            name: self.sharing_name().map(|name| name.to_string()),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let panel = |known, versions, told| Panel {
            key,
            known,
            open: true,
            versions,
            stopped: Some((ask.clone(), asked.clone(), told)),
            stop: stop.clone(),
        };
        if made_up {
            let (asks, asked) = clashes::made_up(conflicts, whose.by.first().map(|who| &who.name));
            self.sync.panel = Some(panel(known, None, told));
            self.changes_read(Ok(Read { asks, asked, ..Read::default() }), cx);
            return Ok(());
        }
        let (Some(versions), Some(history), Some(sides)) = (self.versions(), history, conflicts.sides.clone()) else { return Err(told) };
        self.sync.panel = Some(panel(known, Some(versions.clone()), told));
        self.hold_open(Place::Sync, Waits::Panel, cx);
        self.name_people(cx);
        let (conflicts, merge) = (conflicts.clone(), matches!(ask, Ask::Merge { .. }));
        let work = cx.background_spawn(async move {
            let of = |id: ObjectId| (State::Version(id), id);
            let two = Two { base: sides.base, ours: of(sides.ours), theirs: of(sides.theirs) };
            let mut read = both(&versions, &history, two, Some(conflicts), &whose)?;
            // What the other branch has besides is no news.
            read.items.retain(|item| !(merge && item.mine));
            Ok(read)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                if !stop.load(Ordering::Relaxed) {
                    v.changes_read(read, cx);
                    v.read_photos(cx);
                }
            });
        })
        .detach();
        Ok(())
    }
    /// Pulls, pushes or merges what the panel shows, with what was chosen.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let Some(mut panel) = self.sync.panel.take_if(|panel| panel.known.two.settled()) else { return };
        self.sync.next = None;
        self.host.borrow_mut().close_versions();
        let choices = panel.known.two.asks.as_ref().map(Asks::choices).unwrap_or_default();
        self.sync.then_push = panel.key.way == Way::Both && !panel.known.only_pull;
        match panel.stopped.take() {
            Some((ask, _, told)) => self.telling(told, cx, |v, cx| v.conflicts_settled(ask, Settled::Choices(choices), cx)),
            None => {
                asking::answer(&mut self.sync.answers, choices);
                self.sync_clicked(cx);
            }
        }
    }
    /// What was pressed in the panel.
    pub(crate) fn changes_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        match args.first().and_then(|action| action.as_str()) {
            Some("look") => self.look_in(Place::Sync, at, cx),
            Some("keep") => {
                let branch = self.sync.panel.as_ref().and_then(Panel::branch);
                self.keep_in(Place::Sync, at == 1, branch, cx);
            }
            Some("go") => self.go_on(cx),
            Some("undecided") => self.ask_undecided(Place::Sync, cx),
            Some("other") => {
                let Some(mut panel) = self.sync.panel.take() else { return };
                self.sync.next = None;
                self.host.borrow_mut().close_versions();
                match panel.stopped.take() {
                    Some((ask, ..)) => self.conflicts_settled(ask, Settled::AskTheAgent, cx),
                    None => self.ask_later(
                        "Pull this project. Somebody changed the same things as I did: keep whichever side fits the edit best, and ask me when it isn’t clear.",
                        cx,
                    ),
                }
            }
            Some("closed") => {
                self.sync.next = None;
                let Some(panel) = &mut self.sync.panel else { return };
                panel.open = false;
                self.sync.panel_closed = Some(std::time::Instant::now());
                if panel.stopped.is_some() {
                    // It waits, and is read again.
                    self.sync.panel = None;
                    self.sync.then_push = false;
                } else {
                    // It stays ready: closed isn't pulled.
                    self.warm_changes(cx);
                }
                self.show_sync(cx);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{*, super::compared::{Frame, Pair, tests::change}};
    use crate::versions::tests::{edited, opened, titles};
    use pm_shell::versions::Shown;

    fn item(name: &str, by: &str) -> Item {
        Item::new(change(name, &format!("{name} trimmed"), "video"), (!by.is_empty()).then(|| by.into()), by.is_empty())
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
        assert_eq!(both.note, "3 changes");
        // A press takes all of them, whichever is looked at.
        known.two = two(vec![item("Title", "ana"), item("Pier", "ana")]);
        let pull = said(Way::of(2, 0), &known);
        assert_eq!((pull.note.as_str(), pull.button.as_deref()), ("2 changes", Some("Pull All")));
        known.two = two(vec![item("Pier", ""), item("Cranes", "")]);
        let push = said(Way::of(0, 2), &known);
        // Who gets it, and how much.
        assert_eq!((push.title.as_str(), push.note.as_str(), push.button.as_deref()), ("Push to ana and kit", "2 changes", Some("Push All")));
        assert_eq!(push.people, people(&["ana", "kit"]));
        let alone = Known { others: Some(vec![]), two: two(vec![item("Pier", "")]), ..Known::default() };
        let push = said(Way::Push, &alone);
        assert_eq!((push.title.as_str(), push.note.as_str(), push.people.len()), ("1 change", "", 0));
        let branch = Known { others: known.others.clone(), branch: Some("Night Cut".into()), first: true, two: two(vec![]), ..Known::default() };
        let push = said(Way::Push, &branch);
        assert_eq!((push.title.as_str(), push.note.as_str(), push.sides.len()), ("Push Night Cut to ana and kit", "Only you have this branch", 1));
        assert_eq!(push.button.as_deref(), Some("Push"));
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
        assert_eq!((pull.title.as_str(), pull.note.as_str()), ("ana and sam", "4 changes"));
        let headings: Vec<_> = pull.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["ana · 26 min ago", "sam · just now", "You, on another Mac"]);
        known.by.clear();
        known.two = two(vec![]);
        assert_eq!(said(Way::Pull, &known).title, "You, on another Mac");
    }
    #[test]
    fn an_extension_that_goes_is_named_and_a_guest_hears_who_reviews_it() {
        let goes = |id: &str, lets_go| {
            let id = serde_json::from_value(serde_json::json!(id)).unwrap();
            Goes { cloud_id: pm_cloud_client::wire::ExtensionCloudId::new("ext_7a37bb09-0bbb-404a-ae16-8883a046ebb5").unwrap(), id, lets_go }
        };
        // A version that was saved said it too.
        let mut saved = item("Warm Haze", "");
        (saved.change.about, saved.change.id) = (About::Extensions, "ext_7a37bb09-0bbb-404a-ae16-8883a046ebb5".into());
        let rows = |lets_go| {
            let mut items = vec![saved.clone(), item("Pier", "")];
            take_along(&mut items, &[goes("warm-haze", lets_go)]);
            let push = said(Way::Push, &Known { others: Some(people(&["ana"])), waits: waits(&[goes("warm-haze", lets_go)], "Long Way"), two: two(items), ..Known::default() });
            (push.note, push.groups[0].rows.iter().map(|row| format!("{}: {}", row.name, row.detail)).collect::<Vec<_>>())
        };
        assert_eq!(rows(false), ("2 changes · Someone at Long Way reviews your change to Warm Haze".into(), vec!["Pier: Trimmed".into(), "Warm Haze: Updated".into()]));
        assert_eq!(rows(true), ("2 changes".into(), vec!["Pier: Trimmed".into(), "Warm Haze: Uses the newest version again".into()]));
        // What only says who merged what names nothing that changed.
        let none = said(Way::Push, &Known { others: Some(vec![]), two: two(vec![]), ..Known::default() });
        assert_eq!(none.title, "Nothing looks different");
    }
    #[test]
    fn many_changes_of_one_kind_are_one_row_that_steps_through_them() {
        let later = |n: usize| {
            let name = format!("Shot {n}.mov");
            Item::new(change(&name, &format!("{name} moved {n} s later"), "video"), Some("ana".into()), false)
        };
        let mut theirs: Vec<Item> = (1..=20).map(later).collect();
        theirs.push(Item::new(change("Title", "Title: new text", "text"), Some("ana".into()), false));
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
    fn a_branch_taken_away_comes_back_with_one_press() {
        let gone = Some(["Night Cut", "Removed by Ana · 2 hr ago"].map(String::from));
        let mut known = Known { gone, two: two(vec![]), ..Known::default() };
        let back = said(Way::Back, &known);
        assert_eq!((back.title.as_str(), back.note.as_str(), back.button.as_deref()), ("Night Cut", "Removed by Ana · 2 hr ago", Some("Bring Back")));
        assert_eq!((back.sides.len(), back.people.len()), (1, 0));
        known.offline = true;
        assert_eq!(said(Way::Back, &known).button, None);
    }
    #[test]
    fn a_pull_that_comes_again_doesnt_count_what_was_done_since_as_theirs() {
        use pm_project_history::{Author, undone::Brought};
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let history = versions.history();
        let from = history.head().unwrap().unwrap();
        let theirs = pm_model::shared_tree::split(&pm_model::json::parse(&titles("Theirs").to_string()).unwrap()).unwrap();
        let to = history.commit_merge(theirs.files, [from], None, Default::default(), &Author::person(None), "Edit").unwrap();
        history.note_pull(from, to, &Brought { changes: 1, ..Brought::default() }).unwrap();
        // It was undone, and a composition deleted since.
        let mut now = titles("Hello");
        now["comps"] = serde_json::json!({});
        edited(&actor, &versions, &now);
        let come = read(Way::Pull, &versions, history, Some(to), None, &Whose::default()).unwrap();
        assert_eq!(come.items.iter().map(|item| &*item.change.line).collect::<Vec<_>>(), ["Title: new text"]);
        actor.shutdown();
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
