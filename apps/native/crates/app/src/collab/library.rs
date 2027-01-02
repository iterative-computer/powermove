//! Each workspace's Library as the person has it: on the workspace's page a
//! switch that keeps theirs in step on all their Macs, what waits for them
//! and what the others have; on an extension's page where it is at home, and
//! what is asked and told of what came of either. What it stands on is
//! [`crate::library_sync`].
use pm_environment::{here, words::HERE};
use super::{
    ask_sheet::{self, Part, Pick, Row, Said, Words},
    asking,
    conflict_sheet::{self, Between, Key, Settled, Side},
    extensions::called,
    person::{self, At},
    settings::{For, button, row, said},
    share_sheet::listed,
};
use crate::library_sync::{self, Ask, Done, Of, Status};
use crate::action_toast::ToastView;
use gpui::{App, AppContext as _, WeakEntity};
use pm_cloud_client::{
    library::{Answers, Asked, Kept, Question, Standing, Synced},
    person::Pair,
    shared::Extension,
    wire::{
        ExtensionCloudId, ExtensionId, Time, Uuid,
        library::{Library, LibraryLine, LibraryLink, LibraryReaders},
        people::Workspace,
    },
};
use pm_ext_history::Choice;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The card on a workspace's page.
pub(super) const EXTENSIONS: &str = "Extensions";
const SYNC: &str = "Sync Extensions on Your Computers";
const NOT_SYNCED: &str = "Not Synced";
const ANOTHER: &str = "Changes from Another Computer";
/// The rows' ids and actions start so; in an id the workspace is next.
const ID: &str = "workspaces.library.";
/// In place of the workspace, for what is about none.
const HOME: &str = "mac";

/// What the rows wait for, and what the window told of.
#[derive(Default)]
pub struct Page {
    turning: Option<(Uuid, Turning)>,
    busy: Option<String>,
    failed: Option<(String, String)>,
    told: BTreeSet<String>,
    /// What it tells now, while that is on screen.
    notice: Option<(String, WeakEntity<ToastView>)>,
}
/// The switch is over from the press on, and back if it comes to nothing.
#[derive(Clone, Copy, PartialEq)]
enum Turning {
    Asks,
    On,
    Off,
}
fn page(cx: &mut App) -> &mut Page {
    &mut cx.global_mut::<super::Collab>().library
}
pub fn changed(cx: &mut App) {
    if cx.has_global::<super::Collab>() {
        super::changed(cx);
    }
}

// ── What the rows say ───────────────────────────────────────────────────────

