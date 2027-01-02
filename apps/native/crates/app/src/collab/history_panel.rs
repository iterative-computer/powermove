//! Project History…: the versions of the open project by day, each with its
//! picture, and the picked one against what it was made from. Going back is a
//! press after looking, and an edit like any other. What is read here, and
//! what going back does, is [`super::history`]'s.
//!
//! A version stays what it is, so what was found out of one stays too: the
//! list opens with that, and the rest comes into it one after another.
use super::{
    compared::{Compared, Item, Place, best_seen, small, sorted},
    finds::Finds,
    history::{self, Loaded},
    history_sheet::when,
    sync::Sync,
};
use crate::{
    review::{links, sending::own_id},
    session::Controller,
    sharing::Ask,
    versions::{State, Versions, Want},
};
use gpui::{AppContext as _, Context, WeakEntity};
use pm_cloud_client::wire::reviews::VideoState;
use pm_design::Tokens;
use pm_project_history::{ObjectId, ProjectHistory};
use pm_shell::{
    MenuEntry,
    avatar::{Avatar, Person},
    versions::{Entry, Kind, Picture, Spec, room},
};
use std::{collections::BTreeMap, sync::atomic::Ordering};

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
    /// The numbers it was sent to a review link as.
    sent: Vec<u32>,
    /// What was made from the other, once that is read.
    two: Compared,
    /// Where what it changed is seen best.
    seen: Option<(String, f64)>,
    small: Option<Picture>,
    /// That is drawn.
    drawn: bool,
}
/// Which version, and what it is compared with.
type Of = (ObjectId, Option<ObjectId>);
impl One {
    /// Nothing is known of it yet.
    fn new((id, base): Of, ratio: f64) -> Self {
        let (time, by, what) = (0, String::new(), String::new());
        Self { id, base, time, by, what, touched: None, name: None, now: false, sent: vec![], two: Compared::new(ratio), seen: None, small: None, drawn: false }
    }
    fn of(&self) -> Of {
        (self.id, self.base)
    }
    fn is_read(&self) -> bool {
        self.two.items.is_some()
    }
    /// Its small picture: of what it changed, where that is seen best.
    fn stands_for(&self, stands: f64) -> Want {
        small(State::Version(self.id), self.seen.clone(), stands)
    }
    /// Reads what it changed.
    fn read(&mut self, versions: &Versions) {
        let [was, is] = [self.base, Some(self.id)].map(|id| id.map(State::Version));
        let changes = was.as_ref().zip(is.as_ref()).and_then(|(was, is)| versions.changes(was, is).ok()).unwrap_or_default();
        let items = sorted(changes.into_iter().map(|change| Item::new(change, vec![], true)).collect());
        (self.touched, self.seen) = (Some(touched(&items)), best_seen(&items));
        self.two.read([was, is], items);
        // Its page opens on all of it, as the list has it.
        self.two.open_whole();
    }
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
    /// "Sent as V2", nothing for one that nobody was sent.
    fn sent_as(&self) -> String {
        if self.sent.is_empty() {
            return String::new();
        }
        let numbers: Vec<_> = self.sent.iter().map(|number| format!("V{number}")).collect();
        format!("Sent as {}", pm_shell::avatar::names(numbers.iter().map(String::as_str)))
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
impl Listed {
    fn place(&self, of: Of) -> Option<usize> {
        self.all.iter().position(|one| one.of() == of)
    }
    /// Has it list `all`, with what is known of those it had, and the same one
    /// picked.
    fn list(&mut self, all: Vec<One>) {
        let before: Vec<Of> = self.all.iter().map(One::of).collect();
        let mut was: BTreeMap<Of, One> = std::mem::take(&mut self.all).into_iter().map(|one| (one.of(), one)).collect();
        self.all = all.into_iter().map(|one| match was.remove(&one.of()).filter(|old| old.two.ratio == one.two.ratio || old.is_read()) {
            Some(old) => One { name: one.name, now: one.now, sent: one.sent, ..old },
            None => one,
        }).collect();
        let at = before.get(self.at).and_then(|of| self.all.iter().position(|one| one.id == of.0));
        self.picked &= at.is_some();
        self.at = at.unwrap_or(0);
        // What is still drawn is for the one that stood there.
        if !self.all.iter().map(One::of).take(before.len()).eq(before) {
            self.all.iter_mut().for_each(|one| one.two.leave_off());
        }
    }
    /// The one that is looked at and those next to it, which may be next.
    fn near(&self) -> impl Iterator<Item = usize> + use<> {
        let len = self.all.len();
        [Some(self.at), Some(self.at + 1), self.at.checked_sub(1), Some(self.at + 2)].into_iter().flatten().filter(move |n| *n < len)
    }
    /// Which one to read next, or else to draw: those near the one that is
    /// looked at, what shows of the list, and then down from there while
    /// somebody `looks`.
    fn next(&self, looks: bool) -> Option<Finding> {
        let (all, first) = (&self.all, SHOWN.min(self.all.len()));
        let read = self.near().chain(0..first).find(|n| !all[*n].is_read());
        let rest = || (0..if looks { all.len() } else { first }).find(|n| !all[*n].is_read() || !all[*n].drawn);
        read.or_else(rest).map(|n| if all[n].is_read() { Finding::Drawn(all[n].of()) } else { Finding::Read(all[n].of()) })
    }
}
/// What there is to find out next.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Finding {
    /// What a version changed.
    Read(Of),
    /// Its small picture.
    Drawn(Of),
}
/// The history, kept once it is closed.
pub struct History {
    known: Listed,
    /// Somebody looks at it.
    open: bool,
    /// Those are the versions there are.
    holds: bool,
    /// The picked one's name is being written.
    naming: bool,
    limit: usize,
    /// There are older ones than these.
    older: bool,
    /// The project uses extensions whose own versions can be gone back to.
    extensions: bool,
    /// Saves don't become versions just now.
    stuck: bool,
    versions: Versions,
    finds: Finds<Finding>,
    /// Who was sent which, as the list says it.
    sent: Sent,
    /// Reads which there are.
    listing: Option<gpui::Task<()>>,
}
impl History {
    fn new(versions: Versions) -> Self {
        Self {
            known: Listed::default(),
            open: false,
            holds: false,
            naming: false,
            limit: PAGE,
            older: false,
            extensions: false,
            stuck: false,
            versions,
            finds: Finds::default(),
            sent: Sent::new(),
            listing: None,
        }
    }
    pub(super) fn is_open(&self) -> bool {
        self.open
    }
    /// Nobody needs what is found out just now.
    pub(super) fn leave_off(&self) {
        self.finds.leave_off();
    }
    /// Nobody looks at it any more: nothing goes on for it, and it is as it
    /// opens. The pictures further down are drawn again if they are looked at.
    pub(super) fn put_by(&mut self) {
        (self.open, self.naming) = (false, false);
        self.leave_off();
        (self.known.at, self.known.picked) = (0, false);
        for (n, one) in self.known.all.iter_mut().enumerate() {
            one.two.put_by();
            if n >= SHOWN {
                (one.small, one.drawn) = (None, false);
            }
        }
    }
    /// The page that is looked at.
    pub(super) fn place(&self) -> Place {
        Place::Version(self.known.at)
    }
    pub(super) fn compared(&mut self, n: usize) -> Option<(&mut Compared, Option<Versions>, bool)> {
        let picked = self.known.picked && self.known.at == n;
        Some((&mut self.known.all.get_mut(n)?.two, Some(self.versions.clone()), picked))
    }
}

/// Which version was sent as which video, by the project's links.
type Sent = BTreeMap<ObjectId, Vec<u32>>;
fn sent(document: &str, cx: &gpui::App) -> Sent {
    let mut sent = Sent::new();
    for review in links::of(document, cx).into_iter().rev() {
        for video in review.videos.iter().filter(|video| video.state != VideoState::Withdrawn) {
            let Some(version) = &video.commit else { continue };
            let to = sent.entry(version.0).or_default();
            if !to.contains(&video.number) {
                to.push(video.number);
            }
        }
    }
    sent
}
/// The versions of the branch that is open, newest first, and whether there
/// are older ones. `behind`: the project was changed since the newest. What
/// was sent stands among them by when, though it was never saved.
fn read(history: &ProjectHistory, limit: usize, behind: bool, ratio: f64, sent: &Sent) -> Result<(Vec<One>, bool), String> {
    let said = |e: pm_project_history::Error| e.to_string();
    let sessions = history.sessions(limit).map_err(said)?;
    let names = history.names().map_err(said)?;
    let older = sessions.iter().map(|session| session.versions.len()).sum::<usize>() >= limit;
    let one = |(n, session): (usize, &pm_project_history::Session)| {
        let (newest, oldest) = (session.newest(), &session.versions[session.versions.len() - 1]);
        One {
            time: newest.time,
            by: pm_project_history::person(&newest.author).to_owned(),
            what: history::what(&newest.message),
            name: session.versions.iter().find_map(|version| names.get(&version.id)).cloned(),
            now: n == 0 && !behind,
            sent: session.versions.iter().filter_map(|version| sent.get(&version.id)).flatten().cloned().collect(),
            ..One::new((newest.id, oldest.parent), ratio)
        }
    };
    let mut all: Vec<One> = sessions.iter().enumerate().map(one).collect();
    let listed = |id: &ObjectId| sessions.iter().any(|session| session.versions.iter().any(|version| version.id == *id));
    let until = all.last().filter(|_| older).map_or(i64::MIN, |last| last.time);
    for (id, to) in sent.iter().filter(|(id, _)| !listed(id)) {
        // Sent from another Mac, it may not be here.
        let Ok(version) = history.version(*id) else { continue };
        if version.time < until {
            continue;
        }
        let at = all.partition_point(|one| one.time > version.time);
        all.insert(at, One {
            time: version.time,
            by: pm_project_history::person(&version.author).to_owned(),
            name: names.get(id).cloned(),
            sent: to.clone(),
            ..One::new((*id, version.parent), ratio)
        });
    }
    Ok((all, older))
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
/// All of the project goes back, not the change that is looked at.
const RESTORE: &str = "Restore This Version";
fn said<const N: usize>(parts: [&str; N]) -> String {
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
            aside: one.sent_as(),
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
        note: said([by, &format!("{day}, {time}"), &one.sent_as()]),
        sides: match one.base {
            Some(_) => one.two.sides("Before", caption, t),
            None => one.two.one(caption, t),
        },
        ratio: one.two.ratio,
        film: one.two.film(t),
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
        let open = self.sync.history.as_ref().is_some_and(History::is_open);
        self.host.borrow_mut().close_versions();
        if open {
            return self.leave_history(cx);
        }
        let Some(published) = self.published.clone() else { return };
        let (history, versions) = (history::of(&self.profile, &published), self.versions());
        let (Some(history), Some(versions)) = (history, versions) else { return self.say(history::NO_HISTORY.into(), cx) };
        self.sync.ahead = None;
        // That the branches close is only said later, and they'd come back.
        if let Some(branches) = &mut self.sync.branches {
            branches.put_by();
        }
        let list = self.sync.history.get_or_insert_with(|| History::new(versions));
        list.open = true;
        // Where there are others by now it waits for them.
        let newest = list.known.all.first_mut();
        list.holds = newest.as_ref().is_some_and(|one| history.head().is_ok_and(|head| head == Some(one.id)));
        if let Some(newest) = newest {
            newest.now = !published.dirty && !list.stuck;
        }
        self.show_history();
        self.draw_near(cx);
        self.list_versions(cx);
        self.name_people(cx);
    }
    /// It isn't looked at any more; what is known of it stays.
    fn leave_history(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.sync.history {
            open.put_by();
        }
        (self.sync.next, self.sync.held, self.sync.playing) = (None, None, None);
        self.look_ahead(cx);
    }
    /// The open history.
    fn history_open(&mut self) -> Option<&mut History> {
        self.sync.history.as_mut().filter(|open| open.open && open.holds)
    }
    /// The project's links changed, and with them maybe who was sent what.
    pub(crate) fn links_changed(&mut self, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else { return };
        let sent = sent(own_id(&published), cx);
        if self.history_open().is_some_and(|list| list.sent != sent) {
            self.list_versions(cx);
        }
    }
    /// Reads which versions there are, and goes on with what isn't known of
    /// them.
    pub(super) fn list_versions(&mut self, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else { return };
        let (Some(history), Some(versions)) = (history::of(&self.profile, &published), self.versions()) else { return };
        let (extensions, ratio) = (Loaded::new(self, &published), self.frame_ratio());
        let list = self.sync.history.get_or_insert_with(|| History::new(versions.clone()));
        list.versions = versions;
        let limit = list.limit;
        let sent = sent(own_id(&published), cx);
        list.sent = sent.clone();
        let work = cx.background_spawn(async move {
            let stuck = crate::mcp_services::keeper().and_then(|keeper| keeper.trouble(history.id()));
            let read = read(&history, limit, published.dirty || stuck.is_some(), ratio, &sent)?;
            Ok::<_, String>((read, !extensions.read(&history).is_empty(), stuck.map(|why| history::trouble(&why))))
        });
        // One that is still read is of before.
        list.listing = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let read = work.await;
            let _ = this.update(cx, |v, cx| {
                let Some(list) = &mut v.sync.history else { return };
                let ((all, older), extensions, stuck) = match read {
                    Ok(read) if !read.0.0.is_empty() => read,
                    read => {
                        v.known_ahead(cx);
                        if v.sync.history.as_mut().is_some_and(|list| std::mem::take(&mut list.open)) {
                            v.host.borrow_mut().close_versions();
                            v.say(read.err().unwrap_or_else(|| history::NO_HISTORY.into()), cx);
                        }
                        return;
                    }
                };
                let was = list.place();
                list.known.list(all);
                if let Some(playing) = &mut v.sync.playing {
                    playing.moves(was, list.place());
                }
                (list.older, list.extensions, list.stuck, list.holds) = (older, extensions, stuck.is_some(), true);
                if let Some(stuck) = stuck.filter(|_| list.open) {
                    v.say(stuck, cx);
                }
                v.show_history();
                v.draw_near(cx);
                v.find_versions(cx);
            });
        }));
    }
    /// Reads what the next version changed that isn't known, or draws its small
    /// picture: one thing at a time, while somebody looks or in a quiet moment
    /// before that.
    fn find_versions(&mut self, cx: &mut Context<Self>) {
        let ahead = self.sync.ahead.as_ref().filter(|ahead| ahead.is_quiet()).map(|ahead| ahead.stop.clone());
        let (stands, now) = (self.stands(), self.time());
        let Some(list) = self.sync.history.as_mut().filter(|list| list.finds.now().is_none() && (list.open || ahead.is_some())) else { return };
        let Some(next) = list.known.next(list.open) else {
            list.finds.done();
            if !list.open {
                self.known_ahead(cx);
            }
            return;
        };
        let (Finding::Read(of) | Finding::Drawn(of)) = next;
        let n = list.known.place(of).expect("a version of the list");
        let one = &list.known.all[n];
        let (versions, stop) = list.finds.begin(next, &list.versions);
        let ends = stop.clone();
        if let Finding::Drawn(_) = next {
            let want = one.stands_for(stands);
            let work = cx.background_spawn(async move { versions.frame(&want, &|| ends.load(Ordering::Relaxed)) });
            return self.when_found((work, stop), Self::finds_versions, move |v, frame, cx| {
                if let (Some(frame), Some(one)) = (frame, v.version(of)) {
                    // One that can't be drawn isn't tried again.
                    one.drawn = true;
                    if let Ok(frame) = frame {
                        one.small = Some(Picture(frame.png));
                        v.show_history();
                    }
                }
                v.find_versions(cx);
            }, cx);
        }
        let mut read = One::new(of, one.two.ratio);
        let work = cx.background_spawn(async move {
            read.read(&versions);
            // What it opens on is drawn as well, where nobody waits.
            if let Some(quiet) = ahead {
                let stop = || quiet.load(Ordering::Relaxed) || ends.load(Ordering::Relaxed);
                let _ = versions.frame(&read.stands_for(stands), &stop);
                read.two.draw_small(&versions, &stop);
                if n < 2 {
                    read.two.keep(&versions, now, room(read.two.ratio), &stop);
                }
            }
            read.small = versions.kept_frame(&read.stands_for(stands)).map(|frame| Picture(frame.png));
            read.two.stand_in(&versions);
            read
        });
        self.when_found((work, stop), Self::finds_versions, move |v, read, cx| {
            if let Some(read) = read {
                v.version_read(read, cx);
            }
            v.find_versions(cx);
        }, cx);
    }
    fn finds_versions(sync: &mut Sync) -> Option<&mut Finds<Finding>> {
        sync.history.as_mut().map(|list| &mut list.finds)
    }
    fn version(&mut self, of: Of) -> Option<&mut One> {
        let known = &mut self.sync.history.as_mut()?.known;
        known.place(of).map(|n| &mut known.all[n])
    }
    fn version_read(&mut self, read: One, cx: &mut Context<Self>) {
        let of = read.of();
        let Some(one) = self.version(of) else { return };
        (one.two, one.touched, one.seen) = (read.two, read.touched, read.seen);
        one.small = read.small.or(one.small.take());
        let n = self.sync.history.as_ref().and_then(|list| list.known.place(of));
        let Some(open) = self.history_open() else { return };
        let near = open.known.near().find(|at| Some(*at) == n);
        if open.known.picked && Some(open.known.at) == n {
            open.known.all[open.known.at].two.at_once();
        }
        self.show_history();
        if let Some(n) = near {
            self.draw_compared(Place::Version(n), cx);
        }
    }
    /// Draws what the one that is looked at opens on, and those next to it.
    fn draw_near(&mut self, cx: &mut Context<Self>) {
        let near = self.history_open().map(|open| open.known.near());
        for n in near.into_iter().flatten() {
            self.draw_compared(Place::Version(n), cx);
        }
    }
    pub(super) fn show_history(&mut self) {
        let Some(at) = self.history_open().map(|open| open.known.at) else { return };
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
    /// What was pressed in the panel.
    pub(crate) fn history_panel(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let at = args.get(1).and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        if args.first().is_some_and(|action| action == "closed") {
            return self.leave_history(cx);
        }
        let Some(open) = self.history_open() else { return };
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
                let last = at + 1 == open.known.all.len() && open.older;
                if last {
                    open.limit += PAGE;
                }
                // It is there at once, and what it changed once that is read,
                // before any picture of the list.
                open.known.all[at].two.afresh();
                open.known.all[at].two.at_once();
                if matches!((open.finds.now(), open.known.next(true)), (Some(Finding::Drawn(_)), Some(Finding::Read(_)))) {
                    open.leave_off();
                }
                self.sync.next = None;
                self.show_history();
                self.draw_near(cx);
                if last {
                    self.list_versions(cx);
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
            _ => {}
        }
    }
    fn version_menu(&mut self) {
        let Some(one) = self.history_open().map(|open| &open.known.all[open.known.at]) else { return };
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
            sent: vec![],
            two,
            seen: None,
            small: None,
            drawn: true,
        }
    }
    /// A version nothing is known of yet, over the one before it.
    fn unread(n: u8) -> One {
        let id = |n: u8| ObjectId::from_hex(format!("{n:040x}").as_bytes()).unwrap();
        One::new((id(n), Some(id(n - 1))), 1.)
    }
    fn read(one: &mut One) {
        one.two.read([None, Some(State::Version(one.id))], vec![]);
        one.touched = Some("Title".into());
    }
    #[test]
    fn what_is_known_of_a_version_stays_with_it_when_there_are_more() {
        let mut open = Listed::default();
        open.list(vec![unread(5), unread(4), unread(3)]);
        assert_eq!((open.at, open.all[0].called()), (0, String::new()), "it is listed before it is read");
        open.all.iter_mut().for_each(read);
        (open.at, open.picked) = (1, true);
        // Saved twice since, and read further down.
        open.list([7, 6, 5, 4, 3, 2].map(unread).into());
        assert_eq!((open.at, open.picked), (3, true), "the same one is looked at");
        let known: Vec<bool> = open.all.iter().map(One::is_read).collect();
        assert_eq!(known, [false, false, true, true, true, false]);
        open.list([7, 6].map(unread).into());
        assert_eq!((open.at, open.picked), (0, false), "it is gone");
    }
    #[test]
    fn what_is_looked_at_is_read_first_and_no_more_than_shows_before_that() {
        let mut open = Listed::default();
        open.list((1..=40).rev().map(unread).collect());
        let at = |open: &Listed, looks| open.next(looks).map(|next| match next {
            Finding::Read(of) => (open.place(of).unwrap(), "read"),
            Finding::Drawn(of) => (open.place(of).unwrap(), "drawn"),
        });
        (open.at, open.picked) = (20, true);
        assert_eq!(at(&open, true), Some((20, "read")));
        for n in [20, 21, 19, 22] {
            assert_eq!(at(&open, true), Some((n, "read")));
            read(&mut open.all[n]);
        }
        assert_eq!(at(&open, true), Some((0, "read")));
        open.all[..SHOWN].iter_mut().for_each(read);
        assert_eq!(at(&open, true), Some((0, "drawn")));
        open.all[..SHOWN].iter_mut().for_each(|one| one.drawn = true);
        assert_eq!((at(&open, false), at(&open, true)), (None, Some((SHOWN, "read"))));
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
        open.all[1].sent = vec![2, 1];
        let shown = spec(&open, &people, None, &t);
        assert_eq!((&*shown.entries[1].aside, &*shown.entries[0].aside), ("Sent as V2 and V1", ""));
        assert!(shown.note.ends_with(" · Sent as V2 and V1"));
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
