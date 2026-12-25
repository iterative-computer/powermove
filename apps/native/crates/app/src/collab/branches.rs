//! The project's branches: which one is open stands beside its name in the
//! titlebar, and a press there shows them all, each with its picture, who
//! worked on it last and what of it isn't in Main. All of it is from this
//! Mac's own history.
use super::{
    ask_sheet::{self, Said, Words},
    avatars,
    changes_panel::{Whose, ago},
    clash_panel,
    compared::{Compared, Item, Place, Room, best_seen, small},
    conflict_sheet::counted,
    form::Form,
};
use crate::{
    dialogs::{DialogId, Field, NativePiece, Surface, WindowId},
    session::Controller,
    sharing::Ask,
    sheets::from_surface,
    versions::{State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::shared::{Answers, Removed, Sides};
use pm_design::Tokens;
use pm_kernel::{project_changes::Change, project_merge::{self, Choice}};
use pm_project_history::{Branch, BranchId, ObjectId, ProjectHistory};
use pm_shell::{
    MenuEntry,
    avatar::{Avatar, Person},
    versions::{Entry, Kind, Picture, Spec},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct One {
    branch: Branch,
    /// Main without and with it; Main itself, and one Main has all of, by what
    /// its last version changed.
    two: Compared,
    /// How much it has that Main doesn't.
    new: usize,
    /// What of that Main changed too.
    both: Vec<project_merge::Conflict>,
    /// Who made those, or its newest version, the last one first.
    by: Vec<String>,
    small: Option<Picture>,
}
impl One {
    /// As it is now: with what isn't saved yet where it is open.
    fn state(&self) -> State {
        if self.branch.current { State::Open } else { State::Version(self.branch.newest.id) }
    }
    /// Its own small picture: of what it has that Main doesn't.
    fn stands_for(&self, now: f64) -> Want {
        small(self.state(), best_seen(self.two.items()).filter(|_| self.new > 0), now)
    }
}
/// One that was removed and can be brought back.
struct Gone {
    branch: Removed,
    /// Its newest version alone, where this Mac has that.
    two: Compared,
    small: Option<Picture>,
}
impl Gone {
    fn new(branch: Removed, ratio: f64) -> Self {
        let mut two = Compared::new(ratio);
        two.read([None, branch.newest.map(State::Version)], vec![]);
        Self { branch, two, small: None }
    }
}
/// What the list shows, as far as it is known: the ones there are, then the
/// ones there were.
struct Listed {
    all: Vec<One>,
    gone: Vec<Gone>,
    at: usize,
}
/// The open list of them.
pub struct Branches {
    known: Listed,
    versions: Versions,
    /// Ends what is still drawn for it.
    stop: Arc<AtomicBool>,
}
impl Drop for Branches {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Branches {
    pub(super) fn compared(&mut self, n: usize) -> Option<(&mut Compared, Option<Versions>, bool)> {
        let picked = self.known.at == n;
        Some((self.known.two(n)?, Some(self.versions.clone()), picked))
    }
}

/// The name of the branch that is open, where there is more than one or
/// others could open them too.
fn standing(history: &ProjectHistory) -> Option<String> {
    let all = history.branches().ok()?;
    let shared = history.sidecar().is_ok_and(|kept| kept.cloud_project.is_some());
    let open = all.iter().find(|branch| branch.current).map(|branch| branch.name.clone());
    (shared || all.len() > 1).then(|| open.unwrap_or_else(|| "Main".into()))
}
/// What the list shows of a branch, to know whether it still does.
trait Stand {
    fn stand(&self) -> (BranchId, String, ObjectId, bool);
}
impl Stand for Branch {
    fn stand(&self) -> (BranchId, String, ObjectId, bool) {
        (self.id.clone(), self.name.clone(), self.newest.id, self.current)
    }
}
fn read(history: &ProjectHistory, all: Vec<Branch>, versions: &Versions, ratio: f64) -> Result<Vec<One>, String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let main = all.iter().find(|branch| branch.id.is_main()).cloned();
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item { change, by: None, mine: true }).collect::<Vec<_>>();
    let one = |branch: Branch| {
        let by = vec![pm_project_history::person(&branch.newest.author).to_owned()];
        let mut one = One { by, new: 0, both: vec![], small: None, two: Compared::new(ratio), branch };
        let (newest, is) = (one.branch.newest.id, one.state());
        if let Some(main) = main.as_ref().filter(|main| main.id != one.branch.id)
            && let Some(base) = history.merge_base(main.newest.id, newest).map_err(said)?
        {
            let items = mine(versions.changes(&State::Version(base), &is)?);
            one.new = items.len();
            for author in history.authors(Some(base), newest).map_err(said)?.into_values() {
                if !one.by.contains(&author) {
                    one.by.push(author);
                }
            }
            if one.new > 0 {
                let was = if main.current { State::Open } else { State::Version(main.newest.id) };
                let [from, ours, theirs] = [&State::Version(base), &was, &is].map(|state| versions.files(state));
                let (from, ours, theirs) = (from?, ours?, theirs?);
                let merge = |choices: &_| project_merge::merge(&from, &ours, &theirs, choices).map_err(|e| e.to_string());
                let mut merged = merge(&BTreeMap::new())?;
                // What Main changed too is asked; here it shows the branch's own.
                one.both = std::mem::take(&mut merged.conflicts);
                if !one.both.is_empty() {
                    merged = merge(&one.both.iter().map(|one| (one.id.clone(), Choice::Theirs)).collect())?;
                }
                one.two.read([Some(was), Some(State::Files(Arc::new(merged.files)))], items);
                return Ok(one);
            }
        }
        match one.branch.newest.parent.map(State::Version) {
            Some(was) => {
                let items = mine(versions.changes(&was, &is)?);
                one.two.read([Some(was), Some(is)], items);
            }
            None => one.two.read([None, Some(is)], vec![]),
        }
        Ok(one)
    };
    all.into_iter().map(one).collect()
}
impl Listed {
    /// Which one is picked, coming from what the list showed: the same one, or
    /// the branch that is open. The small pictures there were stay until there
    /// are others.
    fn go_on_from(&mut self, was: Option<Self>) -> usize {
        let open = self.all.iter().position(|one| one.branch.current).unwrap_or(0);
        let Some(was) = was else { return open };
        let picked = was.picked().map(|one| one.branch.id.clone());
        for old in was.all {
            if let Some(one) = self.all.iter_mut().find(|one| one.branch.id == old.branch.id && one.small.is_none()) {
                one.small = old.small;
            }
        }
        self.all.iter().position(|one| Some(&one.branch.id) == picked.as_ref()).unwrap_or(open)
    }
    fn picked(&self) -> Option<&One> {
        self.all.get(self.at)
    }
    fn picked_gone(&self) -> Option<&Gone> {
        self.gone.get(self.at.checked_sub(self.all.len())?)
    }
    fn len(&self) -> usize {
        self.all.len() + self.gone.len()
    }
    fn two(&mut self, n: usize) -> Option<&mut Compared> {
        match n.checked_sub(self.all.len()) {
            None => Some(&mut self.all.get_mut(n)?.two),
            Some(n) => Some(&mut self.gone.get_mut(n)?.two),
        }
    }
    fn small(&mut self, n: usize) -> Option<&mut Option<Picture>> {
        match n.checked_sub(self.all.len()) {
            None => Some(&mut self.all.get_mut(n)?.small),
            Some(n) => Some(&mut self.gone.get_mut(n)?.small),
        }
    }
}
fn spec(open: &Listed, people: &BTreeMap<String, Person>, t: &Tokens) -> Spec {
    let list = open.all.iter().map(|one| {
        let (branch, when) = (&one.branch, ago(one.branch.newest.time));
        // Two of one name are told apart by who made them.
        let twin = open.all.iter().any(|other| other.branch.id != branch.id && other.branch.name == branch.name);
        let who = match branch.made_by.as_ref().filter(|_| twin) {
            Some(by) => format!("Made by {}", pm_project_history::person(by)),
            None => pm_project_history::person(&branch.newest.author).to_owned(),
        };
        Entry {
            name: branch.name.clone(),
            about: format!("{who} · {when}"),
            aside: if one.new > 0 { counted(one.new, "change") } else { String::new() },
            current: branch.current,
            picture: one.small.clone(),
            ..Entry::default()
        }
    });
    let gone = open.gone.iter().enumerate().map(|(n, gone)| Entry {
        heading: (n == 0).then(|| "Removed".into()),
        name: gone.branch.name.clone(),
        about: gone.branch.by.as_ref().map_or_else(|| "Only on this Mac".into(), |(who, _)| format!("Removed by {who}")),
        picture: gone.small.clone(),
        ..Entry::default()
    });
    let base = Spec {
        kind: Kind::Branches,
        entries: list.chain(gone).collect(),
        at: open.at,
        more: Some("New Branch…".into()),
        ..Spec::default()
    };
    if let Some(Gone { branch, two, .. }) = open.picked_gone() {
        return Spec {
            title: branch.name.clone(),
            note: branch.by.as_ref().map(|(_, until)| format!("Can be brought back until {}", super::day(*until))).unwrap_or_default(),
            sides: if branch.newest.is_some() { two.one("As it was", t) } else { vec![] },
            ratio: two.ratio,
            button: Some("Bring Back".into()),
            ..base
        };
    }
    let Some(one) = open.picked() else { return base };
    let (main, new) = (one.branch.id.is_main(), one.new > 0);
    let person = |name: &String| {
        people.get(name).cloned().unwrap_or_else(|| Person { name: name.clone(), avatar: Avatar::Unknown })
    };
    let (groups, lit) = one.two.groups(|_| String::new());
    Spec {
        people: one.by.iter().map(person).collect(),
        title: one.branch.name.clone(),
        note: match (main, new) {
            (true, _) => ago(one.branch.newest.time),
            (false, true) if !one.both.is_empty() => format!("{} not in Main, {} changed there too", counted(one.new, "change"), one.both.len()),
            (false, true) => format!("{} not in Main", counted(one.new, "change")),
            (false, false) => "Main has all of it".into(),
        },
        sides: match (new, one.branch.newest.parent) {
            (true, _) => one.two.sides("Main", "After", t),
            (false, Some(_)) => one.two.sides("Before", "Now", t),
            (false, None) => one.two.one("Now", t),
        },
        ratio: one.two.ratio,
        groups,
        lit,
        button: match (one.branch.current, main, new) {
            (false, ..) => Some("Open".into()),
            (true, false, true) => Some("Merge into Main".into()),
            _ => None,
        },
        other: (!one.branch.current && !main && new).then(|| "Merge into Main".into()),
        ..base
    }
}

/// Draws what the list opens with, and what a merge into Main would ask:
/// `rooms` are those of a picture alone, of two in the list and of two in the
/// panel of a clash.
pub(super) fn draw_first(history: &ProjectHistory, versions: &Versions, ratio: f64, now: f64, rooms: [Room; 3], stop: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
    let all = history.branches().map_err(|e| e.to_string())?;
    if all.len() < 2 {
        return Ok(());
    }
    let main = all.iter().find(|branch| branch.id.is_main()).map(|branch| branch.newest.id);
    let mut all = read(history, all, versions, ratio)?;
    // The open one is what the list opens on.
    all.sort_by_key(|one| !one.branch.current);
    all.truncate(FEW);
    for one in &all {
        let _ = versions.frame(&one.stands_for(now), stop);
    }
    for one in &all {
        one.two.keep(versions, now, rooms[usize::from(one.new > 0 || one.branch.newest.parent.is_some())], stop);
        if stop() {
            return Ok(());
        }
    }
    for one in all.iter().filter(|one| !one.both.is_empty()) {
        let Some(ours) = main else { break };
        let theirs = one.branch.newest.id;
        let base = history.merge_base(ours, theirs).map_err(|e| e.to_string())?;
        clash_panel::draw_first(versions, &versions.three(&Sides { base, ours, theirs })?, one.both.clone(), ratio, rooms[2], stop)?;
    }
    Ok(())
}
/// How many branches are drawn before anybody asks.
const FEW: usize = 4;

impl Controller {
    /// Has the titlebar say which branch is open.
    pub(super) fn show_branch(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if super::fake_project::project().is_some() {
            let shared = self.sharing_status(cx).is_some_and(|status| status.state.is_some());
            return self.host.borrow().set_branch(shared.then(|| "Main".into()));
        }
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (Some(history), Some(name)) = (history, self.sharing_name()) else {
            return self.host.borrow().set_branch(None);
        };
        let work = cx.background_spawn(async move { standing(&history) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let branch = work.await;
            let _ = this.update(cx, |v, cx| {
                if v.sharing_name().as_deref() == Some(&*name) {
                    v.host.borrow().set_branch(branch);
                    v.draw_ahead(cx);
                }
            });
        })
        .detach();
    }
    /// What the branch's name was pressed for, or something in the list.
    pub(crate) fn branches_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        let Some(action) = args.first().and_then(|action| action.as_str()) else {
            return self.open_branches(cx);
        };
        let known = self.sync.branches.as_ref().map(|open| &open.known);
        let picked = known.and_then(Listed::picked).map(|one| (one.branch.clone(), one.new > 0));
        let gone = known.and_then(Listed::picked_gone).map(|gone| gone.branch.clone());
        match (action, picked) {
            ("more", _) => {
                self.host.borrow_mut().close_versions();
                self.new_branch(cx);
            }
            ("go", None) => {
                if let Some(branch) = gone {
                    self.do_with_branch(Ask::RestoreBranch(branch), cx);
                }
            }
            ("pick" | "menu", _) => {
                let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known).filter(|open| at < open.len()) else { return };
                if open.at != at {
                    open.at = at;
                    self.show_branches();
                    self.draw_compared(Place::Branch(at), cx);
                }
                if action == "menu" {
                    self.branch_menu();
                }
            }
            ("look", Some(_)) => {
                let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known) else { return };
                let picked = open.at;
                if open.all[picked].two.pick(at) {
                    self.show_branches();
                    self.draw_compared(Place::Branch(picked), cx);
                }
            }
            ("go", Some((branch, _))) if !branch.current => self.do_with_branch(Ask::Switch(branch.id), cx),
            ("go" | "other", Some((branch, true))) => {
                let me = avatars::me(cx).map(|me| me.name);
                let by = self.sync.branches.as_ref().and_then(|open| Some(open.known.picked()?.by.clone())).unwrap_or_default();
                self.sync.pulling = Some(Whose::named(&by, me.as_deref()));
                let ask = Ask::Merge { from: branch.id, into: BranchId::default(), answers: Answers::default() };
                self.do_with_branch(ask, cx);
            }
            ("rename", Some((branch, _))) => {
                self.host.borrow_mut().close_versions();
                self.name_branch("Rename Branch", "Rename", &branch.name.clone(), cx, move |name| Ask::RenameBranch(branch.id.clone(), name));
            }
            ("remove", Some((branch, new))) => {
                self.host.borrow_mut().close_versions();
                self.remove_branch(branch, new, cx);
            }
            ("closed", _) => self.sync.branches = None,
            _ => {}
        }
    }
    fn do_with_branch(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.sync.branches = None;
        self.host.borrow_mut().close_versions();
        self.share_or_say(ask, cx);
    }
    pub(super) fn share_or_say(&mut self, ask: Ask, cx: &mut Context<Self>) {
        if !self.share(ask, cx) {
            self.say("Something else is going on in this project. Try again in a moment.".into(), cx);
        }
    }
    pub(super) fn open_branches(&mut self, cx: &mut Context<Self>) {
        let open = self.sync.branches.is_some();
        self.host.borrow_mut().close_versions();
        if !open {
            self.sync.ahead = None;
            self.read_branches(cx);
            // Others may have pushed since.
            self.look_at_sharing(cx);
        }
    }
    /// Reads them for the list, or again for the one that is open if they
    /// aren't what it shows any more.
    pub(super) fn read_branches(&mut self, cx: &mut Context<Self>) {
        let seen: Option<Vec<_>> = self.sync.branches.as_ref().map(|open| open.known.all.iter().map(|one| one.branch.stand()).collect());
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (Some(history), Some(versions)) = (history, self.versions()) else { return };
        let work = {
            let versions = versions.clone();
            let (ratio, now) = (self.frame_ratio(), self.time());
            let seen = seen.clone();
            cx.background_spawn(async move {
                let all = history.branches().map_err(|e| e.to_string())?;
                if seen.is_some_and(|seen| all.iter().map(Stand::stand).eq(seen)) {
                    return Ok(vec![]);
                }
                let mut all = read(&history, all, &versions, ratio)?;
                for one in &mut all {
                    one.small = versions.kept_frame(&one.stands_for(now)).map(|frame| Picture(frame.png));
                }
                Ok(all)
            })
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| match read {
                // Closed meanwhile.
                _ if seen.is_some() && v.sync.branches.is_none() => {}
                Ok(all) if !all.is_empty() => {
                    let mut known = Listed { all, gone: vec![], at: 0 };
                    let was = v.sync.branches.take().map(|mut open| std::mem::replace(&mut open.known, Listed { all: vec![], gone: vec![], at: 0 }));
                    let again = was.is_some();
                    known.at = known.go_on_from(was);
                    let at = known.at;
                    v.sync.branches = Some(Branches { known, versions, stop: Arc::default() });
                    if !again {
                        v.open_with_pictures(Place::Branch(at), cx);
                    }
                    v.show_branches();
                    v.draw_compared(Place::Branch(at), cx);
                    v.draw_small(0, cx);
                    v.name_people(cx);
                    v.list_removed(cx);
                }
                Ok(_) => {}
                Err(why) => v.say(why, cx),
            });
        })
        .detach();
    }
    pub(super) fn show_branches(&mut self) {
        let Some(at) = self.sync.branches.as_ref().map(|open| open.known.at) else { return };
        if self.held(Place::Branch(at)) {
            return;
        }
        let Some(open) = &mut self.sync.branches else { return };
        if let Some(two) = open.known.two(at) {
            two.follow();
        }
        let spec = spec(&open.known, &self.sync.people, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    /// The ones that can be brought back come in under the others.
    fn list_removed(&mut self, cx: &mut Context<Self>) {
        let (Some(here), Some(open)) = (self.sharing(cx), &self.sync.branches) else { return };
        let (stop, ratio) = (open.stop.clone(), self.frame_ratio());
        let work = cx.background_spawn(async move { here.shared(pm_compat_runner::shared_mac::By::Person, |shared| shared.removed_branches()) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            // Without the cloud the others are all there is to show.
            let Ok(removed) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                let Some(open) = v.sync.branches.as_mut().filter(|_| !stop.load(Ordering::Relaxed) && !removed.is_empty()) else { return };
                open.known.gone = removed.into_iter().map(|branch| Gone::new(branch, ratio)).collect();
                let first = open.known.all.len();
                v.show_branches();
                v.draw_small(first, cx);
            });
        })
        .detach();
    }
    /// Every branch's own small picture from the `first` on, one after another,
    /// and then what each opens on.
    fn draw_small(&mut self, first: usize, cx: &mut Context<Self>) {
        let time = self.time();
        let Some(open) = &self.sync.branches else { return };
        let (versions, stop) = (open.versions.clone(), open.stop.clone());
        let there = open.known.all.iter().map(|one| Some(one.stands_for(time)));
        let gone = open.known.gone.iter().map(|gone| Some(small(State::Version(gone.branch.newest?), None, time)));
        let wants: Vec<Option<Want>> = there.chain(gone).collect();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            for (n, want) in wants.into_iter().enumerate().skip(first) {
                let Some(want) = want else { continue };
                let (versions, ends) = (versions.clone(), stop.clone());
                let drawn = cx.background_spawn(async move { versions.frame(&want, &|| ends.load(Ordering::Relaxed)) }).await;
                let shown = this.update(cx, |v, _| {
                    let Some(open) = v.sync.branches.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return false };
                    if let (Ok(frame), Some(small)) = (drawn, open.known.small(n)) {
                        *small = Some(Picture(frame.png));
                        v.show_branches();
                    }
                    true
                });
                if !matches!(shown, Ok(true)) {
                    return;
                }
            }
            let _ = this.update(cx, |v, cx| {
                let all = v.sync.branches.as_ref().filter(|_| !stop.load(Ordering::Relaxed)).map_or(0, |open| open.known.len());
                (first..all).for_each(|n| v.draw_compared(Place::Branch(n), cx));
            });
        })
        .detach();
    }
    /// Has everybody's picture beside what they made: who the project is known
    /// to have at once, and the others once the cloud says.
    pub(super) fn name_people(&mut self, cx: &mut Context<Self>) {
        let by = self.sharing_state(cx).map(|state| state.behind.by).unwrap_or_default();
        let known: Vec<Person> = avatars::people(&by).into_iter().chain(avatars::me(cx)).collect();
        self.know(known, cx);
        let Some(here) = self.sharing(cx) else { return };
        let work = cx.background_spawn(async move {
            here.shared(pm_compat_runner::shared_mac::By::Person, |shared| {
                let Some(link) = shared.link()? else { return Ok(vec![]) };
                Ok(shared.cloud.who_has(&link.project)?.into_iter().map(|one| avatars::person(&one.user)).collect())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(people) = work.await else { return };
            let _ = this.update(cx, |v, cx| v.know(people, cx));
        })
        .detach();
    }
    fn know(&mut self, people: Vec<Person>, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        avatars::photos(&people, cx, move |cx| {
            let _ = this.update(cx, |v, _| v.host.borrow().draw_versions_again());
        });
        self.sync.people.extend(people.into_iter().map(|one| (one.name.clone(), one)));
        self.show_branches();
        self.show_history();
    }
    fn branch_menu(&self) {
        let Some(one) = self.sync.branches.as_ref().and_then(|open| open.known.picked()) else { return };
        if one.branch.id.is_main() {
            return;
        }
        let mut rows = vec![MenuEntry::item("Rename…", "branch.rename")];
        if !one.branch.current {
            rows.push(MenuEntry::item("Remove…", "branch.remove"));
        }
        let host = self.host.borrow();
        let (x, y) = host.pointer();
        host.context_menu(&rows, x, y);
    }
    /// File ▸ New Branch…: a name, and what is open goes on there.
    pub(crate) fn new_branch(&mut self, cx: &mut Context<Self>) {
        self.branch_from(None, cx);
    }
    /// A branch from an older version, or from what is open.
    pub(super) fn branch_from(&mut self, version: Option<ObjectId>, cx: &mut Context<Self>) {
        self.name_branch("New Branch", "Create", "", cx, move |name| Ask::NewBranch(name, version));
    }
    fn name_branch(&mut self, title: &str, yes: &'static str, called: &str, cx: &mut Context<Self>, ask: impl Fn(String) -> Ask + 'static) {
        let mut name = Field::new("name", "Name", NativePiece::TextField, vec![called.to_owned()]);
        name.placeholder = Some("Red Titles");
        let line = called.is_empty().then_some("Work on something without changing Main. Merge it into Main when it’s ready.");
        self.ask_for_name(title, yes, line, name, cx, ask);
    }
    /// A sheet with one name in it, for `ask`.
    pub(super) fn ask_for_name(
        &mut self,
        title: &str,
        yes: &'static str,
        line: Option<&str>,
        name: Field,
        cx: &mut Context<Self>,
        ask: impl Fn(String) -> Ask + 'static,
    ) {
        let empty = name.values.iter().all(String::is_empty);
        let mut sheet = Surface::sheet(DialogId("name".into()), WindowId("editor".into()), title, vec![name], yes);
        sheet.line = line.map(Into::into);
        if let Some(button) = sheet.buttons.iter_mut().find(|button| button.id == "apply") {
            button.enabled = !empty;
        }
        let (at, this) = (self.at(), cx.entity().downgrade());
        cx.defer(move |cx| {
            Form::present(from_surface(&sheet, &at.tokens), &at.window, Some("name"), &at.tokens, cx, move |form, action, cx| {
                // As everybody will see it: one line, no longer than there is room for.
                let name = pm_project_history::label(&form.open.text("name"));
                match (action, name) {
                    ("changed:name", name) => form.open.enable("apply", name.is_some()),
                    ("apply", Some(name)) => {
                        form.close();
                        let _ = this.update(cx, |v, cx| v.do_with_branch(ask(name), cx));
                    }
                    _ => {}
                }
            });
        });
    }
    fn remove_branch(&mut self, branch: Branch, new: bool, cx: &mut Context<Self>) {
        let lost = if new { " It has changes that aren’t in Main." } else { "" };
        let mut words = Words::new(
            format!("Remove “{}”?", branch.name),
            format!("It goes for everyone in the project.{lost} It can be brought back from the list of branches."),
        );
        words.yes = Some(("Remove", Some(())));
        let (at, this) = (self.at(), cx.entity().downgrade());
        cx.defer(move |cx| {
            ask_sheet::open(words, &at, cx, move |said, cx| {
                if said == Said::Answer(()) {
                    let _ = this.update(cx, |v, cx| v.do_with_branch(Ask::RemoveBranch(branch.id), cx));
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::compared::tests::change;
    use pm_project_history::{ObjectId, Version};

    fn one(name: &str, by: &str, current: bool, changes: usize) -> One {
        let id = match name {
            "Main" => BranchId::default(),
            _ => BranchId::new("7a37bb09-0bbb-404a-ae16-8883a046ebb5").unwrap(),
        };
        let none = ObjectId::from_hex("a".repeat(40).as_bytes()).unwrap();
        let newest = Version { id: none, tree: none, parent: None, author: by.into(), local: true, agent: false, time: 0, message: String::new() };
        let change = |n: usize| change(&format!("Title {n}"), &format!("Title {n}: text changed"), "text");
        One {
            branch: Branch { id, name: name.into(), newest, made_by: Some(by.into()), cloud: None, current, was_here: true },
            two: {
                let mut two = Compared::default();
                two.read([None, None], (0..changes).map(|n| Item { change: change(n), by: None, mine: true }).collect());
                two
            },
            new: changes,
            both: vec![],
            by: vec![by.into()],
            small: None,
        }
    }
    fn listed(at: usize, all: Vec<One>) -> Listed {
        Listed { all, gone: vec![], at }
    }
    fn said(open: &Listed) -> Spec {
        spec(open, &BTreeMap::new(), &Tokens::new(pm_design::Scheme::Light, Default::default()))
    }
    #[test]
    fn a_branch_says_what_main_lacks_and_offers_what_can_be_done_with_it() {
        let all = || vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3)];
        let main = said(&listed(0, all()));
        assert_eq!((main.title.as_str(), &main.button, &main.other), ("Main", &None, &None), "it is open already");
        let red = said(&listed(1, all()));
        assert_eq!((red.title.as_str(), red.note.as_str()), ("Red Titles", "3 changes not in Main"));
        assert_eq!((red.button.as_deref(), red.other.as_deref()), (Some("Open"), Some("Merge into Main")));
        assert_eq!(red.entries[1].aside, "3 changes");
        assert!(red.entries[1].about.starts_with("Ana · "));
        assert_eq!(red.people[0].name, "Ana");
    }
    #[test]
    fn the_open_branch_only_merges_and_one_that_is_merged_only_opens() {
        let here = said(&listed(1, vec![one("Main", "Robin", false, 0), one("Red Titles", "Ana", true, 1)]));
        assert_eq!((here.button.as_deref(), here.other), (Some("Merge into Main"), None));
        let done = said(&listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 0)]));
        assert_eq!((done.button.as_deref(), done.other, done.note.as_str()), (Some("Open"), None, "Main has all of it"));
        assert!(done.groups.is_empty());
    }
    #[test]
    fn two_branches_of_one_name_say_who_made_them() {
        let mut twin = one("Red Titles", "Kit", false, 1);
        twin.branch.id = BranchId::new("0f7f4c6e-3b0e-4c56-a1f2-6d2f0f0a9b11").unwrap();
        twin.branch.made_by = Some("Sam".into());
        let both = said(&listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3), twin]));
        let about: Vec<_> = both.entries.iter().map(|entry| entry.about.split(" · ").next().unwrap()).collect();
        assert_eq!(about, ["Robin", "Made by Ana", "Made by Sam"]);
    }
    #[test]
    fn one_that_was_removed_stands_under_the_others_and_can_be_brought_back() {
        let gone = |name: &str, by: Option<&str>| {
            let by = by.map(|by| (by.to_owned(), pm_cloud_client::wire::Time(0)));
            Gone::new(Removed { id: BranchId::default(), name: name.into(), newest: None, by }, 1.)
        };
        let mut open = listed(2, vec![one("Main", "Robin", true, 0)]);
        open.gone = vec![gone("Red Titles", Some("Ana")), gone("Short", None)];
        let short = said(&open);
        assert_eq!((short.title.as_str(), short.button.as_deref(), short.other), ("Short", Some("Bring Back"), None));
        let rows: Vec<_> = short.entries.iter().map(|entry| (entry.heading.as_deref(), &*entry.about)).skip(1).collect();
        assert_eq!(rows, [(Some("Removed"), "Removed by Ana"), (None, "Only on this Mac")]);
        assert!(open.picked().is_none() && open.two(2).is_some() && open.two(3).is_none());
    }
}