/// What the page of `workspace` says of its Library; `None` before anything
/// is known of it.
pub(super) fn of<'a>(workspace: &'a Workspace, cx: &'a App) -> Option<Shown<'a>> {
    let status = library_sync::status(cx)?;
    let of = status.all.get(&workspace.id)?;
    Some(Shown { workspace, of, status, page: &cx.global::<super::Collab>().library, when: &when })
}
/// The rows of the extensions' pages. Empty signed out.
pub fn rows(cx: &App) -> Vec<Value> {
    let (Some(_), Some(status)) = (person::account(cx), library_sync::status(cx)) else {
        return vec![];
    };
    let mut rows = on_pages(status);
    rows.iter_mut().for_each(|row| noted(row, cx));
    rows
}
/// Which workspaces each extension of the list is in, and those of their
/// Libraries this Mac hasn't got. Nothing signed out.
pub(super) fn placed(cx: &App) -> (Map<String, Value>, Vec<Value>) {
    match (person::account(cx), library_sync::status(cx)) {
        (Some(_), Some(status)) => places(status),
        _ => Default::default(),
    }
}
/// What the list of extensions says with nothing in it, once every workspace
/// was heard from: that none of them has any either.
pub(super) fn empty(cx: &App) -> Option<String> {
    person::account(cx).and_then(|_| nowhere(library_sync::status(cx)?))
}
fn nowhere(status: &Status) -> Option<String> {
    let mut all = status.all.values();
    let whose = match all.len() {
        0 => return None,
        1 => status.all.values().next()?.workspace.as_ref()?.name.clone(),
        _ => "any of your workspaces".into(),
    };
    let has = |library: &Library| library.extensions.iter().any(|line| line.removed.is_none());
    let none = all.all(|of| of.library().is_some_and(|library| !has(library)));
    none.then(|| format!("There are none on {HERE} or in {whose}. Anything people add to your workspaces shows up here."))
}
/// `row` as it waits, and with why it couldn't.
pub(super) fn noted(row: &mut Value, cx: &App) {
    let page = &cx.global::<super::Collab>().library;
    if page.busy.as_deref().is_some_and(|id| row["id"] == id) {
        row["disabled"] = json!(true);
    }
    if let Some((_, why)) = page.failed.as_ref().filter(|(id, _)| row["id"] == *id) {
        row["error"] = json!(why);
    }
}
#[derive(Clone, Copy)]
pub(super) struct Shown<'a> {
    workspace: &'a Workspace,
    of: &'a Of,
    status: &'a Status,
    page: &'a Page,
    when: &'a dyn Fn(i64) -> String,
}
/// A row of `workspace`'s page.
fn on(workspace: impl std::fmt::Display, id: &str, group: &str, label: &str, detail: impl Into<String>) -> Value {
    said(row(&format!("library.{workspace}.{id}"), group, label, "status"), detail)
}
/// The same on the page of the extension `id`.
fn on_page_of(id: &ExtensionId, mut row: Value) -> Value {
    row["id"] = json!(format!("{}.page", row["id"].as_str().unwrap_or_default()));
    row["section"] = json!("extensions");
    row["extension"] = json!(id);
    row["group"] = json!("Workspace");
    row
}
fn press(row: Value, action: &str, label: &str, target: impl Into<Value>) -> Value {
    button(row, &format!("library.{action}"), label, target)
}
fn names(ids: &[ExtensionId]) -> String {
    let names: Vec<String> = ids.iter().map(|id| called(id.as_str())).collect();
    listed(&names)
}
/// Who can use what is in the Library of the workspace called `name`.
fn used_by(library: Option<&Library>, name: &str, what: &str) -> String {
    match library {
        Some(library) if library.people.is_empty() => format!("Only you can use {what}."),
        _ => format!("Everyone in {name} can use {what}."),
    }
}
fn line<'a>(of: &'a Of, id: &ExtensionCloudId) -> Option<&'a LibraryLine> {
    of.library()?.extensions.iter().find(|line| line.id == *id && line.removed.is_none())
}
/// Whose the newest version of it is.
fn by(line: &LibraryLine) -> &str {
    line.by.user.as_ref().map_or("Someone", |who| who.name.as_str())
}
impl Shown<'_> {
    /// The switch and what waits.
    pub fn over(&self) -> Vec<Value> {
        let mut rows = vec![self.switch()];
        if let Some(synced) = self.of.synced.as_ref() {
            if synced.approve {
                let row = on(&self.workspace.id, "approve", EXTENSIONS, here!("Approve This Mac"), brought(&synced.waits));
                rows.push(press(row, "approve", "Approve…", Value::Null));
            }
            rows.extend(synced.asks.iter().map(|asked| asks(&self.workspace.id, asked)));
        }
        rows
    }
    /// How many of its extensions aren't on this Mac.
    fn away(&self) -> usize {
        away(self.of, &self.status.homes).count()
    }
    /// With none in it: what the person has works all the same.
    pub fn none(&self) -> Option<Value> {
        let library = self.of.library()?;
        // Its own are on their way there, or say why they aren't.
        let homes = &self.status.homes;
        let has = homes.values().any(|(_, home)| home.as_ref() == Some(&self.workspace.id));
        if has && self.of.standing() == Standing::On {
            return None;
        }
        let add = match library.people.is_empty() {
            _ if !library.included => String::new(),
            true => " Add one to keep it here.".into(),
            false => format!(" Add one to share it with everyone in {}.", self.workspace.name),
        };
        let line = format!("Your extensions still work here.{add}");
        let row = row(&format!("library.{}.none", self.workspace.id), EXTENSIONS, &line, "status");
        // Each one's own page adds it.
        Some(if add.is_empty() || homes.is_empty() { row } else { press(row, "extensions", "Show Extensions", Value::Null) })
    }
    /// Under it.
    pub fn under(&self) -> Vec<Value> {
        let Some(synced) = self.of.synced.as_ref() else { return vec![] };
        let mut rows: Vec<Value> = synced.kept.iter().map(|(id, why)| kept(&self.workspace.id, id, why)).collect();
        rows.extend(self.store(synced));
        rows.extend(self.gone(synced));
        rows
    }
    /// That it has `all`, which the list of extensions shows.
    pub fn listed(&self, all: usize) -> Value {
        let row = row(&format!("library.{}.all", self.workspace.id), EXTENSIONS, &conflict_sheet::counted(all, "Extension"), "status");
        let line = match self.away() {
            0 => String::new(),
            1 if all == 1 => here!("It isn’t on this Mac.").into(),
            1 => here!("One of them isn’t on this Mac.").into(),
            away if away == all => here!("They aren’t on this Mac.").into(),
            away => format!("{away} of them aren’t on {HERE}."),
        };
        press(said(row, line), "extensions", "Show Extensions", Value::Null)
    }
    fn switch(&self) -> Value {
        let (of, standing) = (self.of, self.of.standing());
        let on = standing != Standing::Off;
        let paid = of.library().is_none_or(|library| library.included);
        let turning = self.page.turning.as_ref().filter(|(id, _)| *id == self.workspace.id).map(|(_, turning)| *turning);
        let last = of.at.map(|at| format!("Last synced {}.", (self.when)(at)));
        let line = match standing {
            _ if turning == Some(Turning::On) => "Syncing…".into(),
            Standing::On if turning.is_none() && self.status.asked.as_ref() == Some(&self.workspace.id) => "Syncing…".into(),
            _ if of.offline => match last.filter(|_| on) {
                Some(last) => format!("Offline. {last}"),
                None => "Offline.".into(),
            },
            Standing::On => last.unwrap_or_default(),
            Standing::Paused => "Paused until the plan includes it again. Nothing is lost.".into(),
            _ if !paid => "Comes with a paid plan.".into(),
            Standing::Elsewhere => {
                let macs = of.library().map_or(&[][..], |library| &library.macs);
                let macs: Vec<&str> = macs.iter().map(|mac| mac.name.as_str()).collect();
                format!("On for {}.", listed(&macs))
            }
            Standing::Off => "Yours are then the same on all your computers.".into(),
        };
        let who = used_by(of.library(), &self.workspace.name, "these");
        let mut row = self::on(&self.workspace.id, "sync", EXTENSIONS, SYNC, format!("{who} {line}").trim_end());
        row["control"] = json!("switch");
        row["value"] = json!(turning.map_or(on, |turning| turning != Turning::Off));
        if turning.is_some() || !on && (!paid || of.library().is_none()) {
            row["disabled"] = json!(true);
        }
        if let Some(error) = &of.failed {
            row["error"] = json!(super::why(error));
        }
        row
    }
    fn store(&self, synced: &Synced) -> Vec<Value> {
        // What the Store can't name can't be shown there either.
        let known = synced.install.iter().filter_map(|item| Some((item, self.status.listed.get(&item.release)?)));
        known
            .map(|(item, listed)| {
                let id = format!("store.{}", item.release);
                let mut row = on(&self.workspace.id, &id, "Store Extensions on Your Other Computers", &listed.name, "");
                row["detail"] = Value::Null;
                press(row, "store", "Show in Store", listed.coordinate.as_str())
            })
            .collect()
    }
    fn gone(&self, synced: &Synced) -> Vec<Value> {
        let mut gone: Vec<_> = synced.gone.iter().collect();
        gone.sort_by_key(|(_, gone)| -gone.at);
        gone.into_iter()
            .map(|(id, gone)| {
                let when = first_up(&(self.when)(gone.at));
                let row = on(&self.workspace.id, &format!("gone.{id}"), "Removed on Another Computer", &gone.name, when);
                // The Store has its own.
                if gone.store { row } else { press(row, "put-back", "Put Back", id.as_str()) }
            })
            .collect()
    }
}
/// What `row`, of an extension of the Library, offers to take here. Code that
/// others pushed starts to run on this Mac with a press and never before.
fn offer(synced: &Synced, line: &LibraryLine, here: &library_sync::Homes, row: Value) -> Option<Value> {
    let target = json!([line.id, line.commit]);
    let own = line.yours.as_ref().is_some_and(|yours| yours.commit == line.commit);
    let whose = if own { "Another of your computers" } else { by(line) };
    if synced.changed.contains(&line.id) {
        return Some(press(said(row, format!("{whose} changed it.")), "take", "Update", target));
    }
    synced.elsewhere.contains(&line.id).then(|| {
        if here.contains_key(&line.extension_id) {
            return said(row, here!("That is another extension than the one on this Mac."));
        }
        let whose = if own { "another of your computers" } else { whose };
        press(said(row, format!("From {whose}. It isn’t on {HERE}.")), "take", "Add", target)
    })
}
/// Those of the Library `of` that aren't on this Mac, nor another of the name.
fn away<'a>(of: &'a Of, here: &'a library_sync::Homes) -> impl Iterator<Item = &'a LibraryLine> {
    let elsewhere = of.synced.iter().flat_map(|synced| &synced.elsewhere);
    elsewhere.filter_map(|id| line(of, id)).filter(|line| !here.contains_key(&line.extension_id))
}
/// What each extension of the list says of where it is, and those only the
/// Libraries have.
fn places(status: &Status) -> (Map<String, Value>, Vec<Value>) {
    let mut places: BTreeMap<&ExtensionId, Vec<&str>> = BTreeMap::new();
    let mut missing = BTreeMap::new();
    let heard = || status.all.values().filter_map(|of| Some((of.workspace.as_ref()?.name.as_str(), of, of.library()?)));
    for (name, of, library) in heard() {
        let has = |id: &ExtensionCloudId| line(of, id).is_some() || library.links.iter().any(|link| link.id == *id);
        let here = status.homes.iter().filter(|(_, (id, _))| has(id)).map(|(extension, _)| extension);
        for extension in here {
            places.entry(extension).or_default().push(name);
        }
        for line in away(of, &status.homes) {
            places.entry(&line.extension_id).or_default().push(name);
            missing.entry(&line.extension_id).or_insert(line);
        }
    }
    let none = status.homes.keys().filter(|_| heard().next().is_some());
    for extension in none {
        places.entry(extension).or_insert_with(|| vec![ONLY_HERE]);
    }
    let missing = missing.into_values().map(|line| {
        json!({"id": line.extension_id, "name": called(line.extension_id.as_str()), "author": by(line)})
    });
    (places.iter().map(|(id, names)| (id.to_string(), json!(names))).collect(), missing.collect())
}
/// Where each extension on this Mac is at home, what it is kept together with
/// and what others changed.
fn on_pages(status: &Status) -> Vec<Value> {
    let mut rows = vec![];
    for (name, (id, home)) in &status.homes {
        rows.extend(at_home(status, name, id, home.as_ref()));
    }
    let mut pairs = BTreeSet::new();
    for (workspace, of) in &status.all {
        let Some(synced) = of.synced.as_ref() else { continue };
        let name = of.workspace.as_ref().map_or("the workspace", |x| x.name.as_str());
        for (id, why) in &synced.kept {
            let mut row = on_page_of(id, kept(workspace, id, why));
            row["label"] = json!(NOT_SYNCED);
            rows.push(row);
        }
        for line in of.library().into_iter().flat_map(|library| &library.extensions) {
            let page = &line.extension_id;
            let label = match (synced.changed.contains(&line.id), status.homes.contains_key(page)) {
                (true, _) => "Newer Version".to_owned(),
                (_, true) => format!("Same Name in {name}"),
                _ => format!("In {name}"),
            };
            let row = on(workspace, &format!("extension.{}", line.id), "", &label, "");
            let row = offer(synced, line, &status.homes, row);
            rows.extend(row.map(|row| on_page_of(page, row)));
        }
        // Either workspace of the two tells of it.
        for link in of.library().into_iter().flat_map(|library| &library.links) {
            let pair = Pair::from(link);
            if !pairs.insert(json!(pair).to_string()) {
                continue;
            }
            let label = format!("Kept Together with {}", super::whose(&link.other.name));
            let row = on(workspace, &format!("together.{}", link.other.id), "", &label, "A change to either one reaches both.");
            rows.push(on_page_of(&link.extension_id, press(row, "keep-separate", "Keep Separate…", link.other.id.as_str())));
        }
    }
    rows
}
/// Which workspace has the extension `name`, and where else it could go.
fn at_home(status: &Status, name: &ExtensionId, id: &ExtensionCloudId, home: Option<&Uuid>) -> Vec<Value> {
    let its = home.and_then(|home| Some((home, status.all.get(home)?)));
    let mut rows = vec![];
    match its.filter(|(_, of)| line(of, id).is_some()) {
        Some((home, of)) => {
            let called = of.workspace.as_ref().map_or("your workspace", |x| x.name.as_str());
            let row = on(home, &format!("home.{id}"), "", &format!("In {called}"), used_by(of.library(), called, "it"));
            rows.push(press(row, "take-out", "Remove…", id.as_str()));
        }
        // What it is kept together with is said by itself.
        None if linked(status, id) => {}
        None => rows.push(on(HOME, &format!("home.{id}"), "", ONLY_HERE, "It’s in none of your workspaces.")),
    }
    if !could_go(status, name).is_empty() {
        let row = on(HOME, &format!("bring.{id}"), "", "Another Workspace", "Everyone there can use it then.");
        rows.push(press(row, "bring", "Add to Workspace…", id.as_str()));
    }
    rows.into_iter().map(|row| on_page_of(name, row)).collect()
}
/// Whether one of the workspaces has a copy kept together with `id`.
fn linked(status: &Status, id: &ExtensionCloudId) -> bool {
    let mut links = status.all.values().filter_map(Of::library).flat_map(|library| &library.links);
    links.any(|link| link.id == *id || link.other.id == *id)
}
/// The rows of the person's own of each of `theirs`, which the open project
/// has another of, say whose they are.
pub(super) fn yours(rows: &mut [Value], theirs: &serde_json::Map<String, Value>) {
    let own = |row: &&mut Value| row["label"] == ONLY_HERE && row["extension"].as_str().is_some_and(|name| theirs.contains_key(name));
    for row in rows.iter_mut().filter(own) {
        row["label"] = json!(here!("Yours Is on This Mac Only"));
    }
}
const ONLY_HERE: &str = here!("On This Mac Only");
/// The workspaces that have no extension called so.
fn could_go<'a>(status: &'a Status, name: &ExtensionId) -> Vec<&'a Workspace> {
    let works = |x: &&Workspace| x.deleted_at.is_none() && !x.suspended;
    let has = |of: &Of| {
        let mut lines = of.library().into_iter().flat_map(|library| &library.extensions);
        lines.any(|line| line.extension_id == *name && line.removed.is_none())
    };
    let without = status.all.values().filter(|of| of.library().is_some() && !has(of));
    without.filter_map(|of| of.workspace.as_ref()).filter(works).collect()
}
fn first_up(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}
/// What waits for the person.
fn asks(workspace: &Uuid, asked: &Asked) -> Value {
    let of = |readers: &[LibraryReaders]| -> Vec<ExtensionId> {
        let all: BTreeSet<_> = readers.iter().flat_map(|x| &x.extensions).map(|x| x.extension_id.clone()).collect();
        all.into_iter().collect()
    };
    let waits = here!("They stay on this Mac until you say yes.");
    let (label, detail, says) = match &asked.question {
        Question::Conflicts(all) => {
            let ids: Vec<_> = all.iter().map(|(extension, _)| extension.id.clone()).collect();
            ("Changed on Two Computers".to_owned(), names(&ids), "Choose…")
        }
        Question::FromMac { mac: None, extensions, .. } => (ANOTHER.into(), names(extensions), "Review…"),
        Question::FromMac { name, .. } => {
            (format!("Changes from “{name}”"), "It was let in by email, so they wait for you.".into(), "Review…")
        }
        Question::Readers(readers) => {
            (format!("Guests Would See Changes to {}", names(&of(readers))), waits.into(), "Review…")
        }
        Question::Share { extensions, people } => {
            let ids: Vec<_> = extensions.iter().map(|x| x.id.clone()).collect();
            (format!("New for Everyone in {}", people.name), format!("{}. {waits}", names(&ids)), "Review…")
        }
        // Never one of a sync's.
        Question::TurnOn { .. } | Question::Together { .. } => (SYNC.into(), String::new(), "Review…"),
    };
    press(on(workspace, &format!("asks.{}", asked.id), EXTENSIONS, &label, detail), "review", says, asked.id.as_str())
}
/// Why `id` isn't the same everywhere.
fn kept(workspace: &Uuid, id: &ExtensionId, why: &Kept) -> Value {
    let row = on(workspace, &format!("kept.{id}"), NOT_SYNCED, &called(id.as_str()), why.words());
    match why {
        Kept::Secrets(_) => press(row, "show", "Show…", id.as_str()),
        Kept::Blocked(_) => press(row, "allow", "Allow…", id.as_str()),
        _ => row,
    }
}
/// `today at 10:42 AM` and `yesterday at …`, or `Dec 3`, inside a sentence.
#[cfg(target_os = "macos")]
fn when(at: i64) -> String {
    use objc2_foundation::{NSDate, NSDateFormatter, NSDateFormatterStyle, NSFormattingContext};
    let write = |time, relative| {
        let formatter = NSDateFormatter::new();
        formatter.setDateStyle(NSDateFormatterStyle::MediumStyle);
        formatter.setTimeStyle(time);
        formatter.setDoesRelativeDateFormatting(relative);
        formatter.setFormattingContext(NSFormattingContext::MiddleOfSentence);
        formatter.stringFromDate(&NSDate::dateWithTimeIntervalSince1970(at as f64 / 1000.)).to_string()
    };
    let no_time = NSDateFormatterStyle::NoStyle;
    if write(no_time, true) == write(no_time, false) {
        return super::day(Time(at));
    }
    write(NSDateFormatterStyle::ShortStyle, true)
}
#[cfg(target_os = "linux")]
fn when(at: i64) -> String {
    use crate::platform::{Date, date};
    date(Date::InSentence, at.div_euclid(1000))
}

