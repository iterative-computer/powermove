//! The project's branches: which one is open stands beside its name in the
//! titlebar, and a press there shows them all, each with its picture, who
//! worked on it last and what of it isn't in Main. All of it is from this
//! Mac's own history.
use super::{
    ask_sheet::{self, Said, Words},
    avatars,
    changes_panel::{Frame, Item, LONGEST, draw, row, side_of},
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
use pm_cloud_client::shared::Answers;
use pm_project_history::{Branch, BranchId, ProjectHistory};
use pm_shell::{
    MenuEntry,
    avatar::{Avatar, Person},
    versions::{self as shown, Group, Picture, Spec},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Of the longer side of the frames in the list, on a Retina screen.
const SMALL: u32 = 192;

struct One {
    branch: Branch,
    /// What it has that Main doesn't.
    items: Vec<Item>,
    /// Who made those, or its newest version, the last one first.
    by: Vec<String>,
    small: Option<Picture>,
}
impl One {
    /// As it is now: with what isn't saved yet where it is open.
    fn state(&self) -> State {
        if self.branch.current { State::Open } else { State::Version(self.branch.newest.id) }
    }
}
/// What the list shows, as far as it is known.
struct Listed {
    all: Vec<One>,
    at: usize,
    /// The change its picture shows.
    lit: Option<usize>,
    large: Frame,
    ratio: f64,
    /// The people of the project, by name.
    people: BTreeMap<String, Person>,
}
/// The open list of them.
pub struct Branches {
    known: Listed,
    versions: Versions,
    /// Ends what is still drawn for it.
    stop: Arc<AtomicBool>,
    turn: u64,
}
impl Drop for Branches {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
fn read(history: &ProjectHistory, versions: &Versions) -> Result<Vec<One>, String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let all = history.branches().map_err(said)?;
    let main = all.iter().find(|branch| branch.id.is_main()).map(|branch| branch.newest.id);
    let one = |branch: Branch| {
        let mut one = One { by: vec![pm_project_history::person(&branch.newest.author).to_owned()], items: vec![], small: None, branch };
        let Some(main) = main.filter(|_| !one.branch.id.is_main()) else { return Ok(one) };
        let newest = one.branch.newest.id;
        if let Some(base) = history.merge_base(main, newest).map_err(said)? {
            let changes = versions.changes(&State::Version(base), &one.state())?;
            one.items = changes.into_iter().map(|change| Item { change, by: None }).collect();
            for author in history.authors(Some(base), newest).map_err(said)?.into_values() {
                if !one.by.contains(&author) {
                    one.by.push(author);
                }
            }
        }
        Ok(one)
    };
    all.into_iter().map(one).collect()
}
fn when(branch: &Branch) -> String {
    let at = std::time::Duration::from_secs(branch.newest.time.max(0) as u64);
    crate::error_log::age(std::time::UNIX_EPOCH + at)
}
impl Listed {
    fn picked(&self) -> &One {
        &self.all[self.at]
    }
}
fn spec(open: &Listed) -> Spec {
    let list = open.all.iter().map(|one| shown::Branch {
        name: one.branch.name.clone(),
        about: format!("{}, {}", pm_project_history::person(&one.branch.newest.author), when(&one.branch)),
        aside: if one.items.is_empty() { String::new() } else { counted(one.items.len(), "change") },
        current: one.branch.current,
        picture: one.small.clone(),
    });
    let one = open.picked();
    let (main, new) = (one.branch.id.is_main(), !one.items.is_empty());
    let person = |name: &String| {
        open.people.get(name).cloned().unwrap_or_else(|| Person { name: name.clone(), avatar: Avatar::Unknown })
    };
    let rows = one.items.iter().map(|item| row(&item.change)).collect();
    Spec {
        branches: list.collect(),
        at: open.at,
        people: one.by.iter().map(person).collect(),
        title: match (main, new) {
            (true, _) => "Main".into(),
            (false, true) => format!("{} not in Main", counted(one.items.len(), "change")),
            (false, false) => "Main has all of it".into(),
        },
        aside: when(&one.branch),
        sides: vec![side_of(&one.branch.name, &open.large)],
        ratio: open.ratio,
        groups: if new { vec![Group { rows, ..Group::default() }] } else { vec![] },
        lit: open.lit,
        button: match (one.branch.current, main, new) {
            (false, ..) => Some("Open".into()),
            (true, false, true) => Some("Merge into Main".into()),
            _ => None,
        },
        other: (!one.branch.current && !main && new).then(|| "Merge into Main".into()),
        ..Spec::default()
    }
}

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
            let _ = this.update(cx, |v, _| {
                if v.sharing_name().as_deref() == Some(&*name) {
                    v.host.borrow().set_branch(branch);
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
        let picked = self.sync.branches.as_ref().map(|open| open.known.picked()).map(|one| (one.branch.clone(), !one.items.is_empty()));
        match (action, picked) {
            ("new", _) => {
                self.host.borrow_mut().close_versions();
                self.new_branch(cx);
            }
            ("pick" | "menu", Some(_)) => {
                let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known).filter(|open| at < open.all.len()) else { return };
                if open.at != at {
                    (open.at, open.lit, open.large) = (at, None, Frame::Drawing);
                    self.draw_branch(cx);
                }
                if action == "menu" {
                    self.branch_menu();
                }
            }
            ("look", Some(_)) => {
                let Some(open) = self.sync.branches.as_mut().map(|open| &mut open.known).filter(|open| open.lit != Some(at)) else { return };
                open.lit = Some(at);
                self.draw_branch(cx);
            }
            ("go", Some((branch, _))) if !branch.current => self.do_with_branch(Ask::Switch(branch.id), cx),
            ("go" | "other", Some((branch, true))) => {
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
        self.host.borrow_mut().close_versions();
        self.sync.branches = None;
        if !self.share(ask, cx) {
            self.say("Something else is going on in this project. Try again in a moment.".into(), cx);
        }
    }
    fn open_branches(&mut self, cx: &mut Context<Self>) {
        if self.host.borrow().versions_open() {
            return self.host.borrow_mut().close_versions();
        }
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        let (Some(history), Some(versions)) = (history, self.versions()) else { return };
        let mut people: BTreeMap<String, Person> = avatars::me(cx).map(|me| (me.name.clone(), me)).into_iter().collect();
        let by = self.sharing_state(cx).map(|state| state.behind.by);
        people.extend(avatars::people(&by.unwrap_or_default()).into_iter().map(|one| (one.name.clone(), one)));
        let work = {
            let versions = versions.clone();
            cx.background_spawn(async move { read(&history, &versions) })
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| match read {
                Ok(all) if !all.is_empty() => {
                    let at = all.iter().position(|one| one.branch.current).unwrap_or(0);
                    let known = Listed { all, at, lit: None, large: Frame::Drawing, ratio: v.frame_ratio(), people };
                    v.sync.branches = Some(Branches { known, versions, stop: Arc::default(), turn: 0 });
                    v.draw_branch(cx);
                    v.draw_small(cx);
                    v.name_people(cx);
                }
                Ok(_) => {}
                Err(why) => v.say(why, cx),
            });
        })
        .detach();
    }
    fn show_branches(&mut self) {
        let Some(spec) = self.sync.branches.as_ref().map(|open| spec(&open.known)) else { return };
        self.host.borrow_mut().show_versions(spec);
    }
    /// The picked branch where its lit change shows, or at the playhead.
    fn draw_branch(&mut self, cx: &mut Context<Self>) {
        let now = self.time();
        let Some(open) = &mut self.sync.branches else { return };
        let one = open.known.picked();
        let item = open.known.lit.and_then(|lit| one.items.get(lit)).cloned();
        let place = item.as_ref().and_then(|item| item.change.place.clone());
        let (composition, time) = place.map_or((None, now), |place| (Some(place.composition), place.at));
        let want = Want { state: one.state(), composition, time, longest: LONGEST };
        open.turn += 1;
        let (turn, stop, versions) = (open.turn, open.stop.clone(), open.versions.clone());
        self.show_branches();
        let work = cx.background_spawn(async move { draw(&versions, &want, item.as_ref(), &|| stop.load(Ordering::Relaxed)) });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (frame, _) = work.await;
            let _ = this.update(cx, |v, _| {
                let Some(open) = v.sync.branches.as_mut().filter(|open| open.turn == turn) else { return };
                if let Frame::Drawn(picture, _) = &frame {
                    open.known.ratio = picture.ratio().unwrap_or(open.known.ratio);
                }
                open.known.large = frame;
                v.show_branches();
            });
        })
        .detach();
    }
    /// Every branch's own small picture, one after another.
    fn draw_small(&mut self, cx: &mut Context<Self>) {
        let time = self.time();
        let Some(open) = &self.sync.branches else { return };
        let (versions, stop) = (open.versions.clone(), open.stop.clone());
        let states: Vec<State> = open.known.all.iter().map(One::state).collect();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            for (n, state) in states.into_iter().enumerate() {
                let (versions, ends) = (versions.clone(), stop.clone());
                let want = Want { state, composition: None, time, longest: SMALL };
                let drawn = cx.background_spawn(async move { versions.frame(&want, &|| ends.load(Ordering::Relaxed)) }).await;
                let shown = this.update(cx, |v, _| {
                    let Some(open) = v.sync.branches.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return false };
                    if let (Ok(frame), Some(one)) = (drawn, open.known.all.get_mut(n)) {
                        one.small = Some(Picture(frame.png));
                        v.show_branches();
                    }
                    true
                });
                if !matches!(shown, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }
    /// Has everybody's picture beside what they made.
    fn name_people(&mut self, cx: &mut Context<Self>) {
        let (Some(here), Some(open)) = (self.sharing(cx), &self.sync.branches) else { return };
        let stop = open.stop.clone();
        let work = cx.background_spawn(async move {
            here.shared(pm_compat_runner::shared_mac::By::Person, |shared| {
                let Some(link) = shared.link()? else { return Ok(vec![]) };
                Ok(shared.cloud.who_has(&link.project)?.into_iter().map(|one| avatars::person(&one.user)).collect())
            })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let Ok(people) = work.await else { return };
            let _ = this.update(cx, |v, cx| {
                let Some(open) = v.sync.branches.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                open.known.people.extend(people.iter().map(|one| (one.name.clone(), one.clone())));
                let this = cx.entity().downgrade();
                avatars::photos(&people, cx, move |cx| {
                    let _ = this.update(cx, |v, _| v.host.borrow().draw_versions_again());
                });
                v.show_branches();
            });
        })
        .detach();
    }
    fn branch_menu(&self) {
        let Some(one) = self.sync.branches.as_ref().map(|open| open.known.picked()) else { return };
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
        self.name_branch("New Branch", "Create", "", cx, |name| Ask::NewBranch(name, None));
    }
    fn name_branch(&mut self, title: &str, yes: &'static str, called: &str, cx: &mut Context<Self>, ask: impl Fn(String) -> Ask + 'static) {
        let mut name = Field::new("name", "Name", NativePiece::TextField, vec![called.to_owned()]);
        name.placeholder = Some("Red Titles");
        let mut sheet = Surface::sheet(DialogId("branch".into()), WindowId("editor".into()), title, vec![name], yes);
        if called.is_empty() {
            sheet.line = Some("Work on something without changing Main. Merge it into Main when it’s ready.".into());
        }
        if let Some(button) = sheet.buttons.iter_mut().find(|button| button.id == "apply") {
            button.enabled = !called.is_empty();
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
            format!("It goes for everyone in the project.{lost} Its versions stay in Project History, and it can be brought back there."),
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
    use pm_kernel::project_changes::{About, Change, Kind};
    use pm_project_history::{ObjectId, Version};

    fn one(name: &str, by: &str, current: bool, changes: usize) -> One {
        let id = match name {
            "Main" => BranchId::default(),
            _ => BranchId::new("7a37bb09-0bbb-404a-ae16-8883a046ebb5").unwrap(),
        };
        let none = ObjectId::from_hex("a".repeat(40).as_bytes()).unwrap();
        let newest = Version { id: none, tree: none, parent: None, author: by.into(), local: true, agent: false, time: 0, message: String::new() };
        let change = |n: usize| Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some("text".into()),
            id: n.to_string(),
            name: format!("Title {n}"),
            line: format!("Title {n}: text changed"),
            parts: vec![],
            place: None,
            spans: [None; 2],
        };
        One {
            branch: Branch { id, name: name.into(), newest, cloud: None, current, was_here: true },
            items: (0..changes).map(|n| Item { change: change(n), by: None }).collect(),
            by: vec![by.into()],
            small: None,
        }
    }
    fn listed(at: usize, all: Vec<One>) -> Listed {
        Listed { all, at, lit: None, large: Frame::Drawing, ratio: 0., people: BTreeMap::new() }
    }
    #[test]
    fn a_branch_says_what_main_lacks_and_offers_what_can_be_done_with_it() {
        let all = || vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 3)];
        let main = spec(&listed(0, all()));
        assert_eq!((main.title.as_str(), &main.button, &main.other), ("Main", &None, &None), "it is open already");
        let red = spec(&listed(1, all()));
        assert_eq!(red.title, "3 changes not in Main");
        assert_eq!((red.button.as_deref(), red.other.as_deref()), (Some("Open"), Some("Merge into Main")));
        assert_eq!(red.branches[1].aside, "3 changes");
        assert!(red.branches[1].about.starts_with("Ana, "));
        assert_eq!(red.people[0].name, "Ana");
    }
    #[test]
    fn the_open_branch_only_merges_and_one_that_is_merged_only_opens() {
        let here = spec(&listed(1, vec![one("Main", "Robin", false, 0), one("Red Titles", "Ana", true, 1)]));
        assert_eq!((here.button.as_deref(), here.other), (Some("Merge into Main"), None));
        let done = spec(&listed(1, vec![one("Main", "Robin", true, 0), one("Red Titles", "Ana", false, 0)]));
        assert_eq!((done.button.as_deref(), done.other, done.title.as_str()), (Some("Open"), None, "Main has all of it"));
        assert!(done.groups.is_empty());
    }
}
