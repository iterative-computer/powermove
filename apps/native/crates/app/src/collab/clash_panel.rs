//! What two people changed at once, a pair of pictures each: how it looks with
//! the one's and with the other's, and the person presses the one to keep.
//! It hangs from the titlebar's button and is built as the panel of a pull is.
//! Nothing is chosen until it is pressed, and what was stays chosen when the
//! panel is closed and opened again.
use super::{
    asking, avatars,
    compared::{self, Compared, Item, Place, Room},
    conflict_sheet::{Between, Clash, Key, Settled, Side},
    told::Told,
};
use crate::{
    session::Controller,
    sharing::Ask,
    versions::{State, Versions},
};
use gpui::{AppContext as _, Context, Task, WeakEntity};
use pm_cloud_client::shared::{Asked, Conflicts, Question, Sides};
use pm_design::Tokens;
use pm_kernel::project_merge::Conflict;
use pm_project_history::{Files, ProjectHistory};
use pm_shell::{
    avatar::{Person, names},
    versions::{Group, Kind, Row, Shown, Spec},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How long a choice is seen before the next clash comes.
const SEEN: Duration = Duration::from_millis(350);

/// Whose one side of a clash is, and what it goes by.
#[derive(Clone, Debug, Default, PartialEq)]
struct Whose {
    people: Vec<Person>,
    called: String,
}
/// What was chosen of the clashes of one question when its panel was closed.
pub(super) struct Chosen {
    asked: String,
    sides: Vec<Option<Side>>,
    then_push: bool,
}

pub struct Clashing {
    asked: String,
    clashes: Vec<Clash>,
    whose: Vec<[Whose; 2]>,
    chosen: Vec<Option<Side>>,
    /// The one picked, and the one whose pictures show: it follows once they
    /// are drawn.
    at: usize,
    showing: usize,
    /// Each clash's change among those compared; none for one no picture
    /// shows.
    of: Vec<Option<usize>>,
    two: Compared,
    between: Between,
    button: &'static str,
    versions: Option<Versions>,
    stop: Arc<AtomicBool>,
    /// Goes on to the next clash.
    next: Option<Task<()>>,
    ask: Ask,
    told: Told,
}
impl Drop for Clashing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Clashing {
    pub(super) fn compared(&mut self) -> (&mut Compared, Option<Versions>, bool) {
        (&mut self.two, self.versions.clone(), true)
    }
    fn look(&mut self, at: usize) {
        self.at = at.min(self.clashes.len() - 1);
        self.two.look(self.of[self.at]);
        self.follow();
    }
    fn follow(&mut self) {
        self.two.follow();
        if self.ready() {
            self.showing = self.at;
        }
    }
    /// The picked one can be shown as it is.
    fn ready(&self) -> bool {
        self.of[self.at].is_none() || self.two.ready()
    }
    /// The next one nothing was chosen for, from the picked one on.
    fn unchosen(&self) -> Option<usize> {
        let all = self.chosen.len();
        (1..=all).map(|by| (self.at + by) % all).find(|at| self.chosen[*at].is_none())
    }
}

/// What is read before anything is drawn.
struct Read {
    items: Vec<([Option<State>; 2], Item)>,
    of: Vec<Option<usize>>,
}
/// `ids`: those of the project's clashes, by clash.
fn read(versions: &Versions, three: &[Arc<Files>; 3], ids: &[Option<Vec<String>>]) -> Result<Read, String> {
    let own: Vec<Vec<String>> = ids.iter().flatten().cloned().collect();
    let (kept, others) = Versions::both_ways(three, &own)?;
    let (mut items, mut others) = (vec![], others.into_iter());
    let mut of = vec![];
    for ids in ids {
        let Some(other) = ids.as_ref().and_then(|_| others.next()) else {
            of.push(None);
            continue;
        };
        let changes = versions.changes(&kept, &other)?;
        let changes = changes.into_iter().map(|change| Item { change, by: None, mine: false }).collect();
        // The one of them that is seen best stands for it.
        let best = compared::sorted(changes).into_iter().next();
        of.push(best.is_some().then_some(items.len()));
        items.extend(best.map(|item| ([Some(kept.clone()), Some(other)], item)));
    }
    Ok(Read { items, of })
}

/// Draws the pictures of the clashes `project` between base, ours and theirs,
/// for them to be there once a merge asks.
pub(super) fn draw_first(
    versions: &Versions,
    three: &[Arc<Files>; 3],
    project: Vec<Conflict>,
    ratio: f64,
    room: Room,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<(), String> {
    let conflicts = Conflicts { project, ..Conflicts::default() };
    let ids: Vec<_> = asking::clashes(&conflicts).iter().map(project_ids).collect();
    let mut two = Compared::new(ratio);
    two.read_each(read(versions, three, &ids)?.items);
    for at in 0..two.items().len().min(FEW) {
        two.look(Some(at));
        two.keep(versions, 0., room, stop);
    }
    Ok(())
}
/// How many of them.
const FEW: usize = 3;

/// Who may have made what, and what the two sides are called.
struct Naming {
    me: Option<Person>,
    /// Who else did, by the cloud.
    by: Vec<Person>,
    /// Everybody known, by name.
    people: BTreeMap<String, Person>,
    /// The two branches of a merge.
    branches: Option<[String; 2]>,
}
impl Naming {
    /// Both sides of a clash whose file `authors` changed last.
    fn of(&self, authors: [Option<&String>; 2]) -> [Whose; 2] {
        if let Some(branches) = &self.branches {
            let face = |name: Option<&String>| name.and_then(|name| self.people.get(name)).cloned().into_iter().collect();
            return std::array::from_fn(|n| Whose { people: face(authors[n]), called: branches[n].clone() });
        }
        let me: Vec<Person> = self.me.iter().cloned().collect();
        let own = Whose { people: me.clone(), called: "You".into() };
        let theirs = authors[1].and_then(|name| self.by.iter().find(|one| one.name == *name));
        if let Some(one) = theirs {
            return [own, Whose { people: vec![one.clone()], called: one.name.clone() }];
        }
        let mine = authors[1].is_some_and(|name| self.me.as_ref().is_some_and(|me| me.name == *name));
        if mine {
            return [Whose { called: "This Mac".into(), ..own }, Whose { people: me, called: "Your Other Mac".into() }];
        }
        let called = if self.by.is_empty() { "Someone".into() } else { names(self.by.iter().map(|one| one.name.as_str())) };
        [own, Whose { people: self.by.clone(), called }]
    }
}

fn spec(open: &Clashing, t: &Tokens) -> Spec {
    let all = open.clashes.len();
    let (at, clash) = (open.showing, &open.clashes[open.showing]);
    let values = [&clash.mine, &clash.theirs];
    let shows = open.of[at].is_some();
    let mut sides = open.two.sides("", "", t);
    for (n, side) in sides.iter_mut().enumerate() {
        let (value, whose) = (values[n].clone(), &open.whose[at][n]);
        side.kept = Some(open.chosen[at] == Some([Side::Mine, Side::Theirs][n]));
        if !shows {
            side.shown = Shown::Words(value.clone());
        }
        if clash.gap.is_some() {
            side.caption = value;
            continue;
        }
        (side.people, side.caption) = (whose.people.clone(), whose.called.clone());
        // A text can be read in the pictures.
        if shows && values[0] != values[1] && clash.what != "Text" {
            let lacks = std::mem::take(&mut side.note);
            side.note = if lacks.is_empty() { value } else { format!("{value}, {lacks}") };
        }
    }
    let row = |n: usize| {
        let clash = &open.clashes[n];
        let change = open.of[n].and_then(|item| open.two.items().get(item)).map(|item| &item.change);
        let of = [Side::Mine, Side::Theirs].iter().position(|side| Some(*side) == open.chosen[n]);
        let said = of.map(|side| match clash.gap {
            Some(_) => [&clash.mine, &clash.theirs][side].clone(),
            None => open.whose[n][side].called.clone(),
        });
        let icon = match clash.keys.first() {
            _ if clash.gap.is_some() => "film.stack".into(),
            Some(Key::Font(_)) => "textformat.size".into(),
            Some(Key::Extension(_)) => "square.stack.3d.up".into(),
            _ => change.map_or("gearshape".into(), |change| compared::row(change).icon),
        };
        let (name, what) = match change {
            _ if clash.gap.is_some() => (clash.what.clone(), String::new()),
            Some(change) => (change.name.clone(), clash.what.clone()),
            None => (clash.place.clone(), clash.what.clone()),
        };
        let detail = [Some(what).filter(|what| !what.is_empty()), said].into_iter().flatten().collect::<Vec<_>>().join(" · ");
        Row { icon, name, detail }
    };
    Spec {
        kind: Kind::Clash,
        title: "Choose what to keep".into(),
        note: match &clash.gap {
            Some(gap) => open.between.about(gap),
            None if all > 1 => format!("{} of {all}", at + 1),
            // One alone has no row that names it.
            None => row(0).name,
        },
        sides,
        ratio: open.two.ratio,
        groups: (all > 1).then(|| Group { heading: None, rows: (0..all).map(row).collect() }).into_iter().collect(),
        lit: Some(open.at),
        button: Some(open.button.into()),
        waits: open.chosen.iter().any(Option::is_none),
        other: Some("Ask the Agent".into()),
        of_branch: matches!(open.ask, Ask::Merge { .. }),
        ..Spec::default()
    }
}

impl Controller {
    /// Puts the clashes `asked` is of to the person in the panel. Gives `told`
    /// back where no picture would show any of them.
    pub(super) fn open_clash(&mut self, ask: &Ask, asked: &Asked, told: Told, cx: &mut Context<Self>) -> Result<(), Told> {
        let Question::Conflicts(conflicts) = &asked.question else { return Err(told) };
        let clashes = asking::clashes(conflicts);
        #[cfg(debug_assertions)]
        let made_up = super::fake_project::project().is_some();
        #[cfg(not(debug_assertions))]
        let made_up = false;
        let history = self.published.as_ref().and_then(|published| super::history::of(&self.profile, published));
        if clashes.is_empty() || !(made_up || conflicts.sides.is_some() && !conflicts.project.is_empty() && history.is_some()) {
            return Err(told);
        }
        let versions = if made_up { None } else { self.versions() };
        let naming = self.naming(ask, history.as_ref(), cx);
        let (mut two, mut of) = (Compared::new(self.frame_ratio()), vec![None; clashes.len()]);
        if made_up {
            let items: Vec<_> = clashes.iter().map(|clash| ([None, None], made(clash))).collect();
            (of, _) = ((0..items.len()).map(Some).collect(), two.read_each(items));
        }
        let chosen = self.sync.chosen.take().filter(|was| was.asked == asked.id && was.sides.len() == clashes.len());
        self.sync.then_push |= chosen.as_ref().is_some_and(|was| was.then_push);
        let by: Vec<String> = naming.by.iter().map(|one| one.name.clone()).collect();
        let stop = Arc::new(AtomicBool::new(false));
        let mut open = Clashing {
            asked: asked.id.clone(),
            whose: clashes.iter().map(|_| naming.of([None, None])).collect(),
            chosen: chosen.map_or_else(|| vec![None; clashes.len()], |was| was.sides),
            at: 0,
            showing: 0,
            of,
            two,
            between: Between::people(&by),
            button: match ask {
                Ask::Merge { .. } => "Merge",
                _ if self.sync.then_push => "Pull and Push",
                _ => "Pull",
            },
            versions: versions.clone(),
            stop: stop.clone(),
            next: None,
            ask: ask.clone(),
            told,
            clashes,
        };
        let first = open.chosen.iter().position(Option::is_none).unwrap_or(0);
        open.look(first);
        let ids: Vec<_> = open.clashes.iter().map(project_ids).collect();
        let files = files_of(conflicts, &ids);
        self.sync.clash = Some(open);
        let (Some(versions), Some(history), Some(sides)) = (versions, history, conflicts.sides) else {
            self.show_clash();
            self.draw_compared(Place::Clash, cx);
            return Ok(());
        };
        self.open_with_pictures(Place::Clash, cx);
        let work = cx.background_spawn(async move {
            // Who changed each file last on either side.
            let authors = [sides.ours, sides.theirs].map(|to| history.authors(sides.base, to).unwrap_or_default());
            Ok::<_, String>((read(&versions, &versions.three(&sides)?, &ids)?, authors))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                let Some(open) = v.sync.clash.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                match read {
                    Ok((read, authors)) => {
                        let author = |n: usize, side: usize| authors[side].get(files[n].as_ref()?);
                        open.whose = (0..files.len()).map(|n| naming.of([0, 1].map(|side| author(n, side)))).collect();
                        open.two.read_each(read.items);
                        open.of = read.of;
                        open.look(open.at);
                    }
                    // What there is to choose is still true.
                    Err(_) => v.sync.held = None,
                }
                let people: Vec<Person> = open.whose.iter().flatten().flat_map(|whose| whose.people.iter().cloned()).collect();
                let this = cx.entity().downgrade();
                avatars::photos(&people, cx, move |cx| {
                    let _ = this.update(cx, |v, _| v.host.borrow().draw_versions_again());
                });
                v.show_clash();
                v.draw_compared(Place::Clash, cx);
            });
        })
        .detach();
        Ok(())
    }
    fn naming(&self, ask: &Ask, history: Option<&ProjectHistory>, cx: &Context<Self>) -> Naming {
        let me = avatars::me(cx);
        let by = avatars::people(&self.sharing_state(cx).map(|state| state.behind.by).unwrap_or_default());
        let mut people = self.sync.people.clone();
        people.extend(by.iter().chain(&me).map(|one| (one.name.clone(), one.clone())));
        let branches = match ask {
            Ask::Merge { from, into, .. } => history.and_then(|history| history.branches().ok()).map(|all| {
                [into, from].map(|id| all.iter().find(|one| one.id == *id).map_or_else(|| "Main".into(), |one| one.name.clone()))
            }),
            _ => None,
        };
        Naming { me, by, people, branches }
    }
    pub(super) fn show_clash(&mut self) {
        if self.held(Place::Clash) {
            return;
        }
        let Some(open) = &mut self.sync.clash else { return };
        open.follow();
        let spec = spec(open, &self.host.borrow().tokens);
        self.host.borrow_mut().show_versions(spec);
    }
    /// What was pressed in the panel.
    pub(crate) fn clash_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        let Some(open) = &mut self.sync.clash else { return };
        match args.first().and_then(|action| action.as_str()) {
            Some("look") => {
                open.next = None;
                open.look(at);
                self.show_clash();
                self.draw_compared(Place::Clash, cx);
            }
            Some("keep") => {
                open.chosen[open.showing] = Some(if at == 0 { Side::Mine } else { Side::Theirs });
                open.next = open.unchosen().map(|next| {
                    cx.spawn(async move |this: WeakEntity<Self>, cx| {
                        cx.background_executor().timer(SEEN).await;
                        let _ = this.update(cx, |v, cx| v.clash_panel(&["look".into(), next.into()], cx));
                    })
                });
                self.show_clash();
            }
            Some("go") if open.chosen.iter().all(Option::is_some) => {
                let answers = open.clashes.iter().zip(&open.chosen);
                let answers = answers.flat_map(|(clash, side)| clash.keys.iter().filter_map(move |key| Some((key.clone(), (*side)?))));
                let answers = Settled::Choices(answers.collect());
                self.clash_settled(answers, cx);
            }
            Some("other") => self.clash_settled(Settled::AskTheAgent, cx),
            Some("closed") => {
                self.sync.panel_closed = Some(std::time::Instant::now());
                self.clash_settled(Settled::NotNow, cx);
            }
            _ => {}
        }
    }
    fn clash_settled(&mut self, settled: Settled, cx: &mut Context<Self>) {
        let Some(mut open) = self.sync.clash.take() else { return };
        self.host.borrow_mut().close_versions();
        let (ask, told) = (open.ask.clone(), std::mem::take(&mut open.told));
        if matches!(settled, Settled::Choices(_)) {
            return self.telling(told, cx, |v, cx| v.conflicts_settled(ask, settled, cx));
        }
        self.sync.chosen = Some(Chosen {
            asked: open.asked.clone(),
            sides: std::mem::take(&mut open.chosen),
            then_push: self.sync.then_push,
        });
        self.conflicts_settled(ask, settled, cx);
    }
}
/// The ids of a clash in the project itself.
fn project_ids(clash: &Clash) -> Option<Vec<String>> {
    let ids = clash.keys.iter().filter_map(|key| match key {
        Key::Project(id) => Some(id.clone()),
        _ => None,
    });
    Some(ids.collect::<Vec<_>>()).filter(|ids| !ids.is_empty())
}
/// The file each is in.
fn files_of(conflicts: &Conflicts, ids: &[Option<Vec<String>>]) -> Vec<Option<String>> {
    let file = |ids: &Option<Vec<String>>| {
        let first = ids.as_ref()?.first()?;
        Some(conflicts.project.iter().find(|one| one.id == *first)?.file.clone())
    };
    ids.iter().map(file).collect()
}
/// A clash of a review launch, whose pictures are made up.
fn made(clash: &Clash) -> Item {
    use pm_kernel::project_changes::{About, Change, Kind, Shows};
    let name = clash.place.split(" · ").next().unwrap_or_default();
    Item {
        change: Change {
            kind: Kind::Changed,
            about: About::Layer,
            layer_type: Some(if name == "Logo" { "image" } else { "text" }.into()),
            id: name.into(),
            name: name.into(),
            line: format!("{name}: {}", clash.what),
            parts: vec![],
            place: None,
            spans: [Some([2., 8.]); 2],
            shows: Shows::Picture,
        },
        by: None,
        mine: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_shell::avatar::Avatar;

    fn person(name: &str) -> Person {
        Person { name: name.into(), avatar: Avatar::Unknown }
    }
    fn clashing(n: usize) -> Clashing {
        let clash = |n: usize| Clash {
            keys: vec![Key::Project(format!("{n}"))],
            place: format!("Layer {n} · Main"),
            what: "Opacity".into(),
            mine: "80%".into(),
            theirs: "45%".into(),
            gap: None,
        };
        let clashes: Vec<Clash> = (0..n).map(clash).collect();
        let mut two = Compared::new(16. / 9.);
        two.read_each(clashes.iter().map(|clash| ([None, None], made(clash))).collect());
        let naming = Naming { me: Some(person("Robin")), by: vec![person("Ana")], people: BTreeMap::new(), branches: None };
        Clashing {
            asked: "a".into(),
            whose: clashes.iter().map(|_| naming.of([None, Some(&"Ana".into())])).collect(),
            chosen: vec![None; n],
            at: 0,
            showing: 0,
            of: (0..n).map(Some).collect(),
            two,
            between: Between::people(&["Ana".into()]),
            button: "Pull",
            versions: None,
            stop: Arc::default(),
            next: None,
            ask: Ask::Finish,
            told: Told::default(),
            clashes,
        }
    }
    #[test]
    fn nothing_is_chosen_until_it_is_pressed_and_the_button_waits_for_all() {
        let t = Tokens::new(pm_design::Scheme::Light, Default::default());
        let mut open = clashing(3);
        let shown = spec(&open, &t);
        assert!(shown.waits && shown.sides.iter().all(|side| side.kept == Some(false)));
        assert_eq!(shown.sides.iter().map(|side| (&*side.caption, &*side.note)).collect::<Vec<_>>(), [("You", "80%"), ("Ana", "45%")]);
        open.chosen = vec![Some(Side::Theirs), None, Some(Side::Mine)];
        assert_eq!(open.unchosen(), Some(1));
        let shown = spec(&open, &t);
        let details: Vec<_> = shown.groups[0].rows.iter().map(|row| (&*row.name, &*row.detail)).collect();
        assert_eq!(details, [("Layer 0", "Opacity · Ana"), ("Layer 1", "Opacity"), ("Layer 2", "Opacity · You")]);
        assert!(shown.waits && shown.sides[1].kept == Some(true));
        open.chosen[1] = Some(Side::Mine);
        assert!(!spec(&open, &t).waits && open.unchosen().is_none());
        // One alone needs no list.
        assert!(spec(&clashing(1), &t).groups.is_empty());
    }
    #[test]
    fn a_press_is_of_the_clash_whose_pictures_show() {
        let mut open = clashing(2);
        open.two.pairs.insert(Some(0), Default::default());
        open.look(0);
        open.look(1);
        assert_eq!((open.at, open.showing), (1, 0));
        open.two.pairs.insert(Some(1), Default::default());
        open.follow();
        assert_eq!(open.showing, 1);
    }
    #[test]
    fn each_side_is_named_after_whoever_made_it() {
        let (robin, ana, kit) = (person("Robin"), person("Ana"), person("Kit"));
        let mut naming = Naming {
            me: Some(robin.clone()),
            by: vec![ana.clone(), kit.clone()],
            people: [("Ana".to_owned(), ana.clone())].into(),
            branches: None,
        };
        let called = |naming: &Naming, ours: Option<&str>, theirs: Option<&str>| {
            let [ours, theirs] = [ours, theirs].map(|name| name.map(str::to_owned));
            naming.of([ours.as_ref(), theirs.as_ref()]).map(|whose| (whose.called, whose.people.len()))
        };
        let is = |a: &str, n, b: &str, m| [(a.to_owned(), n), (b.to_owned(), m)];
        assert_eq!(called(&naming, None, Some("Kit")), is("You", 1, "Kit", 1));
        assert_eq!(called(&naming, None, Some("Robin")), is("This Mac", 1, "Your Other Mac", 1));
        assert_eq!(called(&naming, None, None), is("You", 1, "Ana and Kit", 2));
        naming.branches = Some(["Main".into(), "Warm Evening".into()]);
        assert_eq!(called(&naming, Some("Ana"), Some("Nobody")), is("Main", 1, "Warm Evening", 0));
    }
}