// ── What is asked ───────────────────────────────────────────────────────────

/// `None` for a clash, which has a sheet of its own.
fn words(question: &Question) -> Option<Words<()>> {
    let with = |mut words: Words<()>, parts: Vec<Part>| {
        words.parts.extend(parts);
        words
    };
    let (words, yes) = match question {
        Question::TurnOn { workspace, macs, extensions, reaches } => {
            let mut text = format!("Your extensions in {workspace}, and which ones you have from the Store, are kept in the cloud. A change or a removal on one computer reaches all the others.");
            if !macs.is_empty() {
                let macs: Vec<&str> = macs.iter().map(String::as_str).collect();
                let count = conflict_sheet::counted(*extensions, "extension");
                text.push_str(&format!(" It’s then on for {}. {workspace} has {count} now, and nothing is removed when it starts.", listed(&macs)));
            }
            if !reaches.people.is_empty() {
                text.push_str(&format!("\n\nEveryone in {workspace} can use them and read their code. They get your changes when they choose to."));
            }
            if !reaches.readers.is_empty() {
                text.push_str("\n\nGuests can read some of them, and get every change to those too.");
            }
            let title = format!("Keep Your Extensions in {workspace} the Same on All Your Computers?");
            (with(Words::new(title, text), asking::reached(reaches)), "Turn On")
        }
        Question::Share { extensions, people } => {
            let (what, them) = match &extensions[..] {
                [one] => (format!("“{}”", called(one.id.as_str())), "it"),
                all => (conflict_sheet::counted(all.len(), "Extension"), "them"),
            };
            let text = format!("Everyone in {} will be able to use {them} and read the code.", people.name);
            let words = Words::new(format!("Share {what} with Everyone in {}?", people.name), text);
            let rows = extensions.iter().map(|x| Row::new(called(x.id.as_str()), "", "")).collect();
            let words = if extensions.len() > 1 { words.rows(EXTENSIONS, rows) } else { words };
            (words.rows(&people.name, asking::members(&people.people)), "Share")
        }
        Question::Together { extension, reaches } => return Some(asking::keep_together(extension.as_str(), reaches, ())),
        Question::Readers(guests) => {
            let text = "They can read these extensions in your projects, and get every change to them from now on.";
            let parts = guests.iter().map(|project| {
                let mut code: Vec<String> = project.extensions.iter().map(|x| called(x.extension_id.as_str())).collect();
                code.sort_unstable();
                let mut rows = vec![Row::new(listed(&code), "", "")];
                rows.extend(asking::people(&project.guests));
                Part { heading: project.name.clone(), rows }
            });
            (with(Words::new("Let Guests See Your Changes?", text), parts.collect()), "Let Them See")
        }
        Question::FromMac { mac: None, extensions, .. } => {
            let text = "They were changed on a computer you haven’t approved. Take them only if that computer is yours.";
            let rows = extensions.iter().map(|id| Row::new(called(id.as_str()), "", "")).collect();
            (Words::new("Take These Changes from Another Computer?", text).rows("", rows), "Take Changes")
        }
        Question::FromMac { name, extensions, store, .. } => {
            let text = "It was let in by email, not from a computer you already used. If it isn’t yours, remove it under Approved Computers. If it is, everything it changes from now on comes here too.";
            let mut rows: Vec<Row> = extensions.iter().map(|id| Row::new(called(id.as_str()), "", "")).collect();
            if *store {
                rows.push(Row::new("Which Store extensions you have", "", ""));
            }
            (Words::new(format!("Take Changes from “{name}”?"), text).rows("", rows), "Take Changes")
        }
        Question::Conflicts(_) => return None,
    };
    Some(Words { yes: Some((yes, Some(()))), ..words })
}
/// The sheet that asks this opens: nothing else has to tell of it.
fn opens(asked: &Asked, cx: &mut App) {
    let page = page(cx);
    page.told.insert(asked.id.clone());
    let Some((_, notice)) = page.notice.take_if(|(key, _)| *key == asked.id) else {
        return;
    };
    for editor in crate::entry::editors(cx) {
        editor.update(cx, |v, cx| {
            if v.action_toast.take_if(|toast| toast.entity_id() == notice.entity_id()).is_some() {
                cx.notify();
            }
        });
    }
}
/// Shows what a sync asked, and syncs again with the answer.
fn ask(who: For, workspace: Uuid, asked: Asked, at: At, cx: &mut App) {
    opens(&asked, cx);
    let Some(words) = words(&asked.question) else {
        return choose(who, workspace, asked, Answers::default(), Between::macs(), at, cx);
    };
    let sync = Ask::Sync(yes(&asked));
    match asked.question {
        // They sign for whom it goes to.
        Question::Share { .. } => confirm(who, workspace, words, sync, at, cx),
        _ => ask_sheet::open(words, &at, cx, move |said, cx| {
            if said == Said::Answer(()) {
                doing(who, &workspace, sync, cx);
            }
        }),
    }
}
fn yes(asked: &Asked) -> Answers {
    Answers { yes: [asked.id.clone()].into(), ..Answers::default() }
}
/// Which side to keep of each clash; the rest goes on as `answers` has it.
fn choose(who: For, workspace: Uuid, asked: Asked, mut answers: Answers, between: Between, at: At, cx: &mut App) {
    let Question::Conflicts(all) = &asked.question else {
        return;
    };
    let clashes: Vec<_> = asking::files(all).collect();
    let prompt = settle(all.iter().map(|(extension, files)| (extension.id.as_str(), files.iter().map(|f| f.path.as_str()))));
    conflict_sheet::open(clashes, &between, &at, cx, move |settled, cx| match settled {
        Settled::NotNow => {}
        Settled::AskTheAgent => ask_the_agent(prompt, cx),
        Settled::Choices(choices) => {
            for (key, side) in choices {
                if let Key::Extension(id) = key {
                    let choice = if side == Side::Mine { Choice::Ours } else { Choice::Theirs };
                    answers.extensions.insert(id, choice);
                }
            }
            doing(who, &workspace, Ask::Sync(answers), cx);
        }
    });
}
fn settle<'a>(all: impl Iterator<Item = (&'a str, impl Iterator<Item = &'a str>)>) -> String {
    let mut text = here!("Some extensions in my Library changed on this Mac and on another computer, in the same places. Sync my Library, read both sides of each conflict, and keep whichever fits best. Ask me when it isn’t clear.\n").to_owned();
    for (id, files) in all {
        text.push_str(&format!("\n{id}: {}", files.collect::<Vec<_>>().join(", ")));
    }
    text
}
fn ask_the_agent(prompt: String, cx: &mut App) {
    if let Some(editor) = crate::entry::editors(cx).into_iter().next() {
        editor.update(cx, |v, cx| v.ask_later(&prompt, cx));
    }
}

