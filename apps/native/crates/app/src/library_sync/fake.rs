//! Libraries for tests and review launches: the made-up cloud's Studio stands
//! as it is told to, takes a moment, and asks the question it is told to ask.
//! The person's first workspace has nothing to say.
use super::{Ask, Came, Done, Seen};
use pm_cloud_client::{
    Error, Result,
    library::{Answers, Asked, Kept, Question, Removed, Standing, Synced},
    shared::{Extension, Secret},
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        library::{Library, LibraryPeople, LibraryReaders, Reaches, StoreItem},
        people::Workspace,
        sync::ExtensionTree,
    },
};
use pm_ext_history::{Clash, File, ObjectId};
use pm_compat_runner::store_install::Listed;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Mutex};
#[cfg(test)]
use std::{cell::RefCell, rc::Rc};

/// The states [`show`] knows; any other is a Library that isn't synced.
pub const STATES: [&str; 19] = [
    "off", "free", "elsewhere", "approve", "another-mac", "paused", "on", "stays-here", "store", "removed", "together", "offline", "failed",
    "readers", "from-mac", "conflicts", "others", "share", "empty",
];
/// The workspace made with the account, and Studio.
pub const OWN: u32 = 1;
pub const STUDIO: u32 = 2;
static SHOWN: Mutex<Option<Made>> = Mutex::new(None);

