//! The person's own Library, the same on all their Macs, as Settings has it:
//! a switch and what waits on Settings › Account, a card on the page of an
//! extension it has something to say of, and what is asked and told of what
//! other Macs did. What it stands on is [`crate::library_sync`].
use super::{
    ask_sheet::{self, Part, Row, Said, Words},
    asking::{self, people},
    conflict_sheet::{self, Between, Key, Settled, Side},
    extensions::called,
    person::{self, At},
    settings::{For, button, row, said},
    share_sheet::listed,
};
use crate::library_sync::{self, Ask, Done, Status};
use gpui::{App, AppContext as _};
use pm_cloud_client::{
    library::{Answers, Asked, Kept, Question, Standing, Synced},
    wire::{ExtensionCloudId, ExtensionId, Time, library::{Library, LibraryLink, LibraryReaders}},
};
use pm_ext_history::Choice;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SYNC: &str = "Library on All Your Macs";
const NOT_SYNCED: &str = "Not Synced";
/// The rows' ids and actions start so.
const ID: &str = "workspaces.library.";

/// What the rows wait for, and what the window told of.
#[derive(Default)]
pub struct Page {
    turning: Option<Turning>,
    busy: Option<String>,
    failed: Option<(String, String)>,
    told: BTreeSet<String>,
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

/// Settings › Account's rows and those of the extensions' pages. Empty signed
/// out.
pub fn rows(cx: &App) -> Vec<Value> {
    let (Some(_), Some(status)) = (person::account(cx), library_sync::status(cx)) else {
        return vec![];
    };
    let page = &cx.global::<super::Collab>().library;
    let mut rows = Shown { status, page, when: &when }.rows();
    for row in &mut rows {
        let is = |id: &str| row["id"] == id;
        let busy = page.busy.as_deref().is_some_and(is);
        let failed = page.failed.as_ref().filter(|(id, _)| is(id));
        if busy {
            row["disabled"] = json!(true);
        }
        if let Some((_, why)) = failed {
            row["error"] = json!(why);
        }
    }
    rows
}
struct Shown<'a> {
    status: &'a Status,
    page: &'a Page,
    when: &'a dyn Fn(i64) -> String,
}
/// A row of Settings › Account.
fn account(id: &str, group: &str, label: &str, detail: impl Into<String>) -> Value {
    let mut row = said(row(&format!("library.{id}"), group, label, "status"), detail);
    row["section"] = json!("account");
    row
}
/// The same on the page of the extension `id`.
fn on_page_of(id: &ExtensionId, mut row: Value) -> Value {
    row["id"] = json!(format!("{}.page", row["id"].as_str().unwrap_or_default()));
    row["section"] = json!("extensions");
    row["extension"] = json!(id);
    row["group"] = json!("Library");
    row
}
fn press(row: Value, action: &str, label: &str, target: impl Into<Value>) -> Value {
    button(row, &format!("library.{action}"), label, target)
}
fn names(ids: &[ExtensionId]) -> String {
    let names: Vec<String> = ids.iter().map(|id| called(id.as_str())).collect();
    listed(&names)
}
impl Shown<'_> {
    fn library(&self) -> Option<&Library> {
        self.status.synced.as_ref()?.library.as_ref()
    }
    fn rows(&self) -> Vec<Value> {
        let mut rows = vec![self.switch()];
        if let Some(synced) = self.status.synced.as_ref() {
            rows.extend(synced.asks.iter().map(asks));
            for (id, kept) in &synced.kept {
                let row = self::kept(id, kept);
                let mut on_page = on_page_of(id, row.clone());
                on_page["label"] = json!(NOT_SYNCED);
                rows.extend([on_page, row]);
            }
            rows.extend(self.store(synced));
            rows.extend(self.gone(synced));
        }
        rows.extend(self.library().into_iter().flat_map(|library| &library.links).map(together));
        rows
    }
    fn switch(&self) -> Value {
        let (status, standing) = (self.status, self.status.standing());
        let on = matches!(standing, Standing::On | Standing::Paused);
        let paid = self.library().is_none_or(|library| library.included);
        let last = status.at.map(|at| format!("Last synced {}.", (self.when)(at)));
        let line = match standing {
            _ if self.page.turning == Some(Turning::On) => "Syncing…".into(),
            Standing::On if status.asked && self.page.turning.is_none() => "Syncing…".into(),
            _ if status.offline => match last.filter(|_| on) {
                Some(last) => format!("Offline. {last}"),
                None => "Offline.".into(),
            },
            Standing::On => last.unwrap_or_default(),
            Standing::Paused => "Paused until your plan includes it again. Nothing is lost.".into(),
            _ if !paid => "Comes with a paid plan.".into(),
            Standing::Elsewhere => {
                let macs = self.library().map_or(&[][..], |library| &library.macs);
                let macs: Vec<&str> = macs.iter().map(|mac| mac.name.as_str()).collect();
                format!("On for {}, not for this Mac.", listed(&macs))
            }
            Standing::Off => "Your own extensions, the same on every Mac you turn this on for.".into(),
        };
        let mut row = account("sync", SYNC, SYNC, line);
        row["control"] = json!("switch");
        row["value"] = json!(self.page.turning.map_or(on, |turning| turning != Turning::Off));
        if self.page.turning.is_some() || !on && (!paid || self.library().is_none()) {
            row["disabled"] = json!(true);
        }
        if let Some(error) = &status.failed {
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
                let mut row = account(&id, "Store Extensions on Your Other Macs", &listed.name, "");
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
                let when = (self.when)(gone.at);
                let row = account(&format!("gone.{id}"), "Removed on Another Mac", &gone.name, first_up(&when));
                // The Store has its own.
                if gone.store { row } else { press(row, "put-back", "Put Back", id.as_str()) }
            })
            .collect()
    }
}
fn first_up(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}
/// What waits for the person.
fn asks(asked: &Asked) -> Value {
    let of = |readers: &[LibraryReaders]| -> Vec<ExtensionId> {
        let all: BTreeSet<_> = readers.iter().flat_map(|x| &x.extensions).map(|x| x.extension_id.clone()).collect();
        all.into_iter().collect()
    };
    let (label, detail, says) = match &asked.question {
        Question::Conflicts(all) => {
            let ids: Vec<_> = all.iter().map(|(extension, _)| extension.id.clone()).collect();
            ("Changed on Two Macs".to_owned(), names(&ids), "Choose…")
        }
        Question::FromMac { name, .. } => {
            (format!("Changes from “{name}”"), "It was let in by email, so they wait for you.".into(), "Review…")
        }
        Question::Readers(readers) => {
            (format!("Guests Would See Changes to {}", names(&of(readers))), "They stay on this Mac until you say yes.".into(), "Review…")
        }
        // Never one of a sync's.
        Question::TurnOn { .. } => (SYNC.into(), String::new(), "Review…"),
    };
    press(account(&format!("asks.{}", asked.id), SYNC, &label, detail), "review", says, asked.id.as_str())
}
/// Why `id` isn't the same everywhere.
fn kept(id: &ExtensionId, why: &Kept) -> Value {
    let detail = match why {
        Kept::Secrets(_) => "Something in it looks like a password or a key.",
        Kept::GuestChange => "It has a guest’s change that isn’t in your Library yet.",
        Kept::Blocked(_) => "You blocked this version, or one it was made from.",
        Kept::StoreHasName => "The Store’s of this name is here. Your own stays on your other Macs.",
        Kept::Because(why) => why,
    };
    let row = account(&format!("kept.{id}"), NOT_SYNCED, &called(id.as_str()), detail);
    match why {
        Kept::Secrets(_) => press(row, "show", "Show…", id.as_str()),
        Kept::Blocked(_) => press(row, "allow", "Allow…", id.as_str()),
        _ => row,
    }
}
fn together(link: &LibraryLink) -> Value {
    let label = format!("Kept Together with {}", super::whose(&link.team.name));
    let id = format!("together.{}.{}", link.id, link.team.id);
    let row = account(&id, "", &label, "A change to either one reaches both.");
    let target = json!([link.id, link.team.id]);
    on_page_of(&link.extension_id, press(row, "keep-separate", "Keep Separate…", target))
}
/// `today at 10:42 AM` and `yesterday at …`, or `Dec 3`, inside a sentence.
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