// ── What pressing them does ─────────────────────────────────────────────────

fn begin(who: &For, cx: &mut App) {
    let page = page(cx);
    (page.busy, page.failed) = (Some(who.row().to_owned()), None);
    changed(cx);
}
/// `who` hears how it went. False: the person let it be. The switch stands
/// where the Library does again.
fn over(who: &For, done: Result<bool, String>, cx: &mut App) {
    let page = page(cx);
    (page.busy, page.turning, page.failed) = (None, None, None);
    match done {
        Ok(true) => who.told().done(Value::Null),
        Ok(false) => {}
        Err(why) => page.failed = who.failed(&why),
    }
    changed(cx);
}
/// Does `ask` for `who`, who waits meanwhile and hears why it couldn't.
fn doing(who: For, workspace: &Uuid, ask: Ask, cx: &mut App) {
    begin(&who, cx);
    library_sync::run(workspace, ask, cx, move |done, cx| {
        over(&who, done.map(|_| true).map_err(|error| super::why(&error)), cx)
    });
}
/// `doing`, for what the person signs.
fn signing(who: For, workspace: Uuid, ask: Ask, at: At, cx: &mut App) {
    person::ready(at, cx, move |ready, cx| match ready {
        Ok(()) => doing(who, &workspace, ask, cx),
        Err(why) => over(&who, Err(why), cx),
    });
}
/// `words`, whose yes the person signs as `ask`.
fn confirm(who: For, workspace: Uuid, words: Words<()>, ask: Ask, at: At, cx: &mut App) {
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if said == Said::Answer(()) {
            signing(who, workspace, ask, asks, cx);
        }
    });
}
/// Does what `ask` makes of the answers, which asks first whom it reaches:
/// once, and again only if that changed. `signs`: the person does.
fn asking_first(
    who: For,
    workspace: Uuid,
    ask: impl Fn(Answers) -> Ask + 'static,
    answers: Answers,
    signs: bool,
    at: At,
    cx: &mut App,
) {
    begin(&who, cx);
    library_sync::run(&workspace.clone(), ask(answers), cx, move |done, cx| {
        let asked = match done {
            Ok(Done::Question(asked)) => asked,
            done => return over(&who, done.map(|_| true).map_err(|error| super::why(&error)), cx),
        };
        let Some(words) = words(&asked.question) else {
            return over(&who, Ok(false), cx);
        };
        opens(&asked, cx);
        let asks = at.clone();
        ask_sheet::open(words, &at, cx, move |said, cx| {
            if said != Said::Answer(()) {
                return over(&who, Ok(false), cx);
            }
            let then = asks.clone();
            let go = move |ready, cx: &mut App| match ready {
                Ok(()) => {
                    if let Some((_, turning)) = &mut page(cx).turning {
                        *turning = Turning::On;
                    }
                    asking_first(who, workspace, ask, yes(&asked), signs, then, cx)
                }
                Err(why) => over(&who, Err(why), cx),
            };
            if signs { person::ready(asks, cx, go) } else { go(Ok(()), cx) }
        });
    });
}
/// Whether the person signs for their Libraries: from their first approved Mac
/// on.
fn signs(workspace: &Workspace, cx: &App) -> bool {
    let library = library_sync::of(&workspace.id, cx).and_then(Of::library);
    library.is_none_or(|library| !library.macs.is_empty())
}
fn turn_on(who: For, workspace: &Workspace, at: At, cx: &mut App) {
    let signs = signs(workspace, cx);
    page(cx).turning = Some((workspace.id.clone(), Turning::Asks));
    asking_first(who, workspace.id.clone(), Ask::TurnOn, Answers::default(), signs, at, cx);
}
fn turn_off(who: For, workspace: &Workspace, at: At, cx: &mut App) {
    let mut words = Words::new(
        format!("Stop Syncing {} Extensions on All Your Computers?", super::whose(&workspace.name)),
        "Every computer keeps the extensions it has, and nothing passes between them any more. What is in the workspace stays there.",
    );
    words.yes = Some(("Stop Syncing", Some(())));
    let (id, signs) = (workspace.id.clone(), signs(workspace, cx));
    let page = page(cx);
    (page.turning, page.failed) = (Some((id.clone(), Turning::Off)), None);
    changed(cx);
    // No Mac is approved: nothing passes between any yet.
    if !signs {
        return doing(who, &id, Ask::TurnOff, cx);
    }
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| match said {
        Said::Answer(()) => signing(who, id, Ask::TurnOff, asks, cx),
        _ => over(&who, Ok(false), cx),
    });
}
/// Takes the newest version of `line` here, which others made.
fn take(who: For, workspace: &Uuid, line: &LibraryLine, at: At, cx: &mut App) {
    let answers = Answers { take: [(line.id.clone(), line.commit)].into(), ..Answers::default() };
    let (workspace, line) = (workspace.clone(), line.clone());
    begin(&who, cx);
    library_sync::run(&workspace.clone(), Ask::Sync(answers.clone()), cx, move |done, cx| {
        let synced = match done {
            Ok(Done::Synced(synced)) => synced,
            done => return over(&who, done.map(|_| true).map_err(|error| super::why(&error)), cx),
        };
        let is = |(extension, _): &(Extension, _)| extension.cloud_id == line.id;
        let clash = synced.asks.into_iter().find(|x| matches!(&x.question, Question::Conflicts(all) if all.iter().any(is)));
        if let Some(asked) = clash {
            over(&who, Ok(false), cx);
            let between = Between::taking(by(&line));
            return choose(who, workspace, asked, answers, between, at, cx);
        }
        let waits = synced.changed.contains(&line.id) || synced.elsewhere.contains(&line.id);
        let why = synced.kept.get(&line.extension_id).filter(|_| waits);
        over(&who, why.map_or(Ok(true), |why| Err(why.words().to_owned())), cx);
    });
}
/// The extension `id` of this Mac, as [`Status::homes`] has it.
fn here(id: &ExtensionCloudId, cx: &App) -> Option<(ExtensionId, Option<Uuid>)> {
    let homes = &library_sync::status(cx)?.homes;
    homes.iter().find(|(_, (own, _))| own == id).map(|(name, (_, home))| (name.clone(), home.clone()))
}
/// Add to Workspace…: which one, unless `to` says or there is only one, and
/// whether the two are kept together.
fn bring(who: For, id: ExtensionCloudId, to: Option<Workspace>, together: bool, at: At, cx: &mut App) {
    let Some((name, home)) = here(&id, cx) else {
        return who.told().failed(here!("That extension isn’t on this Mac."));
    };
    let could: Vec<Workspace> = library_sync::status(cx).map_or(vec![], |x| could_go(x, &name)).into_iter().cloned().collect();
    let to = to.or_else(|| Some(could.first()?.clone()).filter(|_| could.len() == 1));
    let Some(to) = to else {
        let mut words = Words::new(format!("Add “{}” to a Workspace", called(name.as_str())), "");
        let note = |x: &Workspace| match x.members {
            0 | 1 => "Only you are in it.".to_owned(),
            n => format!("{n} people are in it, and can use it then."),
        };
        words.options = could.into_iter().map(|x| Pick { title: x.name.clone(), note: note(&x), answer: x }).collect();
        words.yes = Some(("Add", None));
        let then = at.clone();
        return ask_sheet::open(words, &at, cx, move |said, cx| {
            if let Said::Answer(to) = said {
                bring(who, id, Some(to), together, then, cx);
            }
        });
    };
    // One in no workspace goes there itself; there are no two to speak of.
    let copied = home.and_then(|home| library_sync::of(&home, cx)).is_some_and(|of| line(of, &id).is_some());
    let title = format!("Add “{}” to {}?", called(name.as_str()), to.name);
    let options = asking::together_or_not(true, false);
    let go = move |who: For, together: bool, at: At, cx: &mut App| {
        let then = at.clone();
        person::ready(at, cx, move |ready, cx| match ready {
            Ok(()) => {
                let ask = move |answers| Ask::Bring(id.clone(), together, answers);
                asking_first(who, to.id, ask, Answers::default(), true, then, cx)
            }
            Err(why) => over(&who, Err(why), cx),
        });
    };
    if !copied {
        return go(who, false, at, cx);
    }
    let mut words = Words::new(title, "It gets a copy of its own.");
    words.options = options;
    words.chosen = usize::from(!together);
    words.yes = Some(("Add", None));
    let then = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if let Said::Answer(together) = said {
            go(who, together, then, cx);
        }
    });
}
/// Remove…: out of its workspace, for everyone.
fn remove(who: For, id: ExtensionCloudId, at: At, cx: &mut App) {
    let found = here(&id, cx).and_then(|(name, home)| Some((name, library_sync::of(&home?, cx)?)));
    let Some((name, of, workspace)) = found.and_then(|(name, of)| Some((name, of, of.workspace.as_ref()?))) else {
        return who.told().failed("That extension is in no workspace.");
    };
    let alone = of.library().is_some_and(|library| library.people.is_empty());
    let text = match alone {
        true => "The workspace doesn’t have it any more.",
        false => "Nobody can add it from there any more. Who has it already keeps it.",
    };
    let mut words = Words::new(format!("Remove “{}” from {}?", called(name.as_str()), workspace.name), text);
    if of.standing() == Standing::On {
        words.options = vec![
            Pick { answer: true, title: here!("Keep It on This Mac").into(), note: "It’s then only here.".into() },
            Pick { answer: false, title: "Remove It from All Your Computers".into(), note: "It goes to each computer’s archive.".into() },
        ];
        words.yes = Some(("Remove", None));
    } else {
        words.yes = Some(("Remove", Some(true)));
    }
    let workspace = workspace.id.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if let Said::Answer(keep_here) = said {
            doing(who, &workspace, Ask::TakeOut(id, keep_here), cx);
        }
    });
}
/// A row's button or the switch. False: it is another page's.
pub fn act(input: &Value, at: &At, cx: &mut App) -> bool {
    let id = input["id"].as_str().unwrap_or_default();
    let Some(rest) = id.strip_prefix(ID) else {
        return false;
    };
    let (at, target, who) = (at.clone(), &input["target"], For::from(id));
    let extension = target.as_str().and_then(ExtensionCloudId::new);
    let action = input["action"].as_str().map(|action| action.trim_start_matches(ID));
    if let (Some("bring"), Some(extension)) = (action, &extension) {
        bring(who, extension.clone(), None, true, at, cx);
        return true;
    }
    let of = rest.split('.').next().and_then(Uuid::new).and_then(|id| library_sync::of(&id, cx));
    let Some((of, workspace)) = of.and_then(|of| Some((of, of.workspace.clone()?))) else {
        return true;
    };
    let Some(action) = action else {
        match input["value"].as_bool() {
            Some(true) => turn_on(who, &workspace, at, cx),
            Some(false) => turn_off(who, &workspace, at, cx),
            None => {}
        }
        return true;
    };
    let synced = of.synced.as_ref();
    let named = target.as_str().and_then(ExtensionId::new);
    match action {
        "approve" => approve(who, at, cx),
        // The list, of this workspace alone.
        "extensions" => {
            let page = format!("extensions:{}", workspace.name);
            let runtime = crate::entry::editors(cx).into_iter().find_map(|v| v.read(cx).builtins.runtime.clone());
            if let Some(runtime) = runtime {
                cx.background_spawn(async move {
                    if let Ok(shown) = runtime.show_section("settings", &page) {
                        let _ = shown.await;
                    }
                })
                .detach();
            }
        }
        "review" => {
            let asked = synced.and_then(|synced| synced.asks.iter().find(|asked| *target == *asked.id)).cloned();
            if let Some(asked) = asked {
                ask(who, workspace.id, asked, at, cx);
            }
        }
        "take" => {
            // As it was shown: what came since is asked about anew.
            let shown = |line: &&LibraryLine| target[0] == json!(line.id) && target[1] == json!(line.commit);
            if let Some(line) = of.library().and_then(|x| x.extensions.iter().find(shown)).cloned() {
                take(who, &workspace.id, &line, at, cx);
            }
        }
        "show" => {
            if let Some(Kept::Secrets(found)) = synced.zip(named).and_then(|(synced, id)| synced.kept.get(&id)) {
                show_secrets(&found.clone(), &at, cx);
            }
        }
        "allow" => {
            let Some((name, Kept::Blocked(version))) =
                synced.zip(named).and_then(|(synced, id)| Some((id.clone(), synced.kept.get(&id)?)))
            else {
                return true;
            };
            let mut words = Words::new(
                format!("Allow This Version of “{}”?", called(name.as_str())),
                format!("It runs again for everyone in {}, and goes to your other computers. Other blocked versions stay blocked.", workspace.name),
            );
            words.yes = Some(("Allow", Some(())));
            confirm(who, workspace.id, words, Ask::Allow(version.clone()), at, cx);
        }
        "store" => {
            let (coordinate, editor) = (target.as_str().unwrap_or_default().to_owned(), crate::entry::editors(cx).into_iter().next());
            if let Some(editor) = editor {
                editor.update(cx, |v, cx| v.open_listing(coordinate, cx));
            }
        }
        "put-back" => {
            if let Some(name) = named {
                doing(who, &workspace.id, Ask::PutBack(name), cx);
            }
        }
        "take-out" => {
            if let Some(extension) = extension {
                remove(who, extension, at, cx);
            }
        }
        "keep-separate" => {
            if let Some(extension) = extension {
                separate(who, |link| link.other.id == extension, at, cx);
            }
        }
        _ => {}
    }
    true
}
/// Keep Separate…, for the two that `is` finds.
fn separate(who: For, is: impl Fn(&LibraryLink) -> bool, at: At, cx: &mut App) {
    let mut all = library_sync::status(cx).into_iter().flat_map(|status| &status.all);
    let found = all.find_map(|(id, of)| Some((id.clone(), of.library()?.links.iter().find(|link| is(link))?.clone())));
    let Some((workspace, link)) = found else {
        return who.told().failed("That extension isn’t kept together with another workspace’s.");
    };
    let mut words = Words::new(
        format!("Keep “{}” and {} Separate?", called(link.extension_id.as_str()), super::whose(&link.other.name)),
        "Both stay as they are now. Nothing passes between them any more.",
    );
    words.yes = Some(("Keep Separate", Some(())));
    confirm(who, workspace, words, Ask::KeepSeparate(Pair::from(&link)), at, cx);
}

