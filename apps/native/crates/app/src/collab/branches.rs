//! The project's branches: which one is open stands beside its name in the
//! titlebar, and a press there lists them all, each with its picture, who
//! worked on it last and how much of it isn't in Main. What that is stands
//! beside the list once another one is looked at, and merges from there. All
//! of it is from this Mac's own history.
use super::{
    asking, avatars,
    changes_panel::{Whose, ago},
    clashes::{self, Asks, Naming, Two},
    compared::{Compared, Item, Place, Room, best_seen, small, sorted},
    conflict_sheet::counted,
};
use crate::{
    alert::Button,
    session::Controller,
    sharing::Ask,
    versions::{State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::shared::{Answers, Presence, Removed};
use pm_design::Tokens;
use pm_kernel::project_changes::Change;
use pm_project_history::{Branch, BranchId, ObjectId, ProjectHistory};
use pm_shell::{
    MenuEntry,
    avatar::{Avatar, Person},
    versions::{Entry, Kind, Picture, Spec, Waits},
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
    /// What is open and it. The open one: Main without and with it, or what
    /// its last version changed; and so where Main has to choose first.
    two: Compared,
    /// The name of the branch that is open, where it is compared with that.
    against: Option<String>,
    /// Where what it has that Main doesn't is seen best, or its last change.
    seen: Option<(String, f64)>,
    /// How much it has that Main doesn't.
    new: usize,
    /// Who made those, or its newest version, the last one first.
    by: Vec<String>,
    small: Option<Picture>,
    /// Nobody else has it until it is pushed.
    only_here: bool,
    /// It was taken away for everyone, and this Mac has work on it: by whom.
    gone: Option<Removed>,
}
impl One {
    /// As it is now: with what isn't saved yet where it is open.
    fn state(&self) -> State {
        if self.branch.current { State::Open } else { State::Version(self.branch.newest.id) }
    }
    /// Its own small picture: of what it has that Main doesn't.
    fn stands_for(&self, stands: f64) -> Want {
        self.shows(self.state(), stands)
    }
    fn shows(&self, state: State, stands: f64) -> Want {
        small(state, self.seen.clone(), stands)
    }
    /// What there is of that already; its newest version until the open one is
    /// drawn as it is now.
    fn kept(&self, versions: &Versions, stands: f64) -> Option<Picture> {
        let wants = [self.stands_for(stands), self.shows(State::Version(self.branch.newest.id), stands)];
        wants.iter().find_map(|want| versions.kept_frame(want)).map(|frame| Picture(frame.png))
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
    fn stands_for(&self, stands: f64) -> Option<Want> {
        Some(small(State::Version(self.branch.newest?), None, stands))
    }
}
/// What the list shows, as far as it is known: the ones there are, then the
/// ones there were.
struct Listed {
    all: Vec<One>,
    gone: Vec<Gone>,
    at: usize,
    /// The picked one stands beside the list: another one than is open, or the
    /// open one once somebody went to it, for what it has that Main doesn't.
    beside: bool,
    naming: Option<Written>,
}
/// Whose name is being written, in the list.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Written {
    /// A new one's, from a version or from what is open.
    New(Option<ObjectId>),
    Of(BranchId),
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
    /// The page that is looked at.
    pub(super) fn place(&self) -> Place {
        Place::Branch(self.known.at)
    }
    pub(super) fn compared(&mut self, n: usize) -> Option<(&mut Compared, Option<Versions>, bool)> {
        let picked = self.known.beside && self.known.at == n;
        Some((self.known.two_mut(n)?, Some(self.versions.clone()), picked))
    }
    /// Puts names to what the merge of each asks.
    pub(super) fn name_asks(&mut self, me: Option<Person>) {
        for one in &mut self.known.all {
            let branches = Some(["Main".into(), one.branch.name.clone()]);
            if let Some(asks) = &mut one.two.asks {
                asks.name(&Naming { me: me.clone(), by: &[], branches });
            }
        }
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
    fn stand(&self) -> (BranchId, String, ObjectId, [bool; 2]);
}
impl Stand for Branch {
    fn stand(&self) -> (BranchId, String, ObjectId, [bool; 2]) {
        (self.id.clone(), self.name.clone(), self.newest.id, [self.current, self.cloud.is_some()])
    }
}
fn read(history: &ProjectHistory, all: Vec<Branch>, versions: &Versions, ratio: f64) -> Result<Vec<One>, String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let main = all.iter().find(|branch| branch.id.is_main()).cloned();
    let open = all.iter().find(|branch| branch.current).map(|branch| branch.name.clone());
    let shared = history.sidecar().is_ok_and(|kept| kept.cloud_project.is_some());
    // An undone merge isn't merged, saved or not.
    let now = versions.open().map_err(|e| e.to_string())?;
    let side = |branch: &Branch| match history.open_side(&now.snapshot).map_err(said)?.filter(|_| branch.current) {
        Some(open) => Ok(open),
        None => history.side(branch.newest.id).map_err(said),
    };
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item::new(change, vec![], true)).collect::<Vec<_>>();
    let one = |branch: Branch| -> Result<One, String> {
        let by = vec![pm_project_history::person(&branch.newest.author).to_owned()];
        let only_here = shared && branch.cloud.is_none() && !branch.id.is_main();
        let mut one = One { by, new: 0, small: None, two: Compared::new(ratio), against: None, seen: None, branch, only_here, gone: None };
        let (newest, is) = (one.branch.newest.id, one.state());
        if let Some(main) = main.as_ref().filter(|main| main.id != one.branch.id)
            && let Some(base) = history.parted(&side(main)?, &side(&one.branch)?).map_err(said)?
        {
            for author in history.everybody(Some(base), newest).map_err(said)? {
                if !one.by.contains(&author) {
                    one.by.push(author);
                }
            }
            let was = if main.current { State::Open } else { State::Version(main.newest.id) };
            let two = Two { base: Some(base), ours: (was, main.newest.id), theirs: (is.clone(), newest) };
            let come = clashes::together(versions, history, two, None)?;
            one.new = come.asked.len() + come.theirs.len();
            let (asks, theirs) = (come.asks.len() > 0, mine(come.theirs));
            one.seen = best_seen(&come.asked).or_else(|| best_seen(&sorted(theirs.clone())));
            if one.new > 0 && (one.branch.current || main.current && asks) {
                one.two.read_asked(come.states, come.asks, come.asked, theirs);
                return Ok(one);
            }
            // Beside Main, what is new in it.
            if one.new > 0 && main.current {
                one.against = Some(main.name.clone());
                one.two.read([Some(State::Open), Some(is)], theirs);
                return Ok(one);
            }
        }
        let last = match one.branch.newest.parent.map(State::Version) {
            Some(was) => versions.changes(&was, &is).map(|changes| Some((mine(changes), was))),
            None => Ok(None),
        };
        if let (None, Ok(Some((items, _)))) = (&one.seen, &last) {
            one.seen = best_seen(&sorted(items.clone()));
        }
        if let Some(open) = open.clone().filter(|_| !one.branch.current) {
            let items = mine(versions.changes(&State::Open, &is)?);
            let was = (!items.is_empty()).then_some(State::Open);
            one.against = was.is_some().then_some(open);
            one.two.read([was, Some(is)], items);
            return Ok(one);
        }
        let (items, was) = last?.map_or((vec![], None), |(items, was)| (items, Some(was)));
        one.two.read([was, Some(is)], items);
        Ok(one)
    };
    all.into_iter()
        .map(|branch| {
            let mut one: One = one(branch)?;
            one.two.open_whole();
            Ok(one)
        })
        .collect()
}
impl Listed {
    /// Which one is picked, coming from what the list showed: the same one, or
    /// the branch that is open. The small pictures there were stay until there
    /// are others.
    fn go_on_from(&mut self, was: Option<Self>) -> usize {
        let open = self.all.iter().position(|one| one.branch.current).unwrap_or(0);
        let Some(mut was) = was else { return open };
        (self.beside, self.naming) = (was.beside && was.at < was.all.len(), was.naming.take());
        let picked = was.picked().map(|one| one.branch.id.clone());
        for old in was.all {
            if let Some(one) = self.all.iter_mut().find(|one| one.branch.id == old.branch.id && one.small.is_none()) {
                one.small = old.small;
            }
        }
        self.all.iter().position(|one| Some(&one.branch.id) == picked.as_ref()).unwrap_or(open)
    }
    fn new(all: Vec<One>, gone: Vec<Gone>, naming: Option<Written>) -> Self {
        Self { all, gone, at: 0, beside: false, naming }
    }
    /// Whether this Mac has nothing of `gone` any more. One it still has work
    /// on stands where it stood.
    fn lacks(&self, gone: &Removed) -> bool {
        !self.all.iter().any(|one| one.branch.id == gone.id)
    }
    /// Has each that was taken away for everyone say so.
    fn say_gone(&mut self, taken: &[Removed]) {
        for one in &mut self.all {
            let taken = taken.iter().find(|gone| gone.id == one.branch.id && gone.by.is_some());
            one.gone = taken.filter(|_| one.only_here).cloned();
        }
    }
    /// Goes to the `at`th: what it has stands beside the list, but for the open
    /// one with nothing to do about it.
    fn pick(&mut self, at: usize) {
        (self.at, self.naming) = (at, None);
        self.beside = self.picked().is_none_or(|one| !one.branch.current || one.gone.is_some() || one.new > 0 && !one.branch.id.is_main());
    }
    /// Goes to the `at`th for its menu, which has nothing come up beside the
    /// list that doesn't stand there.
    fn point_at(&mut self, at: usize) {
        let beside = self.beside;
        self.pick(at);
        self.beside &= beside;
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
    fn two(&self, n: usize) -> Option<&Compared> {
        match n.checked_sub(self.all.len()) {
            None => Some(&self.all.get(n)?.two),
            Some(n) => Some(&self.gone.get(n)?.two),
        }
    }
    fn two_mut(&mut self, n: usize) -> Option<&mut Compared> {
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
/// Who took it away, and when; `Only on this Mac` where nobody else had it.
pub(super) fn gone(branch: &Removed) -> String {
    match &branch.by {
        Some((who, until)) => format!("Removed by {who} · {}", ago((until.0 - KEPT) / 1000)),
        None => ONLY_HERE.into(),
    }
}
const ONLY_HERE: &str = "Only on this Mac";
/// Who worked on it last, and when.
fn about(branch: &Branch) -> String {
    format!("{} · {}", pm_project_history::person(&branch.newest.author), ago(branch.newest.time))
}
fn spec(open: &Listed, people: &BTreeMap<String, Person>, t: &Tokens) -> Spec {
    let list = open.all.iter().map(|one| {
        let branch = &one.branch;
        // Two of one name are told apart by who made them.
        let twin = open.all.iter().any(|other| other.branch.id != branch.id && other.branch.name == branch.name);
        let made_by = branch.made_by.as_ref().filter(|_| twin);
        Entry {
            name: branch.name.clone(),
            about: match (&one.gone, made_by) {
                (Some(gone), _) => self::gone(gone),
                (None, _) if one.only_here => ONLY_HERE.into(),
                (None, Some(by)) => format!("Made by {} · {}", pm_project_history::person(by), ago(branch.newest.time)),
                (None, None) => about(branch),
            },
            aside: if one.new > 0 { counted(one.new, "change") } else { String::new() },
            current: branch.current,
            picture: one.small.clone(),
            ..Entry::default()
        }
    });
    let gone = open.gone.iter().enumerate().map(|(n, gone)| Entry {
        heading: (n == 0).then(|| "Removed".into()),
        name: gone.branch.name.clone(),
        about: self::gone(&gone.branch),
        picture: gone.small.clone(),
        ..Entry::default()
    });
    let from = open.all.iter().find(|one| one.branch.current).map_or("Main", |one| &one.branch.name);
    let base = Spec {
        kind: Kind::Branches,
        entries: list.chain(gone).collect(),
        at: open.at,
        more: Some(format!("New Branch from {from}…")),
        naming: open.naming.as_ref().map(|naming| match naming {
            Written::New(_) => open.len(),
            Written::Of(id) => open.all.iter().position(|one| one.branch.id == *id).unwrap_or(open.len()),
        }),
        ..Spec::default()
    };
    // It comes up beside the list with its pictures in it.
    if !open.beside || !open.two(open.at).is_some_and(Compared::shown) {
        return base;
    }
    if let Some(Gone { branch, two, .. }) = open.picked_gone() {
        return Spec {
            title: branch.name.clone(),
            note: branch.by.as_ref().map(|(_, until)| format!("Can be brought back until {}", super::day(*until))).unwrap_or_default(),
            sides: if branch.newest.is_some() { two.one("As it was", t) } else { vec![] },
            ratio: two.ratio,
            film: two.film(),
            button: Some("Bring Back".into()),
            ..base
        };
    }
    let Some(one) = open.picked() else { return base };
    let (main, new) = (one.branch.id.is_main(), one.new > 0);
    // From another branch than Main it only opens: what it would do to Main
    // isn't what stands there.
    let on_main = !one.branch.current && open.all.iter().any(|one| one.branch.current && one.branch.id.is_main());
    let person = |name: &String| {
        people.get(name).cloned().unwrap_or_else(|| Person { name: name.clone(), avatar: Avatar::Unknown })
    };
    let (groups, lit) = one.two.groups(|_| pm_shell::versions::Group { heading: Some(one.branch.name.clone()), ..Default::default() });
    let (asks, settled) = (one.two.asks.is_some(), one.two.settled());
    // The open one, taken away for everyone, comes back first of all.
    let back = one.branch.current && one.gone.is_some();
    // What merges it: the button of the branch that is open, or the other one.
    let merges = if one.branch.current && !back { Waits::Button } else { Waits::Other };
    Spec {
        people: one.by.iter().map(person).collect(),
        title: one.branch.name.clone(),
        note: match one.two.about() {
            Some(gap) => gap,
            None if back => one.gone.as_ref().map(self::gone).unwrap_or_default(),
            None if main || new => about(&one.branch),
            None => "Main has all of it".into(),
        },
        sides: match &one.against {
            Some(open) => one.two.sides(open, &one.branch.name, t),
            None if new && (one.branch.current || asks) => one.two.sides("Main", "After", t),
            None if !one.two.has_two() => one.two.one(if one.branch.current { "Now" } else { &one.branch.name }, t),
            None => one.two.sides("Before", "Now", t),
        },
        ratio: one.two.ratio,
        film: one.two.film(),
        groups,
        lit,
        button: match (one.branch.current, main, new) {
            (false, ..) => Some("Open".into()),
            _ if back => Some("Bring Back".into()),
            (true, false, true) => Some("Merge into Main".into()),
            _ => None,
        },
        other: ((on_main || back) && !main && new).then(|| "Merge into Main".into()),
        choices: asks,
        waits: if settled { Waits::No } else { merges },
        menu: !main,
        ..base
    }
}

/// Draws the list, and what each of it opens on in `room`.
pub(super) fn draw_first(history: &ProjectHistory, versions: &Versions, ratio: f64, [now, stands]: [f64; 2], room: Room, stop: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
    let all = history.branches().map_err(|e| e.to_string())?;
    if all.len() < 2 {
        return Ok(());
    }
    let mut all = read(history, all, versions, ratio)?;
    all.truncate(FEW);
    for one in &all {
        let _ = versions.frame(&one.stands_for(stands), stop);
        one.two.draw_small(versions, stop);
    }
    for one in &all {
        one.two.keep(versions, now, room, stop);
        if stop() {
            return Ok(());
        }
    }
    Ok(())
}
/// How many branches are drawn before anybody asks.
const FEW: usize = 4;

impl Controller {
    /// The branch that is open, where it was taken away for everyone.
    pub(super) fn gone(&self, cx: &gpui::App) -> Option<Removed> {
        match self.sharing_state(cx)?.presence {
            Presence::Removed(branch) => Some(branch),
            _ => None,
        }
    }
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
        if self.sharing_status(cx).is_none_or(|status| status.running.is_none()) {
            self.sync.goes = None;
        }
        let work = cx.background_spawn(async move { standing(&history) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let branch = work.await;
            let _ = this.update(cx, |v, cx| {
                // The one that opens is named already.
                if v.sharing_name().as_deref() == Some(&*name) && !matches!(v.sync.goes, Some((_, true))) {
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
            return self.open_branches(None, cx);
        };
        let known = self.sync.branches.as_ref().map(|open| &open.known);
        let picked = known.and_then(Listed::picked).map(|one| (one.branch.clone(), one.new > 0));
        let gone = known.and_then(Listed::picked_gone).map(|gone| gone.branch.clone());
        let taken = known.and_then(Listed::picked).and_then(|one| one.gone.clone());
        let elsewhere = known.is_some_and(|known| known.at != at);
        match (action, picked) {
            // One is shown and another was picked since: it isn't meant for that.
            ("go" | "other" | "undecided", _) if elsewhere && args.len() > 1 => {}
            ("undecided", Some(_)) => self.ask_undecided(Place::Branch(at), cx),
            ("more", _) => self.name_in_list(Some(Written::New(None))),
            ("unnamed", _) => self.name_in_list(None),
            ("named", _) => {
                let name = args.get(1).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
                self.branch_named(&name, cx);
            }
            ("go" | "back", None) => {
                if let Some(branch) = gone {
                    self.do_with_branch(Ask::RestoreBranch(branch), cx);
                }
            }
            ("back", Some(_)) => {
                if let Some(branch) = taken {
                    self.do_with_branch(Ask::RestoreBranch(branch), cx);
                }
            }
            ("go", Some((Branch { current: true, .. }, _))) if taken.is_some() => {
                self.do_with_branch(Ask::RestoreBranch(taken.unwrap()), cx);
            }
            ("pick" | "menu", _) => {
                let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known).filter(|open| at < open.len()) else { return };
                if action == "menu" { open.point_at(at) } else { open.pick(at) }
                let beside = open.beside;
                if let Some(two) = open.two_mut(at).filter(|_| beside && action == "pick") {
                    two.afresh();
                    two.at_once();
                }
                self.sync.next = None;
                if action == "menu" {
                    self.show_branches();
                    self.branch_menu();
                } else if beside {
                    self.show_branches();
                    self.draw_compared(Place::Branch(at), cx);
                } else {
                    // It is open already.
                    self.host.borrow_mut().close_versions();
                }
            }
            ("list", _) => {
                if let Some(open) = &mut self.sync.branches {
                    (open.known.beside, open.known.naming) = (false, None);
                    self.sync.next = None;
                    self.show_branches();
                }
            }
            ("away", Some(_)) => {
                let place = Place::Branch(known.map_or(0, |known| known.at));
                self.look_away(place, cx);
            }
            ("look", Some(_)) => {
                let place = Place::Branch(known.map_or(0, |known| known.at));
                self.look_in(place, at, cx);
            }
            ("keep", Some((branch, _))) => {
                let place = Place::Branch(known.map_or(0, |known| known.at));
                self.keep_in(place, at == 1, Some(branch.id), cx);
            }
            ("go" | "open", Some((branch, _))) if !branch.current => self.do_with_branch(Ask::Switch(branch.id), cx),
            ("go" | "other" | "merge", Some((branch, true))) => {
                let asks = known.and_then(Listed::picked).and_then(|one| one.two.asks.as_ref());
                if asks.is_some_and(|asks| !asks.all_chosen()) {
                    return;
                }
                let mut answers = Answers::default();
                asking::answer(&mut answers, asks.map(Asks::choices).unwrap_or_default());
                // Said again to whatever else it stops at.
                self.sync.answers = answers.clone();
                let me = avatars::me(cx).map(|me| me.name);
                let by = self.sync.branches.as_ref().and_then(|open| Some(open.known.picked()?.by.clone())).unwrap_or_default();
                self.sync.pulling = Some(Whose::named(&by, me.as_deref()));
                self.do_with_branch(Ask::Merge { from: branch.id, into: BranchId::default(), answers }, cx);
            }
            ("ask", Some((branch, _))) => {
                self.host.borrow_mut().close_versions();
                let what = format!(
                    "Merge the branch “{}” into Main. Both changed the same things: keep whichever side fits the edit best, and ask me when it isn’t clear.",
                    branch.name
                );
                self.ask_later(&what, cx);
            }
            ("rename", Some((branch, _))) => self.name_in_list(Some(Written::Of(branch.id))),
            ("remove", Some((branch, new))) => {
                self.host.borrow_mut().close_versions();
                self.remove_branch(branch, new, cx);
            }
            ("closed", _) => (self.sync.branches, self.sync.next, self.sync.held) = (None, None, None),
            _ => {}
        }
    }
    /// Has a name written in the open list, or no longer.
    fn name_in_list(&mut self, naming: Option<Written>) {
        if let Some(open) = &mut self.sync.branches {
            open.known.naming = naming;
            self.show_branches();
        }
    }
    /// What was written there.
    fn branch_named(&mut self, name: &str, cx: &mut Context<Self>) {
        // As everybody will see it: one line, no longer than there is room for.
        let Some(name) = pm_project_history::label(name) else { return self.name_in_list(None) };
        let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known) else { return };
        match open.naming.take() {
            Some(Written::New(version)) => self.do_with_branch(Ask::NewBranch(name, version), cx),
            Some(Written::Of(id)) => {
                let one = open.all.iter_mut().find(|one| one.branch.id == id);
                let other = one.map(|one| std::mem::replace(&mut one.branch.name, name.clone())).is_some_and(|was| was != name);
                self.show_branches();
                if other {
                    self.share_or_say(Ask::RenameBranch(id, name), cx);
                }
            }
            None => {}
        }
    }
    fn do_with_branch(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let to = match &ask {
            Ask::Switch(to) | Ask::Merge { into: to, .. } => Some(to),
            _ => None,
        };
        let open = self.sync.branches.take();
        let to = open.as_ref().and_then(|open| open.known.all.iter().find(|one| Some(&one.branch.id) == to));
        let name = to.filter(|to| !to.branch.current).map(|to| (to.branch.name.clone(), false));
        self.host.borrow_mut().close_versions();
        self.share_or_say(ask, cx);
        self.sync.goes = name;
    }
    pub(super) fn share_or_say(&mut self, ask: Ask, cx: &mut Context<Self>) {
        if !self.share(ask, cx) {
            self.sync.answers = Answers::default();
            self.say("Something else is going on in this project. Try again in a moment.".into(), cx);
        }
    }
    /// Shows them, or no longer; `naming` writes a name at once.
    pub(super) fn open_branches(&mut self, naming: Option<Written>, cx: &mut Context<Self>) {
        let open = self.sync.branches.is_some();
        if open && naming.is_some() {
            return self.name_in_list(naming);
        }
        self.host.borrow_mut().close_versions();
        if !open {
            self.sync.ahead = None;
            self.list_branches(naming, cx);
            // Others may have pushed since.
            self.look_at_sharing(cx);
        }
    }
    /// Reads them for the list, or again for the one that is open if they
    /// aren't what it shows any more.
    pub(super) fn read_branches(&mut self, cx: &mut Context<Self>) {
        self.list_branches(None, cx);
    }
    fn list_branches(&mut self, naming: Option<Written>, cx: &mut Context<Self>) {
        let seen: Option<Vec<_>> = self.sync.branches.as_ref().map(|open| open.known.all.iter().map(|one| one.branch.stand()).collect());
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (Some(history), Some(versions)) = (history, self.versions()) else {
            return if naming.is_some() { self.say(super::history::NO_HISTORY.into(), cx) } else {};
        };
        let work = {
            let versions = versions.clone();
            let (ratio, stands) = (self.frame_ratio(), self.stands());
            let (seen, removed) = (seen.clone(), self.sync.removed.clone());
            cx.background_spawn(async move {
                let all = history.branches().map_err(|e| e.to_string())?;
                if seen.is_some_and(|seen| all.iter().map(Stand::stand).eq(seen)) {
                    return Ok(Default::default());
                }
                let mut all = read(&history, all, &versions, ratio)?;
                for one in &mut all {
                    one.small = one.kept(&versions, stands);
                    one.two.stand_in(&versions);
                }
                let here = |gone: &Removed| all.iter().any(|one| one.branch.id == gone.id);
                let mut gone: Vec<Gone> = removed.into_iter().filter(|gone| !here(gone)).map(|branch| Gone::new(branch, ratio)).collect();
                for gone in &mut gone {
                    let kept = gone.stands_for(stands).and_then(|want| versions.kept_frame(&want));
                    gone.small = kept.map(|frame| Picture(frame.png));
                }
                Ok((all, gone))
            })
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| match read {
                // Closed meanwhile.
                _ if seen.is_some() && v.sync.branches.is_none() => {}
                Ok((all, gone)) if !all.is_empty() => {
                    let mut known = Listed::new(all, gone, naming);
                    let was = v.sync.branches.take().map(|mut open| std::mem::replace(&mut open.known, Listed::new(vec![], vec![], None)));
                    known.at = known.go_on_from(was);
                    let taken: Vec<Removed> = v.sync.removed.iter().cloned().chain(v.gone(cx)).collect();
                    known.say_gone(&taken);
                    for one in &mut known.all {
                        if let Some(asks) = &mut one.two.asks {
                            v.sync.chosen.restore(Some(&one.branch.id), asks);
                            one.two.afresh();
                        }
                    }
                    let (at, beside) = (known.at, known.beside);
                    v.sync.branches = Some(Branches { known, versions, stop: Arc::default() });
                    v.name_asks(cx);
                    v.show_branches();
                    if beside {
                        v.draw_compared(Place::Branch(at), cx);
                    }
                    v.draw_small(0, cx);
                    v.name_people(cx);
                    v.read_removed(cx);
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
        self.follow_compared(Place::Branch(at));
        let Some(open) = &self.sync.branches else { return };
        let spec = spec(&open.known, &self.sync.people, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    /// Asks the cloud which can be brought back. They are known before the list
    /// opens, so nothing moves in it; what is new comes in with its picture.
    pub(super) fn read_removed(&mut self, cx: &mut Context<Self>) {
        let (Some(here), Some(versions)) = (self.sharing(cx), self.versions()) else { return };
        let stop = self.sync.branches.as_ref().map(|open| open.stop.clone()).unwrap_or_default();
        let (ratio, stands, ends) = (self.frame_ratio(), self.stands(), stop.clone());
        let name = self.sharing_name();
        let work = cx.background_spawn(async move {
            let Ok(removed) = here.shared(pm_compat_runner::shared_mac::By::Person, |shared| shared.removed_branches()) else { return None };
            let mut gone: Vec<Gone> = removed.iter().cloned().map(|branch| Gone::new(branch, ratio)).collect();
            for gone in gone.iter_mut().take(FEW) {
                let frame = gone.stands_for(stands).and_then(|want| versions.frame(&want, &|| ends.load(Ordering::Relaxed)).ok());
                gone.small = frame.map(|frame| Picture(frame.png));
            }
            Some((removed, gone))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            // Without the cloud the others are all there is to show.
            let Some((removed, gone)) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                if v.sharing_name() != name {
                    return;
                }
                v.sync.removed = removed;
                let Some(open) = v.sync.branches.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                let mut gone = gone;
                gone.retain(|gone| open.known.lacks(&gone.branch));
                open.known.say_gone(&v.sync.removed);
                let ids = |gone: &[Gone]| gone.iter().map(|gone| gone.branch.id.clone()).collect::<Vec<_>>();
                if ids(&open.known.gone) == ids(&gone) {
                    return v.show_branches();
                }
                let known = &mut open.known;
                let picked = known.picked_gone().map(|gone| gone.branch.id.clone());
                known.gone = gone;
                if picked.is_some() {
                    match known.gone.iter().position(|gone| Some(&gone.branch.id) == picked.as_ref()) {
                        Some(n) => known.at = known.all.len() + n,
                        None => known.pick(known.all.iter().position(|one| one.branch.current).unwrap_or(0)),
                    }
                }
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
        let stands = self.stands();
        let Some(open) = &self.sync.branches else { return };
        let (versions, stop) = (open.versions.clone(), open.stop.clone());
        let there = open.known.all.iter().map(|one| Some(one.stands_for(stands)));
        let gone = open.known.gone.iter().map(|gone| gone.stands_for(stands));
        let wants: Vec<Option<Want>> = there.chain(gone).collect();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut wants: Vec<_> = wants.into_iter().enumerate().skip(first).filter_map(|(n, want)| Some((n, want?))).collect();
            while !wants.is_empty() {
                // What is looked at comes before the others.
                let Ok(at) = this.update(cx, |v, _| v.sync.branches.as_ref().map(|open| open.known.at)) else { return };
                let next = wants.iter().position(|(n, _)| Some(*n) == at).unwrap_or(0);
                let (n, want) = wants.remove(next);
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
        self.name_asks(cx);
        self.show_changes();
        self.show_branches();
        self.show_history();
    }
    fn branch_menu(&self) {
        let Some(open) = self.sync.branches.as_ref().map(|open| &open.known) else { return };
        let Some(one) = open.picked() else {
            if open.picked_gone().is_some() {
                self.menu_here(&[MenuEntry::item("Bring Back", "branch.back")]);
            }
            return;
        };
        let (main, current) = (one.branch.id.is_main(), one.branch.current);
        let mut rows = vec![];
        if !current {
            rows.push(MenuEntry::item("Open", "branch.open"));
        }
        if one.gone.is_some() {
            rows.push(MenuEntry::item("Bring Back", "branch.back"));
        }
        if !main && one.new > 0 && one.two.settled() {
            rows.push(MenuEntry::item("Merge into Main", "branch.merge"));
        }
        if one.two.asks.is_some() {
            rows.push(MenuEntry::item("Ask the Agent to Merge", "branch.ask"));
        }
        if !main {
            rows.push(MenuEntry::item("Rename…", "branch.rename"));
        }
        if !main && !current {
            rows.push(MenuEntry::item("Remove…", "branch.remove"));
        }
        if !rows.is_empty() {
            self.menu_here(&rows);
        }
    }
    fn menu_here(&self, rows: &[MenuEntry]) {
        let host = self.host.borrow();
        let (x, y) = host.pointer();
        host.context_menu(rows, x, y);
    }
    /// File ▸ New Branch…: a name, and what is open goes on there.
    pub(crate) fn new_branch(&mut self, cx: &mut Context<Self>) {
        self.branch_from(None, cx);
    }
    /// A branch from an older version, or from what is open.
    pub(super) fn branch_from(&mut self, version: Option<ObjectId>, cx: &mut Context<Self>) {
        self.open_branches(Some(Written::New(version)), cx);
    }
    fn remove_branch(&mut self, branch: Branch, new: bool, cx: &mut Context<Self>) {
        let shared = branch.cloud.is_some();
        let until = pm_cloud_client::wire::Time(pm_kernel::locks::now_ms() as i64 + KEPT);
        let (window, this) = (self.at().window, cx.entity().downgrade());
        cx.defer(move |cx| {
            let sure = Button::new("Remove", true).destructive();
            super::settings::sure(&window, format!("Remove “{}”?", branch.name), &removing(&branch.name, shared, new, &super::full_day(until)), sure, cx, move |cx| {
                let _ = this.update(cx, |v, cx| v.do_with_branch(Ask::RemoveBranch(branch.id), cx));
            });
        });
    }
}

/// How long the cloud keeps one that was removed, in ms (`HOLD_DAYS`).
const KEPT: i64 = 30 * 86_400_000;
/// What removing it does. `shared`: others have it; `new`: Main lacks some of it.
fn removing(name: &str, shared: bool, new: bool, until: &str) -> String {
    let lost = if new { " It has changes that aren’t in Main." } else { "" };
    match shared {
        true => format!("This removes {name} for everyone.{lost} You can bring it back until {until}."),
        false => format!("Only you have {name}.{lost} You can bring it back from the list of branches."),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use super::super::compared::tests::change;
    use pm_project_history::{ObjectId, Version};

    /// Taken away two hours ago.
    pub(in crate::collab) fn removed(name: &str, by: Option<&str>) -> Removed {
        let until = pm_kernel::locks::now_ms() as i64 + KEPT - 2 * 3_600_000 - 60_000;
        let by = by.map(|by| (by.to_owned(), pm_cloud_client::wire::Time(until)));
        Removed { id: BranchId::default(), name: name.into(), newest: None, by }
    }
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
                two.read([Some(State::Open), None], (0..changes).map(|n| Item::new(change(n), vec![], true)).collect());
                two
            },
            against: None,
            seen: None,
            new: changes,
            by: vec![by.into()],
            small: None,
            only_here: false,
            gone: None,
        }
    }
    fn listed(at: usize, all: Vec<One>) -> Listed {
        let mut open = Listed::new(all, vec![], None);
        open.pick(at);
        open
    }
    fn said(open: &Listed) -> Spec {
        spec(open, &BTreeMap::new(), &Tokens::new(pm_design::Scheme::Light, Default::default()))
    }
    #[test]
    fn a_branch_says_what_main_lacks_and_offers_what_can_be_done_with_it() {
        let all = || vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3)];
        let main = said(&listed(0, all()));
        assert_eq!((main.title.as_str(), &main.button, &main.other), ("", &None, &None), "it is open: the list is all there is");
        let red = said(&listed(1, all()));
        assert_eq!(red.title, "Red Titles");
        assert!(red.note.starts_with("Ana · "));
        assert_eq!(red.more.as_deref(), Some("New Branch from Main…"));
        assert_eq!((red.button.as_deref(), red.other.as_deref()), (Some("Open"), Some("Merge into Main")));
        assert_eq!(red.entries[1].aside, "3 changes");
        assert!(red.entries[1].about.starts_with("Ana · "));
        assert_eq!(red.people[0].name, "Ana");
    }
    #[test]
    fn a_branch_is_played_where_its_changes_are_and_nothing_else_is() {
        let mut open = listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 2)]);
        assert_eq!(said(&open).film, None, "nothing of it is drawn yet");
        let stands = crate::collab::compared::Stands { composition: "main".into(), at: 4., length: 20., ratio: 1.5 };
        let two = open.two_mut(1).unwrap();
        for change in two.items.iter_mut().flatten().map(|item| &mut item.change) {
            let at = if change.name == "Title 0" { 4. } else { 9. };
            change.place = Some(pm_kernel::project_changes::Place { composition: "main".into(), composition_name: "Main".into(), from: at, to: at + 2., at });
        }
        two.pairs.insert(two.lit, crate::collab::compared::Pair { stands: Some(stands), ..Default::default() });
        two.follow();
        let film = said(&open).film.unwrap();
        assert_eq!((film.at, film.length, film.marks.len()), (4., 20., 2));
        assert_eq!(film.marks[1].runs, [9., 11.]);
        open.pick(0);
        assert_eq!(said(&open).film, None);
    }
    #[test]
    fn one_that_is_pointed_at_stands_beside_the_open_one() {
        let mut all = vec![one("Main", "Robin", false, 0), one("Red Titles", "Ana", true, 3), one("Blue", "Kit", false, 1)];
        all[2].branch.id = BranchId::new("0f7f4c6e-3b0e-4c56-a1f2-6d2f0f0a9b11").unwrap();
        for other in [0, 2] {
            all[other].against = Some("Red Titles".into());
        }
        let mut open = listed(0, all);
        let captions = |said: &Spec| said.sides.iter().map(|side| side.caption.clone()).collect::<Vec<_>>();
        let main = said(&open);
        assert_eq!((captions(&main), main.button.as_deref()), (vec!["Red Titles".into(), "Main".into()], Some("Open")));
        open.pick(2);
        let blue = said(&open);
        // Merging it would change neither of the two.
        assert_eq!((captions(&blue), blue.button.as_deref(), blue.other), (vec!["Red Titles".into(), "Blue".into()], Some("Open"), None));
        open.pick(1);
        assert_eq!(captions(&said(&open)), ["Main", "After"], "merging keeps its own");
    }
    #[test]
    fn the_open_branch_only_merges_and_one_that_is_merged_only_opens() {
        let here = said(&listed(1, vec![one("Main", "Robin", false, 0), one("Red Titles", "Ana", true, 1)]));
        assert_eq!((here.button.as_deref(), here.other), (Some("Merge into Main"), None));
        let done = said(&listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 0)]));
        assert_eq!((done.button.as_deref(), done.other, done.note.as_str()), (Some("Open"), None, "Main has all of it"));
        assert!(done.groups.is_empty());
    }
    /// Puts a version in place, and nothing else.
    struct InPlace(std::path::PathBuf);
    impl pm_project_history::pull::Steps for InPlace {
        fn extensions(&mut self, _: &pm_project_history::pull::Pull, _: &std::path::Path) -> Result<(), String> {
            Ok(())
        }
        fn media(&mut self, _: &pm_project_history::pull::Pull, _: &std::path::Path) -> Result<(), String> {
            Ok(())
        }
        fn document(&mut self, _: &pm_project_history::pull::Pull, _: &std::path::Path) -> Result<(), String> {
            Ok(())
        }
        fn save(&mut self, _: &pm_project_history::pull::Pull, _: &std::path::Path) -> Result<pm_project_history::SavedFile, String> {
            Ok(pm_project_history::SavedFile { path: self.0.clone(), sha256: String::new(), device: 0, inode: 0 })
        }
    }
    #[test]
    fn a_branch_whose_merge_was_undone_is_offered_again_before_that_is_saved() {
        use crate::versions::tests::{opened, titles};
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let history = versions.history();
        let from = history.head().unwrap().unwrap();
        let theirs = pm_model::shared_tree::split(&pm_model::json::parse(&titles("Theirs").to_string()).unwrap()).unwrap().files;
        let made = |parents: &[ObjectId]| {
            history.commit_merge(theirs.clone(), parents, None, Default::default(), &pm_project_history::Author::person(None), "Merged").unwrap()
        };
        let theirs = made(&[from]);
        history.make_branch("Short", theirs).unwrap();
        let new = || read(history, history.branches().unwrap(), &versions, 1.).unwrap().iter().map(|one| one.new).collect::<Vec<_>>();
        assert_eq!(new(), [0, 1]);
        // Merged, and undone since: the project says nothing of the merge.
        let merged = made(&[from, theirs]);
        history.stage().unwrap().ready(merged, None, "Merged Short", Default::default(), serde_json::Value::Null).unwrap();
        history.finish(&mut InPlace(dir.path().join("Titles.pmv"))).unwrap();
        assert_eq!(history.head().unwrap(), Some(merged));
        assert_eq!(new(), [0, 1]);
        actor.shutdown();
    }
    #[test]
    fn what_main_changed_too_is_chosen_before_the_branch_merges() {
        use super::super::{clashes::tests::asks, conflict_sheet::Side};
        let mut all = vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 1)];
        let (mut asked, items) = asks(1);
        asked.name(&Naming { me: None, by: &[], branches: Some(["Main".into(), "Red Titles".into()]) });
        let rest = all[1].two.items().to_vec();
        all[1].two.read_asked([None, None], asked, items, rest);
        let mut open = listed(1, all);
        let waits = said(&open);
        assert_eq!((waits.waits, waits.choices), (Waits::Other, true));
        assert_eq!(waits.note, "Choose which to keep.");
        assert_eq!(waits.sides.iter().map(|side| side.kept).collect::<Vec<_>>(), [Some(false); 2]);
        let headings: Vec<_> = waits.groups.iter().filter_map(|group| group.heading.as_deref()).collect();
        assert_eq!(headings, ["Both changed", "Red Titles"]);
        open.all[1].two.asks.as_mut().unwrap().choose(0, Side::Theirs);
        assert_eq!(said(&open).waits, Waits::No);
    }
    #[test]
    fn removing_one_says_for_whom_and_until_when() {
        let said = |shared, new| removing("Golden Evening", shared, new, "January 24, 2027");
        assert_eq!(said(true, false), "This removes Golden Evening for everyone. You can bring it back until January 24, 2027.");
        assert_eq!(said(false, true), "Only you have Golden Evening. It has changes that aren’t in Main. You can bring it back from the list of branches.");
    }
    #[test]
    fn a_name_is_written_in_the_list() {
        let mut open = listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3)]);
        open.naming = Some(Written::New(None));
        assert_eq!(said(&open).naming, Some(2));
        open.naming = Some(Written::Of(open.all[1].branch.id.clone()));
        assert_eq!(said(&open).naming, Some(1));
        open.pick(0);
        assert_eq!(said(&open).naming, None);
    }
    #[test]
    fn a_menu_brings_nothing_up_beside_the_list() {
        let mut open = listed(0, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3), one("Blue", "Kit", false, 1)]);
        open.point_at(1);
        assert_eq!((open.at, open.beside), (1, false));
        open.pick(1);
        open.point_at(2);
        assert_eq!((open.at, open.beside), (2, true), "what stands there goes along");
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
        let gone = |name: &str, by: Option<&str>| Gone::new(removed(name, by), 1.);
        let mut open = listed(0, vec![one("Main", "Robin", true, 0)]);
        open.gone = vec![gone("Red Titles", Some("Ana")), gone("Short", None)];
        open.pick(2);
        let short = said(&open);
        assert_eq!((short.title.as_str(), short.button.as_deref(), short.other), ("Short", Some("Bring Back"), None));
        let rows: Vec<_> = short.entries.iter().map(|entry| (entry.heading.as_deref(), &*entry.about)).skip(1).collect();
        assert_eq!(rows, [(Some("Removed"), "Removed by Ana · 2 hr ago"), (None, "Only on this Mac")]);
        assert!(open.picked().is_none() && open.two(2).is_some() && open.two(3).is_none());
        // One that is open or not pushed yet says the same in its place.
        let mut open = listed(0, vec![one("Main", "Robin", true, 0), one("Night Cut", "Robin", false, 1)]);
        open.all[1].only_here = true;
        assert_eq!(said(&open).entries[1].about, "Only on this Mac");
        let ana = Removed { id: open.all[1].branch.id.clone(), ..gone("Night Cut", Some("Ana")).branch };
        assert!(!open.lacks(&ana));
        open.say_gone(&[ana]);
        assert_eq!(said(&open).entries[1].about, "Removed by Ana · 2 hr ago");
        // The open one is one row, and comes back from there.
        (open.all[0].branch.current, open.all[1].branch.current) = (false, true);
        open.pick(1);
        let short = said(&open);
        assert_eq!((short.entries.len(), short.note.as_str()), (2, "Removed by Ana · 2 hr ago"));
        assert_eq!((short.button.as_deref(), short.other.as_deref()), (Some("Bring Back"), Some("Merge into Main")));
        open.all[1].new = 0;
        open.pick(1);
        assert_eq!((said(&open).button.as_deref(), said(&open).other), (Some("Bring Back"), None));
    }
}