// ── What is asked ───────────────────────────────────────────────────────────

/// Each project whose guests read something of the Library: what, and who.
fn readers(mut words: Words<()>, readers: &[LibraryReaders]) -> Words<()> {
    for project in readers {
        let mut code: Vec<String> = project.extensions.iter().map(|x| called(x.extension_id.as_str())).collect();
        code.sort_unstable();
        let mut rows = vec![Row::new(listed(&code), "", "")];
        rows.extend(people(&project.guests));
        words.parts.push(Part { heading: project.name.clone(), rows });
    }
    words
}
/// `None` for a clash, which has a sheet of its own.
fn words(question: &Question) -> Option<Words<()>> {
    let (words, yes) = match question {
        Question::TurnOn { macs, extensions, readers: guests } => {
            let mut text = "Your own extensions, and which ones you have from the Store, are kept in your workspace in the cloud. A change or a removal on one Mac reaches every Mac you turn this on for.".to_owned();
            if !macs.is_empty() {
                let macs: Vec<&str> = macs.iter().map(String::as_str).collect();
                let count = conflict_sheet::counted(*extensions, "extension");
                text.push_str(&format!(" It’s already on for {}, with {count}. Nothing is removed when this Mac joins.", listed(&macs)));
            }
            if !guests.is_empty() {
                text.push_str("\n\nGuests can read some of them, and get every change to those too:");
            }
            (readers(Words::new("Keep Your Library the Same on All Your Macs?", text), guests), "Turn On")
        }
        Question::Readers(guests) => {
            let text = "They can read these extensions in your projects, and get every change to them from now on.";
            (readers(Words::new("Let Guests See Your Changes?", text), guests), "Let Them See")
        }
        Question::FromMac { name, extensions, store, .. } => {
            let text = "It was let in by email, not from a Mac you already used. If it isn’t yours, remove it under Approved Macs. If it is, everything it changes from now on comes here too.";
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
/// Shows `asked`, and syncs again with the answer.
fn ask(who: For, asked: Asked, at: At, cx: &mut App) {
    let Some(words) = words(&asked.question) else {
        return choose(who, asked, at, cx);
    };
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if said == Said::Answer(()) {
            doing(who, Ask::Sync(yes(&asked)), cx);
        }
    });
}
fn yes(asked: &Asked) -> Answers {
    Answers { yes: [asked.id.clone()].into(), ..Answers::default() }
}
fn choose(who: For, asked: Asked, at: At, cx: &mut App) {
    let Question::Conflicts(all) = &asked.question else {
        return;
    };
    let clashes: Vec<_> = asking::files(all).collect();
    let prompt = settle(all.iter().map(|(extension, files)| (extension.id.as_str(), files.iter().map(|f| f.path.as_str()))));
    conflict_sheet::open(clashes, &Between::macs(), &at, cx, move |settled, cx| match settled {
        Settled::NotNow => {}
        Settled::AskTheAgent => ask_the_agent(prompt, cx),
        Settled::Choices(choices) => {
            let mut answers = Answers::default();
            for (key, side) in choices {
                if let Key::Extension(id) = key {
                    let choice = if side == Side::Mine { Choice::Ours } else { Choice::Theirs };
                    answers.extensions.insert(id, choice);
                }
            }
            doing(who, Ask::Sync(answers), cx);
        }
    });
}
fn settle<'a>(all: impl Iterator<Item = (&'a str, impl Iterator<Item = &'a str>)>) -> String {
    let mut text = "Some extensions in my Library changed on this Mac and on another one, in the same places. Sync my Library, read both sides of each conflict, and keep whichever fits best. Ask me when it isn’t clear.\n".to_owned();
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

/// Does `ask` for `who`, who waits meanwhile and hears why it couldn't.
fn doing(who: For, ask: Ask, cx: &mut App) {
    let page = page(cx);
    (page.busy, page.failed) = (Some(who.row().to_owned()), None);
    changed(cx);
    library_sync::run(ask, cx, move |done, cx| {
        let page = self::page(cx);
        page.busy = None;
        match done {
            Ok(_) => who.told().done(Value::Null),
            Err(error) => page.failed = who.failed(&super::why(&error)),
        }
        changed(cx);
    });
}
/// `doing`, for what the person signs.
fn signing(who: For, ask: Ask, at: At, cx: &mut App) {
    person::ready(at, cx, move |ready, cx| match ready {
        Ok(()) => doing(who, ask, cx),
        Err(why) => {
            page(cx).failed = who.failed(&why);
            changed(cx);
        }
    });
}
/// `words`, whose yes the person signs as `ask`.
fn confirm(who: For, words: Words<()>, ask: Ask, at: At, cx: &mut App) {
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if said == Said::Answer(()) {
            signing(who, ask, asks, cx);
        }
    });
}
/// Asks before it starts, once: again only if what was asked changed.
fn turn_on(who: For, answers: Answers, at: At, cx: &mut App) {
    let now = if answers.yes.is_empty() { Turning::Asks } else { Turning::On };
    let page = page(cx);
    (page.turning, page.failed) = (Some(now), None);
    changed(cx);
    library_sync::run(Ask::TurnOn(answers), cx, move |done, cx| {
        let asked = match done {
            Ok(Done::Question(asked)) => asked,
            Ok(_) => return turned(&who, Ok(true), cx),
            Err(error) => return turned(&who, Err(super::why(&error)), cx),
        };
        let Some(words) = words(&asked.question) else {
            return turned(&who, Ok(false), cx);
        };
        let asks = at.clone();
        ask_sheet::open(words, &at, cx, move |said, cx| {
            if said != Said::Answer(()) {
                return turned(&who, Ok(false), cx);
            }
            let then = asks.clone();
            person::ready(asks, cx, move |ready, cx| match ready {
                Ok(()) => turn_on(who, yes(&asked), then, cx),
                Err(why) => turned(&who, Err(why), cx),
            });
        });
    });
}
/// The switch stands where the Library does again; `done`: whether that is
/// where it was put.
fn turned(who: &For, done: Result<bool, String>, cx: &mut App) {
    let page = page(cx);
    page.turning = None;
    page.failed = match done {
        Ok(done) => {
            if done {
                who.told().done(Value::Null);
            }
            None
        }
        Err(why) => who.failed(&why),
    };
    changed(cx);
}
fn turn_off(who: For, at: At, cx: &mut App) {
    let mut words = Words::new(
        "Stop Syncing on All Your Macs?",
        "Every Mac keeps the extensions it has, and nothing passes between them any more.",
    );
    words.yes = Some(("Stop Syncing", Some(())));
    let page = page(cx);
    (page.turning, page.failed) = (Some(Turning::Off), None);
    changed(cx);
    let asks = at.clone();
    ask_sheet::open(words, &at, cx, move |said, cx| {
        if said != Said::Answer(()) {
            return turned(&who, Ok(false), cx);
        }
        person::ready(asks, cx, move |ready, cx| match ready {
            Ok(()) => library_sync::run(Ask::TurnOff, cx, move |done, cx| {
                turned(&who, done.map(|_| true).map_err(|error| super::why(&error)), cx)
            }),
            Err(why) => turned(&who, Err(why), cx),
        });
    });
}
/// A row's button or the switch. False: it is another page's.
pub fn act(input: &Value, at: &At, cx: &mut App) -> bool {
    let id = input["id"].as_str().unwrap_or_default();
    if !id.starts_with(ID) {
        return false;
    }
    let at = at.clone();
    let Some(action) = input["action"].as_str() else {
        match input["value"].as_bool() {
            Some(true) => turn_on(id.into(), Answers::default(), at, cx),
            Some(false) => turn_off(id.into(), at, cx),
            None => {}
        }
        return true;
    };
    let target = &input["target"];
    let synced = library_sync::status(cx).and_then(|status| status.synced.as_ref());
    let named = target.as_str().and_then(ExtensionId::new);
    match action.trim_start_matches(ID) {
        "review" => {
            let asked = synced.and_then(|synced| synced.asks.iter().find(|asked| *target == *asked.id)).cloned();
            if let Some(asked) = asked {
                ask(id.into(), asked, at, cx);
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
                "It runs again, and goes to your other Macs. Other versions you blocked stay blocked.",
            );
            words.yes = Some(("Allow", Some(())));
            confirm(id.into(), words, Ask::Allow(version.clone()), at, cx);
        }
        "store" => {
            let (coordinate, editor) = (target.as_str().unwrap_or_default().to_owned(), crate::entry::editors(cx).into_iter().next());
            if let Some(editor) = editor {
                editor.update(cx, |v, cx| v.open_listing(coordinate, cx));
            }
        }
        "put-back" => {
            if let Some(name) = named {
                doing(id.into(), Ask::PutBack(name), cx);
            }
        }
        "keep-separate" => {
            let library = synced.and_then(|synced| synced.library.as_ref());
            let is = |link: &&LibraryLink| target[0] == json!(link.id) && target[1] == json!(link.team.id);
            if let Some(link) = library.and_then(|library| library.links.iter().find(is)).cloned() {
                separate(id.into(), &link, at, cx);
            }
        }
        _ => {}
    }
    true
}
fn separate(who: For, link: &LibraryLink, at: At, cx: &mut App) {
    let mut words = Words::new(
        format!("Keep Your “{}” and {} Separate?", called(link.extension_id.as_str()), super::whose(&link.team.name)),
        "Both stay as they are now. Nothing passes between them any more.",
    );
    words.yes = Some(("Keep Separate", Some(())));
    let own: ExtensionCloudId = link.id.clone();
    confirm(who, words, Ask::KeepSeparate(own), at, cx);
}
/// Keep Separate…, for the extension `id`.
pub fn keep_separate(who: For, id: &str, at: At, cx: &mut App) {
    let library = library_sync::status(cx).and_then(|status| status.synced.as_ref()?.library.as_ref());
    let link = library.and_then(|library| library.links.iter().find(|link| link.extension_id.as_str() == id)).cloned();
    match link {
        Some(link) => separate(who, &link, at, cx),
        None => who.told().failed("That extension isn’t kept together with a workspace’s."),
    }
}
/// The switch put to `on`, or the first of what waits for the person.
pub fn for_agent(on: Option<bool>, who: For, at: At, cx: &mut App) {
    match on {
        Some(true) => return turn_on(who, Answers::default(), at, cx),
        Some(false) => return turn_off(who, at, cx),
        None => {}
    }
    let synced = library_sync::status(cx).and_then(|status| status.synced.as_ref());
    match synced.and_then(|synced| synced.asks.first()).cloned() {
        Some(asked) => ask(who, asked, at, cx),
        None => who.told().failed("Nothing of the Library waits for an answer."),
    }
}
fn show_secrets(found: &[pm_cloud_client::shared::Secret], at: &At, cx: &mut App) {
    let mut words: Words<()> = Words::new(
        "This Looks Like a Password or a Key",
        "The extension stays on this Mac until it’s taken out. Keep it in the extension’s settings instead. If it was ever shared, replace it.",
    )
    .rows("", asking::found(found));
    words.agent = true;
    let prompt = asking::take_out("An extension stays off my other Macs because", found);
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
    if library_sync::status(cx).is_some_and(|status| !status.offline && status.failed.is_none()) {
        page(cx).failed = None;
    }
    changed(cx);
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
    // Another toast is up: a later sync tells of it.
    if editor.read(cx).action_toast.as_ref().is_some_and(|toast| toast.read(cx).live()) {
        return;
    }
    page(cx).told.insert(key);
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
        v.action_toast = Some(cx.new(|cx| crate::action_toast::ToastView::with_action(message, says, act, cx)));
        cx.notify();
    });
}
/// What to say, the button and what it does, and what it is told by.
fn news(cx: &App) -> Option<(String, &'static str, Value, String)> {
    let told = &cx.global::<super::Collab>().library.told;
    let synced = library_sync::status(cx)?.synced.as_ref()?;
    let press = |row: Value| json!({"id": row["id"], "action": row["action"], "target": row["target"]});
    for id in &synced.removed {
        let gone = synced.gone.get(id)?;
        let key = format!("{id} {}", gone.at);
        if !gone.store && !told.contains(&key) {
            let row = self::press(account(&format!("gone.{id}"), "", "", ""), "put-back", "", id.as_str());
            return Some((format!("“{}” was removed on another Mac.", gone.name), "Put Back", press(row), key));
        }
    }
    let asked = synced.asks.iter().find(|asked| !told.contains(&asked.id))?;
    let message = match &asked.question {
        Question::Conflicts(all) => match &all[..] {
            [(one, _)] => format!("“{}” changed on two Macs.", called(one.id.as_str())),
            all => format!("{} extensions changed on two Macs.", all.len()),
        },
        Question::FromMac { name, .. } => format!("“{name}” has changes for your Library."),
        _ => "Guests would see changes in your Library.".into(),
    };
    let says = if matches!(asked.question, Question::Conflicts(_)) { "Choose…" } else { "Review…" };
    Some((message, says, press(asks(asked)), asked.id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library_sync::fake::{STATES, status_of};
    fn rows(state: &str) -> Vec<Value> {
        let page = Page::default();
        Shown { status: &status_of(state), page: &page, when: &|_| "today at 10:42 AM".into() }.rows()
    }
    /// The switch, whether it can be pressed, and its line.
    fn switch(state: &str) -> (bool, bool, String) {
        let row = rows(state).remove(0);
        let line = row["detail"].as_str().unwrap().to_owned();
        (row["value"].as_bool().unwrap(), row["disabled"] != true, line)
    }
    #[test]
    fn the_switch_says_how_it_stands() {
        for (state, on, can, line) in [
            ("off", false, true, "Your own extensions, the same on every Mac you turn this on for."),
            ("free", false, false, "Comes with a paid plan."),
            ("elsewhere", false, true, "On for Mac Studio, not for this Mac."),
            ("paused", true, true, "Paused until your plan includes it again. Nothing is lost."),
            ("on", true, true, "Last synced today at 10:42 AM."),
            ("offline", true, true, "Offline. Last synced today at 10:42 AM."),
        ] {
            assert_eq!(switch(state), (on, can, line.into()), "{state}");
        }
        // Nothing was heard yet.
        let row = Shown { status: &Status::default(), page: &Page::default(), when: &|_| String::new() }.switch();
        assert_eq!(row["disabled"], true);
        // Over from the press on, until it is closed.
        for (state, turning, over) in [("off", Turning::Asks, true), ("off", Turning::On, true), ("on", Turning::Off, false)] {
            let page = Page { turning: Some(turning), ..Page::default() };
            let row = Shown { status: &status_of(state), page: &page, when: &|_| String::new() }.switch();
            assert_eq!((&row["value"], &row["disabled"]), (&json!(over), &json!(true)), "{state}");
        }
    }
    #[test]
    fn every_row_says_what_it_is_and_no_two_are_the_same() {
        let shown = |state: &str| -> Vec<String> {
            let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            let rows = rows(state).into_iter().skip(1);
            rows.map(|r| [&r["section"], &r["group"], &r["label"], &r["actionLabel"]].map(text).join(" | ")).collect()
        };
        let library = "Library on All Your Macs";
        assert_eq!(shown("conflicts"), [format!("account | {library} | Changed on Two Macs | Choose…")]);
        assert_eq!(shown("from-mac"), [format!("account | {library} | Changes from “MacBook Air” | Review…")]);
        assert_eq!(shown("readers"), [format!("account | {library} | Guests Would See Changes to soft-glow | Review…")]);
        assert_eq!(shown("store"), ["account | Store Extensions on Your Other Macs | Film Grain | Show in Store"]);
        assert_eq!(shown("removed"), [
            "account | Removed on Another Mac | Soft Glow | Put Back",
            "account | Removed on Another Mac | Film Grain | ",
        ]);
        assert_eq!(shown("together"), ["extensions | Library | Kept Together with Studio’s | Keep Separate…"]);
        let kept = shown("stays-here");
        assert_eq!(kept.len(), 8);
        assert!(kept.contains(&"account | Not Synced | stock-search | Show…".into()));
        assert!(kept.contains(&"extensions | Library | Not Synced | Allow…".into()));
        for state in STATES {
            let rows = rows(state);
            let ids: BTreeSet<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
            assert_eq!(ids.len(), rows.len(), "{state}");
            assert!(ids.iter().all(|id| id.starts_with(ID)));
        }
    }
    #[test]
    fn an_older_day_is_written_without_its_time() {
        let now = pm_kernel::locks::now_ms() as i64;
        let older = now - 9 * 24 * 60 * 60 * 1000;
        assert_eq!(when(older), super::super::day(Time(older)));
        assert_ne!(when(now), super::super::day(Time(now)));
    }
    #[test]
    fn turning_it_on_names_the_macs_and_the_guests_it_reaches() {
        let status = status_of("readers");
        let asked = &status.synced.as_ref().unwrap().asks[0];
        let Question::Readers(guests) = &asked.question else { panic!() };
        let question = Question::TurnOn { macs: vec!["Mac Studio".into()], extensions: 12, readers: guests.clone() };
        let shown = words(&question).unwrap();
        assert!(shown.text.contains("It’s already on for Mac Studio, with 12 extensions."));
        assert_eq!((shown.parts[0].heading.as_str(), shown.parts[0].rows.len()), ("Spring Campaign", 2));
        let alone = words(&Question::TurnOn { macs: vec![], extensions: 0, readers: vec![] }).unwrap();
        assert!(alone.parts.is_empty() && !alone.text.contains("already"));
    }
}