// ── This Mac's approval ─────────────────────────────────────────────────────

/// By workspace, what comes here once this Mac is approved.
pub(super) type Waiting = BTreeMap<Uuid, BTreeSet<ExtensionId>>;
/// The workspaces that wait for it.
pub(super) fn waiting(cx: &App) -> Waiting {
    let all = library_sync::status(cx).into_iter().flat_map(|status| &status.all);
    let waits = |of: &Of| Some(of.synced.as_ref().filter(|synced| synced.approve)?.waits.clone());
    all.filter_map(|(id, of)| Some((id.clone(), waits(of)?))).collect()
}
/// What the sheet that approves this Mac says of them.
pub(super) fn brings(waiting: &Waiting) -> String {
    let all: BTreeSet<_> = waiting.values().flatten().cloned().collect();
    if all.is_empty() { String::new() } else { brought(&all) }
}
fn brought(waits: &BTreeSet<ExtensionId>) -> String {
    match &waits.iter().cloned().collect::<Vec<_>>()[..] {
        [] => "Your extensions are then the same here as on your other computers.".into(),
        [one] => format!("{} then comes here from another of your computers.", called(one.as_str())),
        all if all.len() <= 5 => format!("{} then come here from another of your computers.", names(all)),
        all => format!("{} extensions then come here from another of your computers.", all.len()),
    }
}
/// The person approved this Mac: their Libraries go on, and what the sheet
/// named comes here without another question.
pub(super) fn approved(waiting: Waiting, cx: &mut App) {
    for (workspace, named) in waiting {
        let of = workspace.clone();
        library_sync::run(&workspace, Ask::Sync(Answers::default()), cx, move |done, cx| {
            let Ok(Done::Synced(synced)) = done else { return };
            let was_named = |asked: &&Asked| {
                let Question::FromMac { mac: None, extensions, .. } = &asked.question else { return false };
                extensions.iter().all(|id| named.contains(id))
            };
            if let Some(asked) = synced.asks.iter().find(was_named) {
                library_sync::run(&of, Ask::Sync(yes(asked)), cx, |_, _| {});
            }
        });
    }
}
/// Approve…: this Mac, for all the person's workspaces at once.
fn approve(who: For, at: At, cx: &mut App) {
    person::approve(at, cx, move |yes, cx| over(&who, yes, cx));
}
/// The person just signed in or paid: the one time this Mac asks to be
/// approved by itself, if it has to be. After that there is the row on each
/// workspace's page.
fn ask_to_approve(cx: &mut App) {
    // The first run is still going: it is asked where the person works.
    let Some(editor) = crate::entry::editors(cx).into_iter().next().map(|editor| editor.downgrade()) else {
        return;
    };
    library_sync::moment_passed(cx);
    if waiting(cx).is_empty() || !library_sync::this_mac(cx).is_some_and(|mac| mac.asks_once()) {
        return;
    }
    cx.spawn(async move |cx| {
        let at = |cx: &mut gpui::AsyncApp| editor.read_with(cx, |v, _| v.at()).ok();
        // What they signed in or paid with closes first.
        while at(cx).is_some_and(|at| crate::alert::sheet_shown(&at.window)) {
            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
        }
        if let Some(at) = at(cx) {
            cx.update(|cx| approve(For::default(), at, cx));
        }
    })
    .detach();
}