#[derive(Clone)]
struct Made {
    state: String,
    on: bool,
}
/// `state` until the next one.
pub fn show(state: &str) {
    *SHOWN.lock().unwrap() = Some(Made { state: state.into(), on: stands_on(state) });
}
fn stands_on(state: &str) -> bool {
    !matches!(state, "off" | "together")
}
pub(super) fn shown() -> bool {
    SHOWN.lock().unwrap().is_some()
}
pub fn id(n: u32) -> Uuid {
    Uuid::new(format!("00000000-0000-4000-8000-{n:012x}")).expect("an id")
}
fn name(id: &str) -> ExtensionId {
    ExtensionId::new(id).expect("a name")
}
fn extension(n: u32, called: &str) -> Extension {
    Extension {
        cloud_id: ExtensionCloudId::new(format!("ext_{}", id(n))).expect("an id"),
        id: name(called),
        tree: Sha1(ObjectId::from_hex(format!("{n:040x}").as_bytes()).expect("a hash")),
    }
}
fn glow() -> Extension {
    extension(72, "soft-glow")
}
pub fn workspace(n: u32) -> Workspace {
    let (name, members) = if n == OWN { ("Robin’s Workspace", 1) } else { ("Studio", 3) };
    serde_json::from_value(json!({
        "id": id(n), "name": name, "default": n == OWN, "role": "owner", "plan": "aero", "hosts": true,
        "takesMembers": true, "members": members, "createdAt": "2026-12-01T09:30:00.000Z", "suspended": false,
        "proxiesOnly": false, "deletedAt": null, "goneAt": null,
    }))
    .expect("a workspace")
}
fn everyone() -> Vec<Value> {
    let one = |id: &str, name: &str, invited: bool| json!({ "id": id, "name": name, "invited": invited });
    vec![one("ana", "Ana Reyes", false), one("sam", "Sam Okafor", false), one("invite:42", "jo@studio.example", true)]
}
fn library(made: &Made) -> Library {
    let day = "2026-12-01T09:30:00.000Z";
    let macs = match &*made.state {
        "free" | "approve" => vec![],
        _ => vec![json!({ "id": id(3), "name": "Mac Studio", "fingerprint": "0" })],
    };
    let links = match &*made.state {
        "together" => vec![json!({
            "workspaceId": id(OWN), "id": glow().cloud_id, "extensionId": "soft-glow", "madeAt": day,
            "other": { "workspaceId": id(STUDIO), "name": "Studio", "id": format!("ext_{}", id(73)) },
        })],
        _ => vec![],
    };
    let line = |of: Extension, by: &str| {
        json!({
            "id": of.cloud_id, "extensionId": of.id, "commit": of.tree, "tree": of.tree, "yours": null, "removed": null,
            "by": { "user": { "id": by, "name": if by == "ana" { "Ana Reyes" } else { "Robin" } }, "as": "owner", "at": day },
        })
    };
    let extensions = match &*made.state {
        "empty" => vec![],
        _ => vec![
            line(extension(71, "kinetic-type"), "ana"),
            line(glow(), "ana"),
            line(extension(73, "paper-tear"), "robin"),
        ],
    };
    serde_json::from_value(json!({
        "workspaceId": id(STUDIO), "on": made.on, "included": !matches!(&*made.state, "free" | "paused"),
        "macs": macs, "extensions": extensions, "blocked": [], "cleared": [], "people": everyone(), "readers": [],
        "links": links, "store": { "revision": 0, "items": [], "at": null, "mac": null },
    }))
    .expect("a library")
}
pub(super) fn listed() -> BTreeMap<Uuid, Listed> {
    [(id(6), Listed { name: "Film Grain".into(), coordinate: "studio/film-grain".into() })].into()
}
fn readers() -> Vec<LibraryReaders> {
    vec![
        serde_json::from_value(json!({
            "projectId": id(21), "name": "Spring Campaign", "workspaceId": id(STUDIO), "told": false,
            "guests": [{ "id": "kit", "name": "Kit Lindqvist", "invited": false }],
            "extensions": [{ "id": format!("ext_{}", id(72)), "extensionId": "soft-glow" }],
        }))
        .expect("readers"),
    ]
}
fn people() -> LibraryPeople {
    serde_json::from_value(json!({ "workspaceId": id(STUDIO), "name": "Studio", "people": everyone() })).expect("people")
}
fn reaches() -> Reaches {
    Reaches { people: vec![people()], readers: readers() }
}
fn question(state: &str) -> Option<Question> {
    Some(match state {
        "readers" => Question::Readers(readers()),
        "share" => Question::Share { extensions: vec![extension(74, "light-leaks")], people: people() },
        "from-mac" => Question::FromMac {
            mac: Some(id(3)),
            name: "MacBook Air".into(),
            extensions: vec![name("kinetic-type"), name("soft-glow")],
            store: false,
        },
        "another-mac" => {
            Question::FromMac { mac: None, name: String::new(), extensions: vec![name("kinetic-type")], store: false }
        }
        "conflicts" => {
            let clash = |id: &str, path: &str| Clash {
                id: id.into(),
                path: path.into(),
                base: None,
                ours: Some(File { data: b"const glow = 0.4;\n".to_vec(), executable: false }),
                theirs: Some(File { data: b"const glow = 0.8;\n".to_vec(), executable: false }),
            };
            Question::Conflicts(vec![(glow(), vec![clash("a", "index.js"), clash("b", "manifest.json")])])
        }
        _ => return None,
    })
}
/// Settled once its question has its answer.
fn synced(made: &Made, answers: &Answers) -> Synced {
    let mut out = Synced {
        standing: match &*made.state {
            _ if !made.on => Standing::Off,
            "free" => Standing::Off,
            "elsewhere" => Standing::Elsewhere,
            "paused" => Standing::Paused,
            _ => Standing::On,
        },
        library: Some(library(made)),
        approve: matches!(&*made.state, "elsewhere" | "approve"),
        ..Synced::default()
    };
    if made.state == "approve" {
        out.waits.extend([name("kinetic-type"), name("soft-glow")]);
    }
    // What others did is there to be taken either way.
    if made.state == "others" {
        out.changed.insert(glow().cloud_id);
        out.elsewhere.insert(extension(71, "kinetic-type").cloud_id);
    }
    if out.standing != Standing::On {
        return out;
    }
    match &*made.state {
        "stays-here" => {
            let secret = Secret {
                extension: Some(name("stock-search")),
                file: "src/api.ts".into(),
                line: 14,
                kind: "openai_key",
                latest: true,
            };
            out.kept.insert(name("stock-search"), Kept::Secrets(vec![secret]));
            out.kept.insert(name("soft-glow"), Kept::GuestChange);
            out.kept.insert(name("old-grain"), Kept::Blocked(ExtensionTree::new(&glow().cloud_id, glow().tree)));
            out.kept.insert(name("bloom"), Kept::StoreHasName);
        }
        "store" => out.install.push(StoreItem { repo_id: id(5), release: id(6), edited: false }),
        "removed" => {
            let day = 24 * 60 * 60 * 1000;
            let now = pm_kernel::locks::now_ms() as i64;
            out.gone.insert(name("soft-glow"), Removed { name: "Soft Glow".into(), at: now - 60_000, store: false });
            out.gone.insert(name("film-grain"), Removed { name: "Film Grain".into(), at: now - 3 * day, store: true });
            out.removed.insert(name("soft-glow"));
        }
        state => {
            let asked = question(state).map(Question::ask);
            let settled = |asked: &Asked| match &asked.question {
                Question::Conflicts(all) => {
                    all.iter().flat_map(|(_, files)| files).all(|file| answers.extensions.contains_key(&file.id))
                }
                _ => answers.yes.contains(&asked.id),
            };
            out.asks.extend(asked.filter(|asked| !settled(asked)));
        }
    }
    out
}
/// Every workspace's, or what came of `job` in its one.
pub(super) fn seen(job: Option<&(Uuid, Ask)>) -> Seen {
    let sync = Ask::Sync(Answers::default());
    let one = |n: u32| {
        let ask = job.map_or(&sync, |(_, ask)| ask);
        // Nobody's has any, the person's own no more than Studio's.
        let own = || SHOWN.lock().unwrap().as_ref().filter(|made| made.state == "empty").map(library);
        let done = if n == STUDIO { run(ask) } else { Ok(Done::Synced(Box::new(Synced { library: own(), ..Synced::default() }))) };
        Came { workspace: workspace(n), done, joined: n == STUDIO && SHOWN.lock().unwrap().as_ref().is_some_and(|x| x.on) }
    };
    let those = [OWN, STUDIO].into_iter().filter(|n| job.is_none_or(|(workspace, _)| *workspace == id(*n)));
    Seen { folders: 0, homes: homes(), came: Ok(those.map(one).collect()) }
}
/// What is on this Mac: one of Studio's, one of the person's own workspace,
/// and one nobody else has.
fn homes() -> super::Homes {
    let at = |n: u32, called: &str, home: Option<u32>| (name(called), (extension(n, called).cloud_id, home.map(id)));
    [at(72, "soft-glow", Some(STUDIO)), at(75, "film-grain", Some(OWN)), at(74, "light-leaks", None)].into()
}
fn run(ask: &Ask) -> Result<Done> {
    let mut shown = SHOWN.lock().unwrap();
    let made = shown.as_mut().ok_or(Error::Unexpected)?;
    let settled = |made: &mut Made, answers: &Answers| {
        let synced = synced(made, answers);
        // It stays settled.
        if synced.settled() && made.state != "empty" {
            made.state = "on".into();
        }
        Done::Synced(Box::new(synced))
    };
    let asked = |question: Question, answers: &Answers| Some(question.ask()).filter(|asked| !answers.yes.contains(&asked.id));
    Ok(match ask {
        _ if made.state == "offline" => return Err(Error::Offline),
        _ if made.state == "failed" => return Err(Error::Here("Your extensions folder can’t be read.".into())),
        Ask::TurnOn(answers) => {
            let macs = library(made).macs.into_iter().map(|mac| mac.name).collect();
            let question = Question::TurnOn { workspace: "Studio".into(), macs, extensions: 3, reaches: reaches() };
            if let Some(asked) = asked(question, answers) {
                return Ok(Done::Question(asked));
            }
            (made.on, made.state) = (true, "on".into());
            settled(made, &Answers::default())
        }
        Ask::TurnOff => {
            (made.on, made.state) = (false, "off".into());
            Done::Off
        }
        Ask::Sync(answers) => {
            if !answers.take.is_empty() {
                made.state = if made.on { "on" } else { "off" }.into();
            }
            settled(made, answers)
        }
        Ask::Bring(_, together, answers) => {
            let extension = extension(75, "film-grain");
            let question = match together {
                true => Question::Together { extension: extension.id, reaches: reaches() },
                false => Question::Share { extensions: vec![extension], people: people() },
            };
            match asked(question, answers) {
                Some(asked) => Done::Question(asked),
                None => Done::Settled,
            }
        }
        Ask::KeepSeparate(_) | Ask::Allow(_) | Ask::PutBack(_) | Ask::TakeOut(..) => {
            made.state = if made.on { "on" } else { "off" }.into();
            Done::Settled
        }
    })
}

