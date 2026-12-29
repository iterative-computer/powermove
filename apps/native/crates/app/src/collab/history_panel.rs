//! Project History…: the versions of the open project by day, each with its
//! picture, and the picked one against what it was made from. Going back is a
//! press after looking, and an edit like any other. What is read here, and
//! what going back does, is [`super::history`]'s.
use super::{
    compared::{Compared, Item, Place, Room, best_seen, small, sorted},
    history::{self, Loaded},
    history_sheet::when,
};
use crate::{
    session::Controller,
    sharing::Ask,
    versions::{State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_design::Tokens;
use pm_project_history::{ObjectId, ProjectHistory};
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

/// How many versions are read at first, and again once the last are looked at.
const PAGE: usize = 240;
/// How many of them stand in the list before it is scrolled.
const SHOWN: usize = 12;

/// One version, or those one person saved close together, as the newest of them.
#[derive(Debug)]
struct One {
    id: ObjectId,
    /// What it was made from; `None` for the first there is.
    base: Option<ObjectId>,
    time: i64,
    by: String,
    /// What it was, when it was more than a save.
    what: String,
    /// The names of what it changed, what is seen best first.
    touched: Option<String>,
    /// What somebody called it.
    name: Option<String>,
    /// What the project is now.
    now: bool,
    two: Compared,
    reading: bool,
    small: Option<Picture>,
}
impl One {
    /// Its name, or else what was done, or what it changed.
    fn called(&self) -> String {
        let done = Some(&self.what).filter(|what| !what.is_empty() && !self.pulled());
        let changed = self.touched.as_ref().filter(|names| !names.is_empty());
        match (&self.name, done.or(changed), self.base) {
            (Some(name), ..) => name.clone(),
            (_, Some(what), _) => what.clone(),
            (.., None) => "First version".into(),
            _ if self.pulled() => self.what.clone(),
            // Not read yet, or nothing that stands anywhere.
            _ if self.touched.is_none() => String::new(),
            _ => "Small changes".into(),
        }
    }
    /// What going back to it is said as: by its name, or when it was made.
    fn restored(&self) -> String {
        let (time, day) = when(self.time);
        match (&self.name, day.as_str()) {
            (Some(name), _) => name.clone(),
            (_, "Today") => format!("the {time} version"),
            (_, "Yesterday") => format!("yesterday’s {time} version"),
            _ => format!("the version of {day}, {time}"),
        }
    }
    /// What others did came in with it.
    fn pulled(&self) -> bool {
        self.what.starts_with("Pulled")
    }
}
#[derive(Debug, Default)]
struct Listed {
    all: Vec<One>,
    at: usize,
    /// One is picked, and shows instead of the list.
    picked: bool,
}
/// The open history.
pub struct History {
    known: Listed,
    /// The picked one's name is being written.
    naming: bool,
    limit: usize,
    /// There are older ones than these.
    older: bool,
    /// The project uses extensions whose own versions can be gone back to.
    extensions: bool,
    versions: Versions,
    /// Ends what is still read and drawn for it.
    stop: Arc<AtomicBool>,
}
impl Drop for History {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl History {
    /// The page that is looked at.
    pub(super) fn place(&self) -> Place {
        Place::Version(self.known.at)
    }
    pub(super) fn compared(&mut self, n: usize) -> Option<(&mut Compared, Option<Versions>, bool)> {
        let picked = self.known.picked && self.known.at == n;
        Some((&mut self.known.all.get_mut(n)?.two, Some(self.versions.clone()), picked))
    }
}

/// The versions of the branch that is open, newest first, and whether there
/// are older ones. `behind`: the project was changed since the newest.
fn read(history: &ProjectHistory, limit: usize, behind: bool, ratio: f64) -> Result<(Vec<One>, bool), String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let sessions = history.sessions(limit).map_err(said)?;
    let names: BTreeMap<ObjectId, String> =
        history.entries(limit * 2).map_err(said)?.into_iter().filter_map(|entry| Some((entry.version.id, entry.name?))).collect();
    let older = sessions.iter().map(|session| session.versions.len()).sum::<usize>() >= limit;
    let one = |(n, session): (usize, &pm_project_history::Session)| {
        let (newest, oldest) = (session.newest(), &session.versions[session.versions.len() - 1]);
        One {
            id: newest.id,
            base: oldest.parent,
            time: newest.time,
            by: pm_project_history::person(&newest.author).to_owned(),
            what: history::what(&newest.message),
            touched: None,
            name: session.versions.iter().find_map(|version| names.get(&version.id)).cloned(),
            now: n == 0 && !behind,
            two: Compared::new(ratio),
            reading: false,
            small: None,
        }
    };
    Ok((sessions.iter().enumerate().map(one).collect(), older))
}

/// What `of` changed, what is seen best first.
fn changed(versions: &Versions, id: ObjectId, base: Option<ObjectId>) -> Vec<Item> {
    let changes = base.and_then(|base| versions.changes(&State::Version(base), &State::Version(id)).ok()).unwrap_or_default();
    sorted(changes.into_iter().map(|change| Item::new(change, vec![], true)).collect())
}
/// What a version is known by in the list: its small picture, of what it
/// changed where that is seen best, and the names of that.
fn stands_for(versions: &Versions, id: ObjectId, base: Option<ObjectId>, stands: f64) -> (Want, String) {
    let items = changed(versions, id, base);
    (small(State::Version(id), best_seen(&items), stands), touched(&items))
}
/// "Title", "Title and Subtitle", "Low Angle and 3 others"; nothing for
/// nothing. A clip goes without its file's ending: there is one line for it.
fn touched(items: &[Item]) -> String {
    /// Two names longer than this say more as one and a number.
    const BOTH: usize = 22;
    let short = |name: &str| match name.rsplit_once('.') {
        Some((name, end)) if !name.is_empty() && (2..=4).contains(&end.len()) && end.chars().all(|c| c.is_ascii_alphanumeric()) && end.contains(|c: char| c.is_ascii_alphabetic()) => name.to_owned(),
        _ => name.to_owned(),
    };
    let mut names: Vec<String> = vec![];
    for name in items.iter().map(|item| short(&item.change.name)) {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    match &names[..] {
        [] => String::new(),
        [one, two] if one.chars().count() + two.chars().count() > BOTH => format!("{one} and 1 other"),
        all => pm_shell::avatar::names(all.iter().map(String::as_str)),
    }
}
/// What a version's page shows of it: it opens on all of it, as the list has it.
fn compared(of: [Option<State>; 2], items: Vec<Item>, ratio: f64) -> Compared {
    let mut two = Compared::new(ratio);
    two.read(of, items);
    two.open_whole();
    two
}
/// Draws the list, and what the newest of it open on in `room`.
pub(super) fn draw_first(history: &ProjectHistory, versions: &Versions, ratio: f64, [now, stands]: [f64; 2], room: Room, stop: &(dyn Fn() -> bool + Sync)) -> Result<(), String> {
    let (all, _) = read(history, SHOWN * 2, false, ratio)?;
    for (n, one) in all.into_iter().take(SHOWN).enumerate() {
        let items = changed(versions, one.id, one.base);
        let _ = versions.frame(&small(State::Version(one.id), best_seen(&items), stands), stop);
        let two = compared([one.base.map(State::Version), Some(State::Version(one.id))], items, ratio);
        two.draw_small(versions, stop);
        if n < 2 {
            two.keep(versions, now, room, stop);
        }
        if stop() {
            break;
        }
    }
    Ok(())
}

/// All of the project goes back, not the change that is looked at.
const RESTORE: &str = "Restore This Version";
fn said(parts: [&str; 2]) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}
fn spec(open: &Listed, people: &BTreeMap<String, Person>, more: Option<String>, t: &Tokens) -> Spec {
    let mut under = String::new();
    let list = open.all.iter().map(|one| {
        let (time, day) = when(one.time);
        let heading = (day != under).then(|| day.clone());
        under = day;
        Entry {
            heading,
            name: one.called(),
            about: said([&one.by, &time]),
            aside: String::new(),
            current: one.now,
            picture: one.small.clone(),
        }
    });
    let entries = list.collect();
    let one = &open.all[open.at];
    let list = Spec { kind: Kind::History, entries, at: open.at, more, ..Spec::default() };
    if !open.picked || !one.two.shown() {
        return list;
    }
    let ((time, day), by) = (when(one.time), &one.by);
    let person = people.get(by).cloned().unwrap_or_else(|| Person { name: by.clone(), avatar: Avatar::Unknown });
    let (groups, lit) = one.two.groups(|_| pm_shell::versions::Group { heading: Some(String::new()), ..Default::default() });
    let caption = if one.now { "Now" } else { "This version" };
    Spec {
        people: vec![person],
        title: one.called(),
        note: said([by, &format!("{day}, {time}")]),
        sides: match one.base {
            Some(_) => one.two.sides("Before", caption, t),
            None => one.two.one(caption, t),
        },
        ratio: one.two.ratio,
        film: one.two.film(),
        groups,
        lit,
        button: (!one.now).then(|| RESTORE.into()),
        menu: true,
        ..list
    }
}

impl Controller {
    /// File ▸ Project History….
    pub(crate) fn project_history(&mut self, cx: &mut Context<Self>) {
        let open = self.sync.history.is_some();
        self.host.borrow_mut().close_versions();
        if open {
            return;
        }
        self.sync.ahead = None;
        self.read_history(PAGE, 0, cx);
    }
    fn read_history(&mut self, limit: usize, at: usize, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else { return };
        let (history, versions) = (history::of(&self.profile, &published), self.versions());
        let (extensions, drawn) = (Loaded::new(self, &published), versions.clone());
        let (ratio, stands) = (self.frame_ratio(), self.stands());
        let changed = published.dirty;
        let work = {
            cx.background_spawn(async move {
                let (history, versions) = (history.ok_or(history::NO_HISTORY)?, drawn.ok_or(history::NO_HISTORY)?);
                let stuck = crate::mcp_services::keeper().and_then(|keeper| keeper.trouble(history.id()));
                let mut read = read(&history, limit, changed || stuck.is_some(), ratio)?;
                for one in read.0.iter_mut().take(SHOWN) {
                    let (want, touched) = stands_for(&versions, one.id, one.base, stands);
                    one.small = versions.kept_frame(&want).map(|frame| Picture(frame.png));
                    one.touched = Some(touched);
                }
                Ok::<_, String>((read, !extensions.read(&history).is_empty(), stuck.map(|why| history::trouble(&why))))
            })
        };
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                let (((all, older), extensions, stuck), versions) = match (read, versions) {
                    (Ok(read), Some(versions)) if !read.0.0.is_empty() => (read, versions),
                    (Err(why), _) => return v.say(why, cx),
                    _ => return v.say(history::NO_HISTORY.into(), cx),
                };
                if let Some(stuck) = stuck {
                    v.say(stuck, cx);
                }
                let at = at.min(all.len() - 1);
                // Where one looked at one there are more of them now.
                let picked = v.sync.history.as_ref().is_some_and(|open| open.known.picked);
                v.sync.history = Some(History {
                    known: Listed { all, at, picked },
                    naming: false,
                    limit,
                    older,
                    extensions,
                    versions,
                    stop: Arc::default(),
                });
                v.look_at_version(cx);
                v.draw_history(cx);
                v.name_people(cx);
            });
        })
        .detach();
    }
    /// Reads what the picked version changed and the ones next to it, which
    /// may be picked next.
    fn look_at_version(&mut self, cx: &mut Context<Self>) {
        self.show_history();
        let Some(open) = &mut self.sync.history else { return };
        let at = open.known.at;
        for n in [Some(at), Some(at + 1), at.checked_sub(1), Some(at + 2)].into_iter().flatten() {
            let Some(one) = open.known.all.get_mut(n).filter(|one| !one.reading) else { continue };
            one.reading = true;
            let (is, was) = (State::Version(one.id), one.base.map(State::Version));
            let (versions, stop, ratio) = (open.versions.clone(), open.stop.clone(), one.two.ratio);
            let work = cx.background_spawn(async move {
                let changes = was.as_ref().map(|was| versions.changes(was, &is)).transpose();
                let changes = changes.unwrap_or_default().unwrap_or_default();
                let mut two = compared([was, Some(is)], changes.into_iter().map(|change| Item::new(change, vec![], true)).collect(), ratio);
                two.stand_in(&versions);
                two
            });
            cx.spawn(async move |this: WeakEntity<Self>, cx| {
                let two = work.await;
                let _ = this.update(cx, |v, cx| {
                    let Some(open) = v.sync.history.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return };
                    let picked = open.known.picked && open.known.at == n;
                    let Some(one) = open.known.all.get_mut(n) else { return };
                    one.two = two;
                    one.touched.get_or_insert_with(|| touched(one.two.items()));
                    if picked {
                        one.two.at_once();
                    }
                    v.show_history();
                    v.draw_compared(Place::Version(n), cx);
                });
            })
            .detach();
        }
        self.draw_compared(Place::Version(at), cx);
    }
    pub(super) fn show_history(&mut self) {
        let Some(at) = self.sync.history.as_ref().map(|open| open.known.at) else { return };
        if self.held(Place::Version(at)) {
            return;
        }
        self.follow_compared(Place::Version(at));
        let Some(open) = &self.sync.history else { return };
        let more = open.extensions.then(|| "Versions of Extensions…".to_owned());
        let mut spec = spec(&open.known, &self.sync.people, more, &self.host.borrow().tokens);
        spec.naming = open.naming.then_some(at);
        self.host.borrow_mut().show_versions(spec);
    }
    /// Every version's own small picture, one after another: of what it
    /// changed, where that is seen best.
    fn draw_history(&mut self, cx: &mut Context<Self>) {
        let stands = self.stands();
        let Some(open) = &self.sync.history else { return };
        let (versions, stop) = (open.versions.clone(), open.stop.clone());
        let all: Vec<_> = open.known.all.iter().map(|one| (one.id, one.base)).collect();
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            for (n, (id, base)) in all.into_iter().enumerate() {
                let (versions, ends) = (versions.clone(), stop.clone());
                let drawn = cx.background_spawn(async move {
                    let (want, touched) = stands_for(&versions, id, base, stands);
                    (versions.frame(&want, &|| ends.load(Ordering::Relaxed)), touched)
                });
                let (drawn, touched) = drawn.await;
                let shown = this.update(cx, |v, _| {
                    let Some(open) = v.sync.history.as_mut().filter(|_| !stop.load(Ordering::Relaxed)) else { return false };
                    if let Some(one) = open.known.all.get_mut(n) {
                        one.touched = Some(touched);
                        if let Ok(frame) = drawn {
                            one.small = Some(Picture(frame.png));
                        }
                        v.show_history();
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
    /// What was pressed in the panel.
    pub(crate) fn history_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        let Some(open) = &mut self.sync.history else { return };
        let picked = open.known.at;
        let (id, called) = (open.known.all[picked].id, open.known.all[picked].restored());
        match args.first().and_then(|action| action.as_str()) {
            // One is shown and another was picked since: it isn't meant for that.
            Some("go") if args.get(1).and_then(serde_json::Value::as_u64).is_some_and(|_| at != picked) => {}
            Some("menu") if at < open.known.all.len() => {
                (open.known.at, open.naming) = (at, false);
                self.show_history();
                self.version_menu();
            }
            Some("pick") if at < open.known.all.len() => {
                open.known.at = at;
                (open.known.picked, open.naming) = (true, false);
                let (last, limit) = (at + 1 == open.known.all.len() && open.older, open.limit);
                // One that isn't read yet comes up once it is.
                if let Some(one) = open.known.all.get_mut(at).filter(|one| one.two.items.is_some()) {
                    one.two.afresh();
                    one.two.at_once();
                }
                self.sync.next = None;
                self.look_at_version(cx);
                if last {
                    self.read_history(limit + PAGE, at, cx);
                }
            }
            Some("list") => {
                (open.known.picked, open.naming) = (false, false);
                self.sync.next = None;
                self.show_history();
            }
            Some("away") => self.look_away(Place::Version(picked), cx),
            Some("look") => self.look_in(Place::Version(picked), at, cx),
            Some("more") => {
                self.host.borrow_mut().close_versions();
                self.extension_history(cx);
            }
            Some("go") => {
                self.host.borrow_mut().close_versions();
                self.ask_to_restore(&id.to_string(), called, cx);
            }
            Some(how @ ("name" | "unnamed")) => {
                open.naming = how != "unnamed";
                self.show_history();
            }
            Some("named") => {
                open.naming = false;
                // As everybody will see it: one line, no longer than there is room for.
                let name = args.get(1).and_then(serde_json::Value::as_str).and_then(pm_project_history::label);
                let one = &mut open.known.all[picked];
                let other = name.is_some() && name != one.name;
                if other {
                    one.name = name.clone();
                }
                self.show_history();
                if other {
                    self.share_or_say(Ask::NameVersion(id, name), cx);
                }
            }
            Some("unname") => {
                open.known.all[picked].name = None;
                self.show_history();
                self.share_or_say(Ask::NameVersion(id, None), cx);
            }
            Some("branch") => {
                self.host.borrow_mut().close_versions();
                self.branch_from(Some(id), cx);
            }
            Some("closed") => (self.sync.history, self.sync.held) = (None, None),
            _ => {}
        }
    }
    fn version_menu(&self) {
        let Some(one) = self.sync.history.as_ref().map(|open| &open.known.all[open.known.at]) else { return };
        let mut rows = vec![];
        if !one.now {
            rows.push(MenuEntry::item(RESTORE, "version.go"));
        }
        rows.push(MenuEntry::item("New Branch from Here…", "version.branch"));
        rows.push(MenuEntry::item(if one.name.is_some() { "Rename…" } else { "Name…" }, "version.name"));
        if one.name.is_some() {
            rows.push(MenuEntry::item("Remove Name", "version.unname"));
        }
        let host = self.host.borrow();
        let (x, y) = host.pointer();
        host.context_menu(&rows, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::compared::tests::change;

    fn one(n: u8, time: i64) -> One {
        let mut two = Compared::new(16. / 9.);
        two.read([None, None], vec![Item::new(change("Title", "Title: new text", "text"), vec![], true)]);
        One {
            id: ObjectId::from_hex(format!("{n:040x}").as_bytes()).unwrap(),
            base: Some(ObjectId::from_hex(format!("{:040x}", n + 1).as_bytes()).unwrap()),
            time,
            by: "Ana".into(),
            what: String::new(),
            touched: Some("Title".into()),
            name: None,
            now: false,
            two,
            reading: true,
            small: None,
        }
    }
    #[test]
    fn versions_stand_under_their_day_and_the_newest_cant_be_gone_back_to() {
        const DAY: i64 = 86_400;
        let mut all = vec![one(1, 900 * DAY + 60), one(2, 900 * DAY), one(3, 890 * DAY)];
        all[0].now = true;
        (all[1].name, all[1].what) = (Some("First Cut".into()), "Pulled 3 changes".into());
        let mut open = Listed { all, at: 0, picked: true };
        let t = Tokens::new(pm_design::Scheme::Light, Default::default());
        let people = BTreeMap::new();
        let shown = spec(&open, &people, None, &t);
        let headings: Vec<bool> = shown.entries.iter().map(|entry| entry.heading.is_some()).collect();
        assert_eq!(headings, [true, false, true]);
        assert_eq!((shown.button, &*shown.sides[1].caption), (None, "Now"));
        // What was done stands first, and nothing says when twice.
        let time = |n: usize| when(open.all[n].time).0;
        let rows: Vec<_> = shown.entries.iter().map(|entry| (entry.name.clone(), entry.about.clone())).collect();
        let is = |name: &str, n| (name.to_owned(), format!("Ana · {}", time(n)));
        assert_eq!(rows, [is("Title", 0), is("First Cut", 1), is("Title", 2)]);
        assert!(shown.title == "Title" && shown.note.starts_with("Ana · ") && shown.note.ends_with(&time(0)));
        let called = |change: fn(&mut One)| {
            let mut one = one(4, 0);
            change(&mut one);
            one.called()
        };
        assert_eq!(called(|one| one.what = "Pulled 3 changes".into()), "Title");
        assert_eq!(called(|one| one.what = "Merged Warm Evening".into()), "Merged Warm Evening");
        assert_eq!(called(|one| (one.touched, one.base) = (Some(String::new()), None)), "First version");
        open.at = 1;
        let shown = spec(&open, &people, None, &t);
        assert_eq!((shown.button.as_deref(), &*shown.title, shown.other), (Some("Restore This Version"), "First Cut", None));
        // The first there is was made from nothing.
        open.all[1].base = None;
        assert_eq!(spec(&open, &people, None, &t).sides.len(), 1);
        // Not read yet: the list is all there is.
        open.all[1].two = Compared::new(1.);
        let shown = spec(&open, &people, None, &t);
        assert_eq!((shown.entries.len(), &*shown.title, shown.sides.len(), shown.button), (3, "", 0, None));
        // Nor is there more before one is picked.
        (open.at, open.picked) = (0, false);
        assert_eq!(&*spec(&open, &people, None, &t).title, "");
    }
    #[test]
    fn a_version_is_known_by_what_it_changed() {
        let items = |names: &[&str]| names.iter().map(|name| Item::new(change(name, "", "text"), vec![], true)).collect::<Vec<_>>();
        assert_eq!(touched(&items(&[])), "");
        assert_eq!(touched(&items(&["Title", "Title"])), "Title");
        assert_eq!(touched(&items(&["Title", "Pier", "Cranes"])), "Title and 2 others");
        assert_eq!(touched(&items(&["Low Angle.mp4", "v1.2 final", "Pier.mov"])), "Low Angle and 2 others");
        assert_eq!(touched(&items(&["Garden Theme.wav", "Behind the Tree.mp4"])), "Garden Theme and 1 other");
    }
}