// ── What an agent prepares ──────────────────────────────────────────────────

/// Keep Separate…, for the extension `id`.
pub fn keep_separate(who: For, id: &str, at: At, cx: &mut App) {
    separate(who, |link| link.extension_id.as_str() == id, at, cx);
}
fn named(id: &str, cx: &App) -> Option<ExtensionCloudId> {
    let homes = &library_sync::status(cx)?.homes;
    homes.get(&ExtensionId::new(id)?).map(|(own, _)| own.clone())
}
/// Add to Workspace…, for the extension `id` and `workspace`.
pub fn add_to(who: For, id: &str, workspace: Workspace, together: bool, at: At, cx: &mut App) {
    match named(id, cx) {
        Some(own) => bring(who, own, Some(workspace), together, at, cx),
        None => who.told().failed(here!("That extension isn’t on this Mac.")),
    }
}
/// Remove…, for the extension `id`.
pub fn remove_from(who: For, id: &str, at: At, cx: &mut App) {
    match named(id, cx) {
        Some(own) => remove(who, own, at, cx),
        None => who.told().failed(here!("That extension isn’t on this Mac.")),
    }
}
/// `workspace`'s switch put to `on`, or the first of what waits for the person.
pub fn for_agent(on: Option<bool>, workspace: &Workspace, who: For, at: At, cx: &mut App) {
    let approves = library_sync::of(&workspace.id, cx).and_then(|of| of.synced.as_ref()).is_some_and(|synced| synced.approve);
    match on {
        Some(false) => return turn_off(who, workspace, at, cx),
        // On is what it is, and this is all it waits for.
        _ if approves => return approve(who, at, cx),
        Some(true) => return turn_on(who, workspace, at, cx),
        None => {}
    }
    let synced = library_sync::of(&workspace.id, cx).and_then(|of| of.synced.as_ref());
    match synced.and_then(|synced| synced.asks.first()).cloned() {
        Some(asked) => ask(who, workspace.id.clone(), asked, at, cx),
        None => who.told().failed("Nothing of that Library waits for an answer."),
    }
}
/// The sheet that asks before the newest version of the extension `id` that
/// others made comes here.
pub fn take_for_agent(who: For, id: &str, workspace: &Workspace, at: At, cx: &mut App) {
    let of = library_sync::of(&workspace.id, cx);
    let found = of.and_then(|of| {
        let synced = of.synced.as_ref()?;
        let waits = |line: &&LibraryLine| synced.changed.contains(&line.id) || synced.elsewhere.contains(&line.id);
        of.library()?.extensions.iter().filter(waits).find(|line| line.extension_id.as_str() == id)
    });
    let Some(line) = found.cloned() else {
        return who.told().failed(here!("That workspace has nothing new of that extension for this Mac."));
    };
    let mut words = Words::new(
        format!("Use {} “{}”?", super::whose(by(&line)), called(id)),
        here!("It then runs on this Mac like your own extensions: it can read files and run programs."),
    );
    words.yes = Some(("Use It", Some(())));
    let (workspace, then) = (workspace.id.clone(), at.clone());
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if said == Said::Answer(()) {
            take(who, &workspace, &line, then, cx);
        }
    });
}
fn show_secrets(found: &[pm_cloud_client::shared::Secret], at: &At, cx: &mut App) {
    let mut words: Words<()> = Words::new(
        "This Looks Like a Password or a Key",
        here!("The extension stays on this Mac until it’s taken out. Keep it in the extension’s settings instead. If it was ever shared, replace it."),
    )
    .rows("", asking::found(found));
    words.agent = true;
    let prompt = asking::take_out("An extension stays off my other computers because", found);
    ask_sheet::open(words, at, cx, move |said, cx| {
        if said == Said::AskTheAgent {
            ask_the_agent(prompt, cx);
        }
    });
}

// ── What it tells by itself ─────────────────────────────────────────────────