/// What the app knows once it stands as `state` says.
#[cfg(test)]
pub fn status_of(state: &str) -> super::Status {
    let made = Made { state: state.into(), on: stands_on(state) };
    let own = super::Of { workspace: Some(workspace(OWN)), synced: Some(Synced::default()), ..Default::default() };
    let studio = super::Of {
        workspace: Some(workspace(STUDIO)),
        synced: Some(synced(&made, &Answers::default())),
        at: Some(0),
        offline: state == "offline",
        ..Default::default()
    };
    super::Status {
        all: [(id(OWN), own), (id(STUDIO), studio)].into(),
        homes: homes(),
        listed: listed(),
        ..Default::default()
    }
}

/// The tests share what is shown.
#[cfg(test)]
static ONE: Mutex<()> = Mutex::new(());
#[cfg(test)]
#[test]
fn every_state_is_shown_and_every_question_can_be_answered() {
    let _one = ONE.lock();
    let sync = |answers: &Answers| match run(&Ask::Sync(answers.clone())) {
        Ok(Done::Synced(synced)) => synced,
        other => panic!("{other:?}"),
    };
    for state in STATES {
        show(state);
        if matches!(state, "offline" | "failed") {
            assert!(run(&Ask::Sync(Answers::default())).is_err());
            continue;
        }
        let synced = sync(&Answers::default());
        let Some(asked) = synced.asks.first() else {
            assert!(question(state).is_none(), "{state}");
            continue;
        };
        let mut answers = Answers { yes: [asked.id.clone()].into(), ..Answers::default() };
        for id in ["a", "b"] {
            answers.extensions.insert(id.into(), pm_ext_history::Choice::Theirs);
        }
        assert!(sync(&answers).settled(), "{state}");
        assert!(sync(&Answers::default()).settled(), "{state}");
    }
    show("off");
    let Ok(Done::Question(asked)) = run(&Ask::TurnOn(Answers::default())) else { panic!() };
    let yes = Answers { yes: [asked.id].into(), ..Answers::default() };
    assert!(matches!(run(&Ask::TurnOn(yes)), Ok(Done::Synced(synced)) if synced.settled()));
    *SHOWN.lock().unwrap() = None;
}
#[cfg(test)]
#[gpui::test]
async fn the_app_shows_what_was_asked_and_goes_on_by_itself(cx: &mut gpui::TestAppContext) {
    let _one = ONE.lock();
    let actor = pm_kernel::KernelActor::spawn(Default::default());
    cx.update(|cx| super::set_up(actor.handle(), cx));
    let wait = |cx: &mut gpui::TestAppContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    let said = Rc::new(RefCell::new(vec![]));
    let run = |ask: Ask, cx: &mut gpui::TestAppContext| {
        let said = said.clone();
        cx.update(|cx| super::run(&id(STUDIO), ask, cx, move |done, _| said.borrow_mut().push(done)));
    };
    show("off");
    // One thing at a time, and nothing the person asked for is dropped.
    run(Ask::TurnOn(Answers::default()), cx);
    run(Ask::TurnOff, cx);
    wait(cx);
    let Some(Ok(Done::Question(asked))) = said.borrow_mut().pop() else { panic!() };
    wait(cx);
    assert!(matches!(said.borrow_mut().pop(), Some(Ok(Done::Off))));
    run(Ask::TurnOn(Answers { yes: [asked.id].into(), ..Answers::default() }), cx);
    wait(cx);
    assert!(matches!(said.borrow_mut().pop(), Some(Ok(Done::Synced(_)))));
    let standing = |n: u32, cx: &mut gpui::TestAppContext| cx.update(|cx| super::of(&id(n), cx).map(super::Of::standing));
    // One workspace's says nothing of another's.
    assert_eq!((standing(STUDIO, cx), standing(OWN, cx)), (Some(Standing::On), None));
    // What it does by itself says so in what is shown, never as an answer.
    show("offline");
    cx.update(super::sync);
    wait(cx);
    cx.update(|cx| {
        let studio = super::of(&id(STUDIO), cx).unwrap();
        assert!(studio.offline && studio.standing() == Standing::On);
        assert!(!super::of(&id(OWN), cx).unwrap().offline);
    });
    assert!(said.borrow().is_empty());
    *SHOWN.lock().unwrap() = None;
}
