//! The project's branches: which one is open stands beside its name in the
//! titlebar, and a press there lists them all, each with its picture, who
//! worked on it last and how much of it isn't in Main. What that is stands
//! beside the list once another one is looked at, and merges from there. All
//! of it is from this Mac's own history.
//!
//! Which there are is read at once, and what each has takes a while: so what
//! was found out stays for the next time ([`super::ahead`] finds it out before
//! anybody asks), and what isn't known yet comes into the open list one branch
//! after another.
use pm_environment::here;
use super::{
    asking, avatars,
    changes_panel::{Whose, ago},
    clashes::{self, Asks, Naming, Two},
    compared::{Compared, Item, Place, best_seen, small, sorted},
    conflict_sheet::counted,
    finds::Finds,
    sync::Sync,
};
use crate::{
    alert::Button,
    session::Controller,
    sharing::Ask,
    versions::{State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::shared::{Answers, Presence, Removed};
use pm_compat_runner::shared_mac::{By, Here};
use pm_design::Tokens;
use pm_kernel::project_changes::Change;
use pm_project_history::{Branch, BranchId, ObjectId, ProjectHistory};
use pm_shell::{
    MenuEntry,
    avatar::{Avatar, Person},
    versions::{Entry, Kind, Picture, Spec, Waits, room},
};
use std::{collections::BTreeMap, sync::atomic::Ordering};

/// How many of them are drawn before anybody opens the list.
const FEW: usize = 4;

struct One {
    branch: Branch,
    /// What it was compared as. `None`: it isn't yet, and nothing is known of
    /// it but who worked on it last.
    of: Option<Of>,
    /// What is open and it. The open one: Main without and with it, or what
    /// its last version changed; and so where Main has to choose first.
    two: Compared,
    /// It is compared with the branch that is open.
    against: bool,
    /// Where what it has that Main doesn't is seen best, or its last change.
    seen: Option<(String, f64)>,
    /// How much it has that Main doesn't.
    new: usize,
    /// Who made those, or its newest version, the last one first.
    by: Vec<String>,
    small: Option<Picture>,
    /// That is drawn as it is now.
    drawn: bool,
    /// Nobody else has it until it is pushed.
    only_here: bool,
    /// It was taken away for everyone, and this Mac has work on it: by whom.
    gone: Option<Removed>,
}
/// What a comparison is of: with any of it another, so is what comes out.
#[derive(Clone, Debug, PartialEq)]
struct Of {
    /// The open project, as it was then.
    open: (u64, u64),
    /// The branch that is open.
    here: Option<BranchId>,
    /// The newest versions of Main and of the branch, but of the one that is
    /// open: a save makes a version of what was compared already.
    heads: [Option<ObjectId>; 2],
}
impl One {
    fn new(branch: Branch, ratio: f64) -> Self {
        let by = vec![pm_project_history::person(&branch.newest.author).to_owned()];
        let two = Compared::new(ratio);
        Self { branch, of: None, two, against: false, seen: None, new: 0, by, small: None, drawn: false, only_here: false, gone: None }
    }
    /// What was found out of it, as it is listed now. Its small picture stays
    /// until there is another.
    fn found(&mut self, read: Self) {
        let small = read.small.or(self.small.take());
        *self = Self { branch: self.branch.clone(), only_here: self.only_here, gone: self.gone.take(), small, ..read };
    }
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
    drawn: bool,
}
impl Gone {
    fn new(branch: Removed, ratio: f64) -> Self {
        let mut two = Compared::new(ratio);
        two.read([None, branch.newest.map(State::Version)], vec![]);
        Self { branch, two, small: None, drawn: false }
    }
    fn stands_for(&self, stands: f64) -> Option<Want> {
        Some(small(State::Version(self.branch.newest?), None, stands))
    }
}
/// What the list shows, as far as it is known: the ones there are, then the
/// ones there were.
#[derive(Default)]
struct Listed {
    all: Vec<One>,
    gone: Vec<Gone>,
    at: usize,
    /// The picked one stands beside the list: another one than is open, or the
    /// open one once somebody went to it, for what it has that Main doesn't.
    beside: bool,
    naming: Option<Written>,
    /// The open project they are to be compared with.
    open: (u64, u64),
}
/// Whose name is being written, in the list.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Written {
    /// A new one's, from a version or from what is open.
    New(Option<ObjectId>),
    Of(BranchId),
}
/// The list of them, kept once it is closed.
pub struct Branches {
    known: Listed,
    /// Somebody looks at it.
    open: bool,
    versions: Versions,
    finds: Finds<Finding>,
}
/// What there is to find out next.
#[derive(Clone, Debug, PartialEq)]
enum Finding {
    /// What a branch has.
    Compared(BranchId, Of),
    /// Its small picture.
    Drawn(BranchId),
}
impl Branches {
    fn new(versions: Versions) -> Self {
        Self { known: Listed::default(), open: false, versions, finds: Finds::default() }
    }
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
    /// The newest version of each.
    pub(super) fn newest(&self) -> Vec<ObjectId> {
        self.known.all.iter().map(|one| one.branch.newest.id).collect()
    }
    /// Nobody looks at it any more: nothing goes on for it, and it is as it
    /// opens.
    pub(super) fn put_by(&mut self) {
        self.open = false;
        self.finds.leave_off();
        let known = &mut self.known;
        (known.beside, known.naming) = (false, None);
        known.at = known.here();
        known.twos().for_each(Compared::put_by);
    }
    /// Nobody needs what is found out just now.
    pub(super) fn leave_off(&self) {
        self.finds.leave_off();
    }
    /// Whether that is still what is to be known, before anything else.
    fn wanted(&self) -> bool {
        match self.finds.now() {
            None => true,
            Some(Finding::Compared(id, of)) => self.known.place(id).is_some_and(|n| self.known.of(n).as_ref() == Some(of)),
            Some(Finding::Drawn(id)) => self.known.place(id).is_some() && self.known.next().is_none(),
        }
    }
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

/// What `branch`, one of `all`, has that Main doesn't, and how it looks beside
/// what is open. Nobody reads what it says once it is to `stop`.
fn compare(history: &ProjectHistory, versions: &Versions, all: &[Branch], branch: Branch, ratio: f64, stop: &dyn Fn() -> bool) -> Result<One, String> {
    let said = |e: pm_project_history::Error| e.to_string();
    // An undone merge isn't merged, saved or not.
    let now = versions.open().map_err(|e| e.to_string())?;
    let side = |branch: &Branch| match history.open_side(&now.snapshot).map_err(said)?.filter(|_| branch.current) {
        Some(open) => Ok(open),
        None => history.side(branch.newest.id).map_err(said),
    };
    let mine = |changes: Vec<Change>| changes.into_iter().map(|change| Item::new(change, vec![], true)).collect::<Vec<_>>();
    let whole = |mut one: One| {
        one.two.open_whole();
        Ok(one)
    };
    let going = || if stop() { Err(String::new()) } else { Ok(()) };
    let mut one = One::new(branch, ratio);
    let (newest, is) = (one.branch.newest.id, one.state());
    if let Some(main) = all.iter().find(|main| main.id.is_main() && main.id != one.branch.id)
        && let Some(base) = history.parted(&side(main)?, &side(&one.branch)?).map_err(said)?
    {
        for author in history.everybody(Some(base), newest).map_err(said)? {
            if !one.by.contains(&author) {
                one.by.push(author);
            }
        }
        going()?;
        let was = if main.current { State::Open } else { State::Version(main.newest.id) };
        let two = Two { base: Some(base), ours: (was, main.newest.id), theirs: (is.clone(), newest), own: false };
        let come = clashes::together(versions, history, two, None)?;
        one.new = come.asked.len() + come.theirs.len();
        let (asks, theirs) = (come.asks.len() > 0, mine(come.theirs));
        one.seen = best_seen(&come.asked).or_else(|| best_seen(&sorted(theirs.clone())));
        if one.new > 0 && (one.branch.current || main.current && asks) {
            one.two.read_asked(come.states, come.asks, come.asked, theirs);
            return whole(one);
        }
        // Beside Main, what is new in it.
        if one.new > 0 && main.current {
            one.against = true;
            one.two.read([Some(State::Open), Some(is)], theirs);
            return whole(one);
        }
    }
    going()?;
    let last = match one.branch.newest.parent.map(State::Version) {
        Some(was) => versions.changes(&was, &is).map(|changes| Some((mine(changes), was))),
        None => Ok(None),
    };
    if let (None, Ok(Some((items, _)))) = (&one.seen, &last) {
        one.seen = best_seen(&sorted(items.clone()));
    }
    if !one.branch.current && all.iter().any(|branch| branch.current) {
        let items = mine(versions.changes(&State::Open, &is)?);
        one.against = !items.is_empty();
        one.two.read([one.against.then_some(State::Open), Some(is)], items);
        return whole(one);
    }
    let (items, was) = last?.map_or((vec![], None), |(items, was)| (items, Some(was)));
    one.two.read([was, Some(is)], items);
    whole(one)
}
impl Listed {
    /// Where the branch is that is open.
    fn here(&self) -> usize {
        self.all.iter().position(|one| one.branch.current).unwrap_or(0)
    }
    /// The branch the `n`th is.
    fn id(&self, n: usize) -> Option<&BranchId> {
        let gone = || self.gone.get(n - self.all.len()).map(|gone| &gone.branch.id);
        self.all.get(n).map(|one| &one.branch.id).or_else(gone)
    }
    /// Where that one is.
    fn place(&self, id: &BranchId) -> Option<usize> {
        (0..self.len()).find(|n| self.id(*n) == Some(id))
    }
    /// What the `n`th is to be compared as.
    fn of(&self, n: usize) -> Option<Of> {
        let branch = &self.all.get(n)?.branch;
        let head = |branch: &Branch| (!branch.current).then_some(branch.newest.id);
        let main = self.all.iter().find(|one| one.branch.id.is_main());
        let here = self.all.get(self.here()).filter(|one| one.branch.current).map(|one| one.branch.id.clone());
        Some(Of { open: self.open, here, heads: [main.and_then(|main| head(&main.branch)), head(branch)] })
    }
    /// Has it `change`d, with the same one picked after as before; the list is
    /// what shows where that one is gone.
    fn keeping(&mut self, change: impl FnOnce(&mut Self)) {
        let before: Vec<_> = (0..self.len()).filter_map(|n| self.id(n).cloned()).collect();
        change(self);
        let at = before.get(self.at).and_then(|id| self.place(id));
        self.beside &= at.is_some();
        self.at = at.unwrap_or_else(|| self.here());
        // What is still drawn is for the one that stood there.
        if (0..before.len()).any(|n| self.id(n) != before.get(n)) {
            self.twos().for_each(Compared::leave_off);
        }
    }
    /// Has it list `all`, which are compared with the project `open`: what is
    /// known of one stays for as long as it is that. While somebody `looks`
    /// each keeps its place, and what only the open project's edits made old
    /// is there until it is found out again. Whether they are others.
    fn list(&mut self, mut all: Vec<Branch>, shared: bool, open: (u64, u64), ratio: f64, looks: bool) -> bool {
        let stand = |branch: &Branch| (branch.id.clone(), branch.name.clone(), branch.newest.id, [branch.current, branch.cloud.is_some()]);
        let was: Vec<_> = self.all.iter().map(|one| stand(&one.branch)).collect();
        if looks {
            // Those that are new to it come last.
            all.sort_by_key(|branch| was.iter().position(|(id, ..)| *id == branch.id).unwrap_or(was.len()));
        }
        let others = !all.iter().map(stand).eq(was);
        self.keeping(|known| {
            let mut was = std::mem::take(&mut known.all);
            for branch in all {
                let mut one = match was.iter().position(|one| one.branch.id == branch.id) {
                    Some(at) => One { branch, ..was.swap_remove(at) },
                    None => One::new(branch, ratio),
                };
                one.only_here = shared && one.branch.cloud.is_none() && !one.branch.id.is_main();
                known.all.push(one);
            }
        });
        if others || !looks {
            self.compare_with(open, looks);
        }
        others
    }
    /// They are to be compared with the project `open`: forgets what doesn't
    /// hold any more.
    fn compare_with(&mut self, open: (u64, u64), looks: bool) {
        self.open = open;
        for n in 0..self.all.len() {
            let (is, one) = (self.of(n), &mut self.all[n]);
            let holds = |was: &Of| is.as_ref().is_some_and(|is| *was == Of { open: if looks { was.open } else { is.open }, ..is.clone() });
            if one.of.as_ref().is_some_and(|was| !holds(was)) {
                let new = One::new(one.branch.clone(), one.two.ratio);
                one.found(new);
            }
        }
    }
    /// Which one to compare next: what is looked at, then the one that is
    /// open, then from the top. Of Main nothing is shown while it is open but
    /// its last change.
    fn next(&self) -> Option<usize> {
        let open = (0..self.all.len()).filter(|n| self.all[*n].of != self.of(*n));
        open.min_by_key(|n| match &self.all[*n].branch {
            _ if self.beside && *n == self.at => 0,
            Branch { current: true, id, .. } => if id.is_main() { 3 } else { 1 },
            _ => 2,
        })
    }
    /// And which to draw.
    fn undrawn(&self) -> Option<usize> {
        let drawn = |n: usize| match n.checked_sub(self.all.len()) {
            None => self.all[n].drawn,
            Some(n) => self.gone[n].drawn || self.gone[n].branch.newest.is_none(),
        };
        std::iter::once(self.at).chain(0..self.len()).find(|n| *n < self.len() && !drawn(*n))
    }
    /// Takes in what was `read` of a branch as it was then; where it is, unless
    /// it is something else by now.
    fn found(&mut self, id: &BranchId, of: Of, read: Result<One, String>) -> Option<usize> {
        let n = self.place(id).filter(|n| self.of(*n).as_ref() == Some(&of))?;
        let one = &mut self.all[n];
        match read {
            Ok(read) => one.found(read),
            // It can still be opened.
            Err(why) => one.two.failed(why),
        }
        one.of = Some(of);
        if self.beside && self.at == n {
            one.two.afresh();
            one.two.at_once();
        }
        Some(n)
    }
    /// Has `removed` stand under the others, and each that was taken away for
    /// everyone say so. `here` is the open one, where that was.
    fn list_gone(&mut self, removed: &[Removed], here: Option<Removed>, ratio: f64) {
        self.keeping(|known| {
            let mut was = std::mem::take(&mut known.gone);
            let lacks: Vec<_> = removed.iter().filter(|gone| known.lacks(gone)).collect();
            for gone in lacks {
                let old = was.iter().position(|old| old.branch.id == gone.id && old.branch.newest == gone.newest);
                known.gone.push(match old {
                    Some(at) => Gone { branch: gone.clone(), ..was.swap_remove(at) },
                    None => Gone::new(gone.clone(), ratio),
                });
            }
        });
        let taken: Vec<Removed> = removed.iter().cloned().chain(here).collect();
        self.say_gone(&taken);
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
    /// one with nothing to do about it, as far as that is known.
    fn pick(&mut self, at: usize) {
        (self.at, self.naming) = (at, None);
        self.beside = self.picked().is_none_or(|one| !one.branch.current || one.gone.is_some() || (one.new > 0 || one.of.is_none()) && !one.branch.id.is_main());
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
    fn twos(&mut self) -> impl Iterator<Item = &mut Compared> {
        self.all.iter_mut().map(|one| &mut one.two).chain(self.gone.iter_mut().map(|gone| &mut gone.two))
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
    /// The picture that stands for the `n`th, and whether it is drawn.
    fn small(&mut self, n: usize) -> Option<(&mut Option<Picture>, &mut bool)> {
        match n.checked_sub(self.all.len()) {
            None => self.all.get_mut(n).map(|one| (&mut one.small, &mut one.drawn)),
            Some(n) => self.gone.get_mut(n).map(|gone| (&mut gone.small, &mut gone.drawn)),
        }
    }
}
/// Who took it away, and when; `Only on this Mac` where nobody else had it.
pub(super) fn gone(branch: &Removed) -> String {
    match &branch.by {
        Some((who, until)) => format!("Deleted by {who} · {}", ago((until.0 - KEPT) / 1000)),
        None => ONLY_HERE.into(),
    }
}
const ONLY_HERE: &str = here!("Only on this Mac");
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
        heading: (n == 0).then(|| "Deleted".into()),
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
            film: two.film(t),
            button: Some("Bring Back".into()),
            ..base
        };
    }
    let Some(one) = open.picked() else { return base };
    let (main, new) = (one.branch.id.is_main(), one.new > 0);
    // It isn't known yet what a merge would do: its button has its place, and
    // does nothing.
    let unknown = one.of.is_none() && !main;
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
    // What Main has all of is done with.
    let done = !main && !new && !unknown && !one.branch.current && one.gone.is_none() && one.two.items.is_some();
    Spec {
        people: one.by.iter().map(person).collect(),
        title: one.branch.name.clone(),
        note: match one.two.about() {
            Some(gap) => gap,
            None if back => one.gone.as_ref().map(self::gone).unwrap_or_default(),
            None if main || new || one.two.items.is_none() => about(&one.branch),
            None => "Main has all of it".into(),
        },
        sides: match one.against {
            true => one.two.sides(from, &one.branch.name, t),
            _ if new && (one.branch.current || asks) => one.two.sides("Main", "After", t),
            _ if !one.two.has_two() => one.two.one(if one.branch.current { "Now" } else { &one.branch.name }, t),
            _ => one.two.sides("Before", "Now", t),
        },
        ratio: one.two.ratio,
        film: one.two.film(t),
        groups,
        lit,
        button: match (one.branch.current, main, new || unknown) {
            (false, ..) => Some("Open".into()),
            _ if back => Some("Bring Back".into()),
            (true, false, true) => Some("Merge into Main".into()),
            _ => None,
        },
        other: match (on_main || back) && !main && (new || unknown) {
            true => Some("Merge into Main".into()),
            false => done.then(|| "Delete".into()),
        },
        other_help: match one.branch.cloud {
            _ if !done => String::new(),
            Some(_) => format!("Deletes it for everyone. You can bring it back for {} days.", KEPT / 86_400_000),
            None => "You can bring it back from the list of branches.".into(),
        },
        held: merges,
        deletes: done,
        choices: asks,
        waits: if settled && !unknown { Waits::No } else { merges },
        menu: !main,
        ..base
    }
}

/// Whether the titlebar says which one is open: where there is more than one,
/// others could open them too, or one that was deleted can be brought back from
/// the list, which opens there.
fn named(history: &ProjectHistory, all: &[Branch], shared: bool) -> bool {
    shared || all.len() > 1 || history.removed_branches().is_ok_and(|gone| !gone.is_empty())
}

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
            return self.host.borrow().set_branch(shared.then(|| "Main".into()), false);
        }
        if self.published.as_ref().and_then(|published| super::history::of(&self.profile, published)).is_none() {
            return self.host.borrow().set_branch(None, false);
        }
        if self.sharing_status(cx).is_none_or(|status| status.running.is_none()) {
            self.sync.goes = None;
        }
        self.list_branches(cx);
        self.look_ahead(cx);
    }
    /// What the branch's name was pressed for, or something in the list.
    pub(crate) fn branches_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        let Some(action) = args.first().and_then(|action| action.as_str()) else {
            return self.open_branches(None, cx);
        };
        let known = self.sync.branches.as_ref().filter(|open| open.open).map(|open| &open.known);
        let picked = known.and_then(Listed::picked).map(|one| (one.branch.clone(), one.new > 0));
        let gone = known.and_then(Listed::picked_gone).map(|gone| gone.branch.clone());
        let taken = known.and_then(Listed::picked).and_then(|one| one.gone.clone());
        let elsewhere = known.is_some_and(|known| known.at != at);
        match (action, picked) {
            // One is shown and another was picked since: it isn't meant for that.
            ("go" | "other" | "undecided" | "merge" | "delete" | "remove", _) if elsewhere && args.len() > 1 => {}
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
                let Some(open) = self.listed().filter(|open| at < open.len()) else { return };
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
                if let Some(open) = self.listed() {
                    (open.beside, open.naming) = (false, None);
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
                let me = avatars::me(cx).map(|me| me.name);
                let by = self.sync.branches.as_ref().and_then(|open| Some(open.known.picked()?.by.clone())).unwrap_or_default();
                let whose = Whose::named(&by, me.as_deref());
                let merge = move |v: &mut Self, cx: &mut Context<Self>| {
                    // Said again to whatever else it stops at.
                    v.sync.answers = answers.clone();
                    v.sync.pulling = Some(whose);
                    v.do_with_branch(Ask::Merge { from: branch.id, into: BranchId::default(), answers }, cx);
                };
                // Only what was held does it at once.
                if action != "merge" {
                    return merge(self, cx);
                }
                self.host.borrow_mut().close_versions();
                self.sure_to_merge(&branch.name, "Main", cx, merge);
            }
            ("delete", Some((branch, false))) if !branch.current => self.do_with_branch(Ask::RemoveBranch(branch.id), cx),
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
            ("closed", _) => self.leave_branches(cx),
            _ => {}
        }
    }
    /// Has a name written in the open list, or no longer.
    fn name_in_list(&mut self, naming: Option<Written>) {
        if let Some(open) = self.listed() {
            open.naming = naming;
            self.show_branches();
        }
    }
    /// What was written there.
    fn branch_named(&mut self, name: &str, cx: &mut Context<Self>) {
        // As everybody will see it: one line, no longer than there is room for.
        let Some(name) = pm_project_history::label(name) else { return self.name_in_list(None) };
        let Some(open) = self.listed() else { return };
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
        let to = self.listed().and_then(|open| open.all.iter().find(|one| Some(&one.branch.id) == to));
        let name = match &ask {
            Ask::NewBranch(name, _) => Some(name.clone()),
            _ => to.filter(|to| !to.branch.current).map(|to| to.branch.name.clone()),
        };
        self.leave_branches(cx);
        self.host.borrow_mut().close_versions();
        // Named at once: a big project takes a moment to be there.
        if self.share_or_say(ask, cx)
            && let Some(name) = name
        {
            self.host.borrow().set_branch(Some(name.clone()), true);
            self.sync.goes = Some((name, false));
        }
    }
    /// Whether it does it.
    pub(super) fn share_or_say(&mut self, ask: Ask, cx: &mut Context<Self>) -> bool {
        let does = self.share(ask, cx);
        if !does {
            self.sync.answers = Answers::default();
            self.say("Something else is going on in this project. Try again in a moment.".into(), cx);
        }
        does
    }
    /// The open list.
    fn listed(&mut self) -> Option<&mut Listed> {
        self.sync.branches.as_mut().filter(|open| open.open).map(|open| &mut open.known)
    }
    /// Shows them, or no longer; `naming` writes a name at once.
    pub(super) fn open_branches(&mut self, naming: Option<Written>, cx: &mut Context<Self>) {
        let open = self.listed().is_some();
        if open && naming.is_some() {
            return self.name_in_list(naming);
        }
        self.host.borrow_mut().close_versions();
        if open {
            return self.leave_branches(cx);
        }
        let Some(versions) = self.versions() else {
            return if naming.is_some() { self.say(super::history::NO_HISTORY.into(), cx) } else {};
        };
        self.sync.ahead = None;
        // That the history closes is only said later, and it'd come back.
        if let Some(history) = &mut self.sync.history {
            history.put_by();
        }
        let now = self.open_now();
        let list = self.sync.branches.get_or_insert_with(|| Branches::new(versions));
        list.open = true;
        list.known.naming = naming;
        list.known.compare_with(now, false);
        // What is known of them, and then what there is by now.
        self.show_branches();
        self.list_branches(cx);
        self.name_people(cx);
        self.read_removed(cx);
        // Others may have pushed since.
        self.look_at_sharing(cx);
    }
    /// They aren't looked at any more; what is known of them stays.
    fn leave_branches(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.sync.branches {
            open.put_by();
        }
        (self.sync.next, self.sync.held, self.sync.playing) = (None, None, None);
        self.look_ahead(cx);
    }
    /// The project as it is open now.
    fn open_now(&self) -> (u64, u64) {
        self.published.as_ref().map(|published| (published.snapshot.doc_id, published.revision())).unwrap_or_default()
    }
    /// Reads which there are, for the titlebar and the list, and goes on with
    /// what isn't known of them. False where there is no history.
    pub(super) fn list_branches(&mut self, cx: &mut Context<Self>) -> bool {
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (Some(history), Some(versions)) = (history, self.versions()) else { return false };
        let work = cx.background_spawn(async move {
            let all = history.branches().map_err(|e| e.to_string())?;
            let shared = history.sidecar().is_ok_and(|kept| kept.cloud_project.is_some());
            Ok((named(&history, &all, shared), all, shared))
        });
        // One that is still read is of before.
        self.sync.listing = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| match read {
                Ok((named, all, shared)) => v.branches_listed(named, all, shared, versions, cx),
                Err(why) if v.listed().is_some() => v.say(why, cx),
                Err(_) => v.sync.ahead = None,
            });
        }));
        true
    }
    fn branches_listed(&mut self, named: bool, all: Vec<Branch>, shared: bool, versions: Versions, cx: &mut Context<Self>) {
        // The one that opens is named already.
        if self.sync.goes.is_none() {
            let open = all.iter().find(|branch| branch.current).map_or("Main", |branch| &branch.name);
            self.host.borrow().set_branch(named.then(|| open.into()), false);
        }
        let (now, ratio, gone) = (self.open_now(), self.frame_ratio(), self.gone(cx));
        let list = self.sync.branches.get_or_insert_with(|| Branches::new(versions.clone()));
        list.versions = versions;
        let was = list.place();
        let others = list.known.list(all, shared, now, ratio, list.open);
        list.known.list_gone(&self.sync.removed, gone, ratio);
        if !list.wanted() {
            list.leave_off();
        }
        if let Some(playing) = &mut self.sync.playing {
            playing.moves(was, list.place());
        }
        let (open, at) = (list.open, list.known.beside.then_some(list.known.at));
        if open && others {
            self.name_asks(cx);
            self.show_branches();
            if let Some(at) = at {
                self.draw_compared(Place::Branch(at), cx);
            }
            self.read_removed(cx);
        }
        self.find_out(cx);
    }
    /// Compares the next one that isn't yet, or draws its small picture, and
    /// shows it as soon as that is there: one thing at a time, while somebody
    /// looks or in a quiet moment before that.
    pub(super) fn find_out(&mut self, cx: &mut Context<Self>) {
        let ahead = self.sync.ahead.as_ref().filter(|ahead| ahead.is_quiet()).map(|ahead| ahead.stop.clone());
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (ratio, stands, now) = (self.frame_ratio(), self.stands(), self.time());
        let drawn = &self.sync.drawn;
        let Some(list) = self.sync.branches.as_mut().filter(|list| list.finds.now().is_none() && (list.open || ahead.is_some())) else { return };
        let (known, newest) = (&list.known, list.newest());
        // Alone it has nothing to be compared with.
        let next = known.next().filter(|_| list.open || known.all.len() > 1);
        if let (Some(n), Some(history)) = (next, history) {
            let (branch, of) = (known.all[n].branch.clone(), known.of(n).expect("a branch"));
            let all: Vec<Branch> = known.all.iter().map(|one| one.branch.clone()).collect();
            // What it opens on is drawn as well, where nobody waits.
            let draws = ahead.filter(|_| n < FEW && *drawn != newest);
            let id = branch.id.clone();
            let (versions, stop) = list.finds.begin(Finding::Compared(id.clone(), of.clone()), &list.versions);
            let ends = stop.clone();
            let work = cx.background_spawn(async move {
                let mut one = compare(&history, &versions, &all, branch, ratio, &|| ends.load(Ordering::Relaxed))?;
                if let Some(quiet) = draws {
                    let stop = || quiet.load(Ordering::Relaxed) || ends.load(Ordering::Relaxed);
                    let _ = versions.frame(&one.stands_for(stands), &stop);
                    one.two.draw_small(&versions, &stop);
                    one.two.keep(&versions, now, room(ratio), &stop);
                }
                one.small = one.kept(&versions, stands);
                one.two.stand_in(&versions);
                Ok(one)
            });
            return self.when_found((work, stop), Self::finds_branches, move |v, read, cx| {
                if let Some(read) = read {
                    v.branch_compared(&id, of, read, cx);
                }
                v.find_out(cx);
            }, cx);
        }
        let undrawn = known.undrawn().filter(|n| list.open || *n < FEW);
        let Some((n, id)) = undrawn.and_then(|n| Some((n, known.id(n)?.clone()))) else {
            list.finds.done();
            if list.open {
                (0..list.known.len()).for_each(|n| self.draw_compared(Place::Branch(n), cx));
            } else {
                // And then the history.
                self.list_versions(cx);
            }
            return;
        };
        let want = match n.checked_sub(known.all.len()) {
            None => Some(known.all[n].stands_for(stands)),
            Some(n) => known.gone[n].stands_for(stands),
        };
        let (versions, stop) = list.finds.begin(Finding::Drawn(id.clone()), &list.versions);
        let ends = stop.clone();
        let work = cx.background_spawn(async move { versions.frame(&want?, &|| ends.load(Ordering::Relaxed)).ok() });
        self.when_found((work, stop), Self::finds_branches, move |v, frame, cx| {
            if let Some(frame) = frame {
                v.branch_drawn(&id, frame.map(|frame| Picture(frame.png)));
            }
            v.find_out(cx);
        }, cx);
    }
    fn finds_branches(sync: &mut Sync) -> Option<&mut Finds<Finding>> {
        sync.branches.as_mut().map(|list| &mut list.finds)
    }
    fn branch_compared(&mut self, id: &BranchId, of: Of, read: Result<One, String>, cx: &mut Context<Self>) {
        let Some(list) = &mut self.sync.branches else { return };
        let Some(n) = list.known.found(id, of, read) else { return };
        let one = &mut list.known.all[n];
        if let Some(asks) = &mut one.two.asks {
            self.sync.chosen.restore(Some(id), asks);
            one.two.afresh();
        }
        let looked = list.open && list.known.beside && list.known.at == n;
        self.name_asks(cx);
        self.show_branches();
        if looked {
            self.draw_compared(Place::Branch(n), cx);
        }
    }
    fn branch_drawn(&mut self, id: &BranchId, picture: Option<Picture>) {
        let Some(known) = self.sync.branches.as_mut().map(|list| &mut list.known) else { return };
        let Some((small, drawn)) = known.place(id).and_then(|n| known.small(n)) else { return };
        // One that can't be drawn isn't tried again.
        *drawn = true;
        if picture.is_some() {
            *small = picture;
            self.show_branches();
        }
    }
    pub(super) fn show_branches(&mut self) {
        let Some(at) = self.listed().filter(|open| !open.all.is_empty()).map(|open| open.at) else { return };
        if self.held(Place::Branch(at)) {
            return;
        }
        self.follow_compared(Place::Branch(at));
        let Some(open) = &self.sync.branches else { return };
        let spec = spec(&open.known, &self.sync.people, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    /// Asks the cloud which can be brought back, and signed out this Mac alone.
    /// They are known before the list opens, so nothing moves in it.
    pub(super) fn read_removed(&mut self, cx: &mut Context<Self>) {
        let here = self.sharing(cx).map(|here| (here, By::Person));
        let Some((here, by)) = here.or_else(|| Some((Here::alone(self.open_project()?), By::Agent))) else { return };
        let name = self.sharing_name();
        let work = cx.background_spawn(async move { here.shared(by, |shared| shared.removed_branches()) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            // Without the cloud the others are all there is to show.
            let Ok(removed) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                if v.sharing_name() != name {
                    return;
                }
                v.sync.removed = removed;
                let (gone, ratio) = (v.gone(cx), v.frame_ratio());
                let Some(list) = &mut v.sync.branches else { return };
                list.known.list_gone(&v.sync.removed, gone, ratio);
                v.show_branches();
                v.find_out(cx);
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
            here.shared(By::Person, |shared| {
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
        let Some(open) = self.sync.branches.as_ref().filter(|open| open.open).map(|open| &open.known) else { return };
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
            rows.push(MenuEntry::item("Merge into Main…", "branch.merge"));
        }
        if one.two.asks.is_some() {
            rows.push(MenuEntry::item("Ask the Agent to Merge", "branch.ask"));
        }
        if !main {
            rows.push(MenuEntry::item("Rename…", "branch.rename"));
        }
        if !main && !current {
            rows.push(MenuEntry::item("Delete…", "branch.remove"));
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
    /// Asks before a merge that wasn't held for.
    pub(super) fn sure_to_merge(&mut self, from: &str, into: &str, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        let (window, this) = (self.at().window, cx.entity().downgrade());
        let title = format!("Merge “{from}” into {into}?");
        let text = format!("What was changed in {from} becomes part of {into}. You can go back in Project History.");
        cx.defer(move |cx| {
            super::settings::sure(&window, title, &text, Button::new("Merge", true), cx, move |cx| {
                let _ = this.update(cx, then);
            });
        });
    }
    fn remove_branch(&mut self, branch: Branch, new: bool, cx: &mut Context<Self>) {
        let shared = branch.cloud.is_some();
        let until = pm_cloud_client::wire::Time(pm_kernel::locks::now_ms() as i64 + KEPT);
        let (window, this) = (self.at().window, cx.entity().downgrade());
        cx.defer(move |cx| {
            let sure = Button::new("Delete", true).destructive();
            super::settings::sure(&window, format!("Delete “{}”?", branch.name), &removing(&branch.name, shared, new, &super::full_day(until)), sure, cx, move |cx| {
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
        true => format!("This deletes {name} for everyone.{lost} You can bring it back until {until}."),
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
            of: Some(Of { open: (0, 0), here: None, heads: [None; 2] }),
            against: false,
            seen: None,
            new: changes,
            by: vec![by.into()],
            small: None,
            drawn: false,
            only_here: false,
            gone: None,
        }
    }
    fn listed(at: usize, all: Vec<One>) -> Listed {
        let mut open = Listed { all, ..Listed::default() };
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
            all[other].against = true;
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
    fn the_open_branch_only_merges_and_one_that_is_merged_opens_or_goes() {
        let here = said(&listed(1, vec![one("Main", "Robin", false, 0), one("Red Titles", "Ana", true, 1)]));
        assert_eq!((here.button.as_deref(), here.held, here.other), (Some("Merge into Main"), Waits::Button, None));
        let done = said(&listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 0)]));
        assert_eq!((done.button.as_deref(), done.other.as_deref(), done.note.as_str()), (Some("Open"), Some("Delete"), "Main has all of it"));
        assert!(done.deletes && done.held == Waits::Other);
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
        let new = || {
            let all = history.branches().unwrap();
            all.iter().map(|one| compare(history, &versions, &all, one.clone(), 1., &|| false).unwrap().new).collect::<Vec<_>>()
        };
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
    fn the_branch_is_named_while_a_deleted_one_can_be_brought_back() {
        use crate::versions::tests::{opened, titles};
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = opened(dir.path(), &titles("Hello"));
        let history = versions.history();
        let says = |shared| named(history, &history.branches().unwrap(), shared);
        assert_eq!([false, true].map(says), [false, true]);
        let short = history.make_branch("Short", history.head().unwrap().unwrap()).unwrap();
        assert!(says(false));
        history.remove_branch(&short).unwrap();
        assert!(says(false), "its list is how it comes back");
        actor.shutdown();
    }
    const RED: &str = "7a37bb09-0bbb-404a-ae16-8883a046ebb5";
    const BLUE: &str = "0f7f4c6e-3b0e-4c56-a1f2-6d2f0f0a9b11";
    /// A branch as it is listed, its newest version the `n`th.
    fn branch(id: &str, name: &str, current: bool, n: u8) -> Branch {
        let mut branch = one(name, "Ana", current, 0).branch;
        branch.id = BranchId::new(id).unwrap();
        branch.newest.id = ObjectId::from_hex(format!("{n:040x}").as_bytes()).unwrap();
        branch
    }
    fn three() -> Vec<Branch> {
        vec![branch("main", "Main", true, 1), branch(RED, "Red Titles", false, 2), branch(BLUE, "Blue", false, 3)]
    }
    fn names(open: &Listed) -> Vec<&str> {
        open.all.iter().map(|one| one.branch.name.as_str()).collect()
    }
    /// What a comparison of the `n`th says, and which it was of.
    fn compared(open: &Listed, n: usize, new: usize) -> (BranchId, Of, Result<One, String>) {
        let one = &open.all[n];
        let mut read = self::one(&one.branch.name, "Ana", false, new);
        read.by = vec!["Kit".into()];
        (one.branch.id.clone(), open.of(n).unwrap(), Ok(read))
    }
    #[test]
    fn the_list_is_there_before_any_comparison_and_nothing_merges_until_then() {
        let mut open = Listed::default();
        open.list(three(), false, (1, 1), 1., true);
        let list = said(&open);
        let rows: Vec<_> = list.entries.iter().map(|entry| (&*entry.name, &*entry.aside, entry.about.starts_with("Ana · "))).collect();
        assert_eq!(rows, [("Main", "", true), ("Red Titles", "", true), ("Blue", "", true)]);
        // Its page comes up at once, and only opens it.
        open.pick(1);
        open.all[1].two.at_once();
        let page = said(&open);
        assert_eq!((page.title.as_str(), page.button.as_deref(), page.waits), ("Red Titles", Some("Open"), Waits::Other));
        assert_eq!((page.other.as_deref(), page.choices, open.all[1].new), (Some("Merge into Main"), false, 0));
        assert!(page.note.starts_with("Ana · "), "nothing is said of what Main has");
        let (id, of, read) = compared(&open, 1, 3);
        assert_eq!(open.found(&id, of, read), Some(1));
        let page = said(&open);
        assert_eq!((page.waits, page.entries[1].aside.as_str()), (Waits::No, "3 changes"));
        // There is nothing to merge after all.
        let (id, of, read) = compared(&open, 1, 0);
        open.found(&id, of, read);
        assert_eq!((said(&open).other.as_deref(), said(&open).note.as_str()), (Some("Delete"), "Main has all of it"));
    }
    #[test]
    fn what_is_found_out_goes_to_its_branch_wherever_that_is_by_then() {
        let mut open = Listed::default();
        open.list(three(), false, (1, 1), 1., true);
        open.pick(2);
        let (red, blue) = (compared(&open, 1, 3), compared(&open, 2, 1));
        // Renamed, and there is another one: those that show stay where they are.
        let mut all = three();
        all[2].name = "Night".into();
        all.insert(1, branch("11111111-0bbb-404a-ae16-8883a046ebb5", "Short", false, 4));
        assert!(open.list(all.clone(), false, (1, 1), 1., true));
        assert_eq!((names(&open), open.at, open.beside), (vec!["Main", "Red Titles", "Night", "Short"], 2, true));
        assert_eq!(open.found(&blue.0, blue.1, blue.2), Some(2));
        assert_eq!((names(&open)[2], open.all[2].new), ("Night", 1), "its new name stays");
        assert_eq!(open.next(), Some(1));
        // One goes away while it is compared, another one gets a new version.
        let short = compared(&open, 3, 7);
        all.remove(1);
        all[1].newest.id = branch(RED, "", false, 9).newest.id;
        open.list(all.clone(), false, (1, 1), 1., true);
        assert_eq!(open.found(&short.0, short.1, short.2), None);
        assert_eq!(open.found(&red.0, red.1.clone(), red.2), None, "that was of the version before");
        assert_eq!((open.all[1].new, open.next()), (0, Some(1)));
        // Opened again they stand in their own order; what is known stays.
        all.swap(1, 2);
        assert!(open.list(all, false, (1, 1), 1., false));
        assert_eq!((names(&open), open.all[1].new, open.at), (vec!["Main", "Night", "Red Titles"], 1, 1));
    }
    #[test]
    fn what_is_looked_at_is_compared_first_and_an_edit_has_it_compared_again() {
        let mut open = Listed::default();
        let mut all = three();
        (all[0].current, all[2].current) = (false, true);
        open.list(all.clone(), false, (1, 1), 1., true);
        assert_eq!(open.next(), Some(2), "the open one");
        open.pick(1);
        let mut order = vec![];
        while let Some(n) = open.next() {
            order.push(n);
            let (id, of, read) = compared(&open, n, 1);
            open.found(&id, of, read);
        }
        assert_eq!(order, [1, 2, 0]);
        // A save alone changes nothing of it.
        all[2].newest.id = branch(BLUE, "", true, 8).newest.id;
        open.list(all.clone(), false, (1, 1), 1., false);
        assert_eq!(open.next(), None);
        open.list(all, false, (1, 2), 1., false);
        assert!(open.all.iter().all(|one| one.of.is_none() && one.new == 0));
    }
    #[test]
    fn closing_it_ends_what_is_read_and_keeps_what_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let (actor, versions) = crate::versions::tests::opened(dir.path(), &crate::versions::tests::titles("Hello"));
        let mut list = Branches::new(versions.clone());
        list.open = true;
        list.known.list(three(), false, (1, 1), 1., true);
        let (id, of, read) = compared(&list.known, 2, 4);
        list.known.found(&id, of, read);
        list.known.pick(1);
        let (id, of, _) = compared(&list.known, 1, 0);
        let (_, stop) = list.finds.begin(Finding::Compared(id, of), &versions);
        assert!(list.wanted() && !stop.load(Ordering::Relaxed));
        list.put_by();
        assert!(stop.load(Ordering::Relaxed));
        assert_eq!((list.is_open(), list.known.beside, list.known.at, list.known.all[2].new), (false, false, 0, 4));
        assert!(said(&list.known).title.is_empty(), "it opens on the list");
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
        assert_eq!(said(true, false), "This deletes Golden Evening for everyone. You can bring it back until January 24, 2027.");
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
        assert_eq!(rows, [(Some("Deleted"), "Deleted by Ana · 2 hr ago"), (None, pm_environment::here!("Only on this Mac"))]);
        assert!(open.picked().is_none() && open.two(2).is_some() && open.two(3).is_none());
        // One that is open or not pushed yet says the same in its place.
        let mut open = listed(0, vec![one("Main", "Robin", true, 0), one("Night Cut", "Robin", false, 1)]);
        open.all[1].only_here = true;
        assert_eq!(said(&open).entries[1].about, pm_environment::here!("Only on this Mac"));
        let ana = Removed { id: open.all[1].branch.id.clone(), ..gone("Night Cut", Some("Ana")).branch };
        assert!(!open.lacks(&ana));
        open.say_gone(&[ana]);
        assert_eq!(said(&open).entries[1].about, "Deleted by Ana · 2 hr ago");
        // The open one is one row, and comes back from there.
        (open.all[0].branch.current, open.all[1].branch.current) = (false, true);
        open.pick(1);
        let short = said(&open);
        assert_eq!((short.entries.len(), short.note.as_str()), (2, "Deleted by Ana · 2 hr ago"));
        assert_eq!((short.button.as_deref(), short.other.as_deref()), (Some("Bring Back"), Some("Merge into Main")));
        open.all[1].new = 0;
        open.pick(1);
        assert_eq!((said(&open).button.as_deref(), said(&open).other), (Some("Bring Back"), None));
    }
}