/// Says, once each, what another Mac removed here and what waits for an
/// answer. What went wrong before is over once a sync gets through. `asked`:
/// the person looks at it already.
pub fn synced(asked: bool, cx: &mut App) {
    if let Some(profile) = crate::cloud::profile(cx) {
        super::extensions::read_names(&profile);
    }
    if !cx.has_global::<super::Collab>() {
        return;
    }
    let through = |status: &Status| status.all.values().all(|of| !of.offline && of.failed.is_none());
    if library_sync::status(cx).is_some_and(through) {
        page(cx).failed = None;
    }
    changed(cx);
    if library_sync::is_moment(cx) {
        ask_to_approve(cx);
    }
    // Open projects may use other copies now, and have some to send.
    cx.defer(move |cx| {
        for editor in crate::entry::editors(cx) {
            editor.update(cx, |v, cx| {
                v.read_used(cx);
                if asked {
                    v.look_again(cx);
                }
            });
        }
    });
    if asked {
        return;
    }
    let Some((message, says, act, key)) = news(cx) else {
        return;
    };
    let Some(editor) = crate::entry::editors(cx).into_iter().next() else {
        return;
    };
    // Another toast is up, or a sheet, which may be about this: a later sync
    // tells of it.
    if editor.read(cx).action_toast.as_ref().is_some_and(|toast| toast.read(cx).live()) || sheet_up() {
        return;
    }
    page(cx).told.insert(key.clone());
    editor.update(cx, |v, cx| {
        crate::v4_native::announce(&v.host.borrow().window, &message);
        let this = cx.entity().downgrade();
        let act = move |cx: &mut App| {
            let (this, act) = (this.clone(), act.clone());
            // After the toast's own update.
            cx.defer(move |cx| {
                if let Some(at) = this.upgrade().map(|v| v.read(cx).at()) {
                    self::act(&act, &at, cx);
                }
            });
        };
        let notice = cx.new(|cx| ToastView::with_action(message, says, act, cx));
        page(cx).notice = Some((key, notice.downgrade()));
        v.action_toast = Some(notice);
        cx.notify();
    });
}
/// Whether a sheet of any window waits for the person.
#[cfg(target_os = "macos")]
fn sheet_up() -> bool {
    objc2::MainThreadMarker::new().is_some_and(|main| {
        let windows = objc2_app_kit::NSApplication::sharedApplication(main).windows();
        windows.iter().any(|window| window.attachedSheet().is_some())
    })
}
#[cfg(not(target_os = "macos"))]
fn sheet_up() -> bool {
    crate::sheets::layer::any()
}
/// What to say, the button and what it does, and what it is told by.
fn news(cx: &App) -> Option<(String, &'static str, Value, String)> {
    let told = &cx.global::<super::Collab>().library.told;
    let mut all = library_sync::status(cx)?.all.iter();
    all.find_map(|(workspace, of)| of_one(workspace, of, told))
}
fn of_one(workspace: &Uuid, of: &Of, told: &BTreeSet<String>) -> Option<(String, &'static str, Value, String)> {
    let synced = of.synced.as_ref()?;
    let pressed = |row: Value| json!({"id": row["id"], "action": row["action"], "target": row["target"]});
    for id in &synced.removed {
        let gone = synced.gone.get(id)?;
        let key = format!("{id} {}", gone.at);
        if !gone.store && !told.contains(&key) {
            let row = press(on(workspace, &format!("gone.{id}"), "", "", ""), "put-back", "", id.as_str());
            return Some((format!("“{}” was removed on another computer.", gone.name), "Put Back", pressed(row), key));
        }
    }
    if let Some(asked) = synced.asks.iter().find(|asked| !told.contains(&asked.id)) {
        let name = of.workspace.as_ref().map_or("the workspace", |x| x.name.as_str());
        let (message, says) = match &asked.question {
            Question::Conflicts(all) => match &all[..] {
                [(one, _)] => (format!("“{}” changed on two computers.", called(one.id.as_str())), "Choose…"),
                all => (format!("{} extensions changed on two computers.", all.len()), "Choose…"),
            },
            Question::FromMac { mac: None, .. } => ("Another computer has changes to your extensions.".into(), "Review…"),
            Question::FromMac { name, .. } => (format!("“{name}” has changes to your extensions."), "Review…"),
            Question::Share { .. } => (format!("New extensions wait to be shared with everyone in {name}."), "Review…"),
            _ => ("Guests would see changes to your extensions.".into(), "Review…"),
        };
        return Some((message, says, pressed(asks(workspace, asked)), asked.id.clone()));
    }
    // What others changed of what is here; what isn't is on the page.
    let changed = synced.changed.iter().filter_map(|id| line(of, id)).find(|line| !told.contains(&line.commit.to_string()))?;
    let row = on(workspace, &format!("extension.{}", changed.id), "", "", "");
    let row = press(row, "take", "", json!([changed.id, changed.commit]));
    let message = format!("{} changed “{}”.", by(changed), called(changed.extension_id.as_str()));
    Some((message, "Update", pressed(row), changed.commit.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_sync::fake::{OWN, STATES, STUDIO, id, status_of, workspace};
    fn page<T>(status: &Status, page: &Page, read: impl FnOnce(Shown) -> T) -> T {
        let studio = workspace(STUDIO);
        let of = &status.all[&studio.id];
        read(Shown { workspace: &studio, of, status, page, when: &|_| "today at 10:42 AM".into() })
    }
    /// The switch and the rest of Studio's page.
    fn rows(state: &str) -> Vec<Value> {
        page(&status_of(state), &Page::default(), |shown| [shown.over(), shown.under()].concat())
    }
    /// The switch, whether it can be pressed, and its line.
    fn switch(state: &str) -> (bool, bool, String) {
        let row = rows(state).remove(0);
        let line = row["detail"].as_str().unwrap().to_owned();
        (row["value"].as_bool().unwrap(), row["disabled"] != true, line)
    }
    fn said(rows: &[Value]) -> Vec<String> {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        rows.iter().map(|r| [&r["group"], &r["label"], &r["actionLabel"]].map(text).join(" | ")).collect()
    }
    #[test]
    fn the_switch_says_who_can_use_them_and_how_it_stands() {
        for (state, on, can, line) in [
            ("off", false, true, "Yours are then the same on all your computers."),
            ("free", false, false, "Comes with a paid plan."),
            ("elsewhere", true, true, "On for Mac Studio."),
            ("paused", true, true, "Paused until the plan includes it again. Nothing is lost."),
            ("on", true, true, "Last synced today at 10:42 AM."),
            ("offline", true, true, "Offline. Last synced today at 10:42 AM."),
        ] {
            assert_eq!(switch(state), (on, can, format!("Everyone in Studio can use these. {line}")), "{state}");
        }
        // Nobody else is in it.
        let mut status = status_of("on");
        let studio = status.all.get_mut(&id(STUDIO)).unwrap();
        studio.synced.as_mut().unwrap().library.as_mut().unwrap().people.clear();
        let row = page(&status, &Page::default(), |shown| shown.switch());
        assert!(row["detail"].as_str().unwrap().starts_with("Only you can use these. "));
        // Nothing was heard yet.
        status.all.insert(id(STUDIO), Of::default());
        assert_eq!(page(&status, &Page::default(), |shown| shown.switch())["disabled"], true);
        // Over from the press on, until it is closed; another's stays.
        for (state, turning, over) in [("off", Turning::Asks, true), ("off", Turning::On, true), ("on", Turning::Off, false)] {
            let turned = |n: u32| {
                let pressed = Page { turning: Some((id(n), turning)), ..Page::default() };
                let row = page(&status_of(state), &pressed, |shown| shown.switch());
                (row["value"] == true, row["disabled"] == true)
            };
            assert_eq!((turned(STUDIO), turned(OWN)), ((over, true), (!over, false)), "{state}");
        }
    }
    #[test]
    fn every_row_says_what_it_is_and_no_two_are_the_same() {
        let shown = |state: &str| said(&rows(state)[1..]);
        assert_eq!(shown("conflicts"), ["Extensions | Changed on Two Computers | Choose…"]);
        assert_eq!(shown("from-mac"), ["Extensions | Changes from “MacBook Air” | Review…"]);
        assert_eq!(shown("another-mac"), ["Extensions | Changes from Another Computer | Review…"]);
        // One row for it, however often the sheet was closed.
        for (state, says) in [
            ("approve", "Kinetic Type and Soft Glow then come here from another of your computers."),
            ("elsewhere", "Your extensions are then the same here as on your other computers."),
        ] {
            assert_eq!(shown(state), [pm_environment::here!("Extensions | Approve This Mac | Approve…")]);
            assert_eq!(rows(state)[1]["detail"], says);
        }
        assert_eq!(shown("readers"), ["Extensions | Guests Would See Changes to Soft Glow | Review…"]);
        assert_eq!(shown("share"), ["Extensions | New for Everyone in Studio | Review…"]);
        assert_eq!(shown("store"), ["Store Extensions on Your Other Computers | Film Grain | Show in Store"]);
        assert_eq!(shown("removed"), [
            "Removed on Another Computer | Soft Glow | Put Back",
            "Removed on Another Computer | Film Grain | ",
        ]);
        let kept = shown("stays-here");
        assert_eq!(kept.len(), 4);
        assert!(kept.contains(&"Not Synced | Stock Search | Show…".into()));
        for state in STATES {
            let rows = [rows(state), on_pages(&status_of(state))].concat();
            let ids: BTreeSet<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
            assert_eq!(ids.len(), rows.len(), "{state}");
            assert!(ids.iter().all(|id| id.starts_with(ID)));
        }
    }
    #[test]
    fn a_question_is_told_of_until_it_was() {
        let (studio, status) = (workspace(STUDIO).id, status_of("share"));
        let told = |told| of_one(&studio, &status.all[&studio], &told);
        let (message, says, _, key) = told(BTreeSet::new()).unwrap();
        assert_eq!((message.as_str(), says), ("New extensions wait to be shared with everyone in Studio.", "Review…"));
        assert!(told([key].into()).is_none_or(|(next, ..)| next != message));
    }
    #[test]
    fn an_empty_library_says_what_the_person_has_still_works() {
        let none = |status: &Status| {
            let row = page(status, &Page::default(), |shown| shown.none());
            row.map(|row| [&row["label"], &row["actionLabel"]].map(|v| v.as_str().unwrap_or_default().to_owned()).join(" | "))
        };
        // Its own are on their way there.
        let mut status = status_of("on");
        assert_eq!(none(&status), None);
        let still = "Your extensions still work here.";
        assert_eq!(none(&status_of("off")).unwrap(), format!("{still} Add one to share it with everyone in Studio. | Show Extensions"));
        assert_eq!(none(&status_of("free")).unwrap(), format!("{still} | "));
        status.homes.clear();
        assert_eq!(none(&status).unwrap(), format!("{still} Add one to share it with everyone in Studio. | "));
        let studio = status.all.get_mut(&id(STUDIO)).unwrap();
        studio.synced.as_mut().unwrap().library.as_mut().unwrap().people.clear();
        assert_eq!(none(&status).unwrap(), format!("{still} Add one to keep it here. | "));
    }
    #[test]
    fn an_empty_list_says_where_there_are_none() {
        assert_eq!(nowhere(&status_of("others")), None);
        let studio = || {
            let mut studio = status_of("others").all.remove(&id(STUDIO)).unwrap();
            studio.synced.as_mut().unwrap().library.as_mut().unwrap().extensions.clear();
            studio
        };
        let says = |whose: &str| format!("There are none on {HERE} or in {whose}. Anything people add to your workspaces shows up here.");
        let mut status = Status::default();
        assert_eq!(nowhere(&status), None);
        status.all.insert(id(STUDIO), studio());
        assert_eq!(nowhere(&status), Some(says("Studio")));
        status.all.insert(id(OWN), studio());
        assert_eq!(nowhere(&status), Some(says("any of your workspaces")));
        // One that wasn't heard from may have some.
        status.all.insert(id(OWN), Of::default());
        assert_eq!(nowhere(&status), None);
    }
    #[test]
    fn what_others_made_comes_with_a_press() {
        let line = |status: &Status, extension: &str| {
            let rows = on_pages(status);
            let row = rows.iter().find(|row| row["extension"] == extension && row["id"].as_str().unwrap().contains(".extension."));
            row.map(|row| [&row["label"], &row["detail"], &row["actionLabel"]].map(|v| v.as_str().unwrap_or_default().to_owned()).join(" | "))
        };
        let others = status_of("others");
        assert_eq!(line(&others, "soft-glow").unwrap(), "Newer Version | Ana Reyes changed it. | Update");
        assert_eq!(line(&others, "kinetic-type").unwrap(), pm_environment::here!("In Studio | From Ana Reyes. It isn’t on this Mac. | Add"));
        assert_eq!((line(&others, "paper-tear"), line(&status_of("on"), "soft-glow")), (None, None));
        // The list has it, and says where everything is.
        let (at, away) = places(&others);
        let said = |id: &str| at.get(id).cloned().unwrap_or_default();
        assert_eq!((said("soft-glow"), said("kinetic-type"), said("light-leaks")), (json!(["Studio"]), json!(["Studio"]), json!([ONLY_HERE])));
        assert_eq!(away, [json!({"id": "kinetic-type", "name": "Kinetic Type", "author": "Ana Reyes"})]);
        let all = |status: &Status, all: usize| {
            let row = page(status, &Page::default(), |shown| shown.listed(all));
            [&row["label"], &row["detail"], &row["actionLabel"]].map(|v| v.as_str().unwrap().to_owned()).join(" | ")
        };
        assert_eq!(all(&others, 3), pm_environment::here!("3 Extensions | One of them isn’t on this Mac. | Show Extensions"));
        assert_eq!(all(&status_of("on"), 1), "1 Extension |  | Show Extensions");
        // One of that name is here already, and this isn't it.
        let mut status = status_of("others");
        status.homes.insert(ExtensionId::new("kinetic-type").unwrap(), (ExtensionCloudId::new(format!("ext_{}", id(99))).unwrap(), None));
        assert!(line(&status, "kinetic-type").unwrap().starts_with("Same Name in Studio | ") && places(&status).1.is_empty());
        // Nothing was heard of any workspace.
        status.all.clear();
        assert!(places(&status).0.is_empty());
        // Told of once, by who made it.
        let studio = &status_of("others").all[&id(STUDIO)];
        let (text, says, act, key) = of_one(&id(STUDIO), studio, &BTreeSet::new()).unwrap();
        assert_eq!((&*text, says, &act["action"]), ("Ana Reyes changed “Soft Glow”.", "Update", &json!("workspaces.library.take")));
        assert!(of_one(&id(STUDIO), studio, &[key].into()).is_none());
    }
    #[test]
    fn an_extensions_page_says_where_it_is_and_where_else_it_could_go() {
        let on_page = |state: &str, extension: &str| {
            let rows: Vec<Value> = on_pages(&status_of(state)).into_iter().filter(|row| row["extension"] == extension).collect();
            assert!(rows.iter().all(|row| row["section"] == "extensions"));
            said(&rows)
        };
        assert_eq!(on_page("on", "soft-glow"), ["Workspace | In Studio | Remove…"]);
        assert_eq!(on_page("others", "soft-glow"), ["Workspace | In Studio | Remove…", "Workspace | Newer Version | Update"]);
        assert_eq!(on_page("on", "light-leaks"), [pm_environment::here!("Workspace | On This Mac Only | "), "Workspace | Another Workspace | Add to Workspace…"]);
        assert_eq!(on_page("others", "kinetic-type"), ["Workspace | In Studio | Add"]);
        assert!(on_page("together", "soft-glow").contains(&"Workspace | Kept Together with Studio’s | Keep Separate…".into()));
        // One that is kept together with a workspace's copy isn't alone here.
        let mut status = status_of("together");
        let kept = status.homes.get_mut(&ExtensionId::new("soft-glow").unwrap()).unwrap();
        kept.1 = None;
        let rows: Vec<Value> = on_pages(&status).into_iter().filter(|row| row["extension"] == "soft-glow").collect();
        assert!(rows.iter().all(|row| row["label"] != ONLY_HERE) && !rows.is_empty(), "{rows:?}");
        // Beside another workspace's of that name, it says whose it is.
        let mut rows = on_pages(&status_of("on"));
        yours(&mut rows, json!({"light-leaks": "Long Way"}).as_object().unwrap());
        assert!(rows.iter().any(|row| row["extension"] == "light-leaks" && row["label"] == pm_environment::here!("Yours Is on This Mac Only")));
        assert!(on_page("stays-here", "old-grain").contains(&"Workspace | Not Synced | Allow…".into()));
    }
    #[test]
    fn an_older_day_is_written_without_its_time() {
        let now = pm_kernel::locks::now_ms() as i64;
        let older = now - 9 * 24 * 60 * 60 * 1000;
        assert_eq!(when(older), super::super::day(Time(older)));
        assert_ne!(when(now), super::super::day(Time(now)));
    }
    #[test]
    fn a_question_names_the_macs_and_everyone_it_reaches() {
        let status = status_of("readers");
        let studio = &status.all[&id(STUDIO)];
        let Question::Readers(guests) = &studio.synced.as_ref().unwrap().asks[0].question else { panic!() };
        let mut reaches = studio.library().unwrap().reaches("Studio");
        reaches.readers = guests.clone();
        let question = Question::TurnOn { workspace: "Studio".into(), macs: vec!["Mac Studio".into()], extensions: 12, reaches: reaches.clone() };
        let shown = words(&question).unwrap();
        assert!(shown.text.contains("It’s then on for Mac Studio. Studio has 12 extensions now"));
        assert!(shown.text.contains("Everyone in Studio can use them"));
        let parts: Vec<_> = shown.parts.iter().map(|part| (part.heading.as_str(), part.rows.len())).collect();
        assert_eq!(parts, [("Studio", 3), ("Spring Campaign", 1)]);
        let alone = words(&Question::TurnOn { workspace: "Mine".into(), macs: vec![], extensions: 0, reaches: Default::default() }).unwrap();
        assert!(alone.parts.is_empty() && !alone.text.contains("It’s then on") && !alone.text.contains("Everyone"));
        let both = words(&Question::Together { extension: guests[0].extensions[0].extension_id.clone(), reaches }).unwrap();
        assert_eq!((both.parts.len(), both.yes), (2, Some(("Keep Together", Some(())))));
        let status = status_of("share");
        let shared = words(&status.all[&id(STUDIO)].synced.as_ref().unwrap().asks[0].question).unwrap();
        assert_eq!((&*shared.title, shared.parts[0].rows.len()), ("Share “Light Leaks” with Everyone in Studio?", 3));
        assert_eq!(shared.parts[0].rows[2].value, "Invited");
    }
}
