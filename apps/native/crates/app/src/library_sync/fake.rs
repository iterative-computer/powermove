//! A Library for tests and review launches: it stands as it is told to,
//! takes a moment, and asks the question it is told to ask.
use super::{Ask, Done};
use pm_cloud_client::{
    Error, Result,
    library::{Answers, Kept, Question, Standing, Synced},
    shared::{Extension, Secret},
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid, library::{LibraryReaders, StoreItem}},
};
use pm_ext_history::{Clash, File, ObjectId};
use serde_json::json;
use std::sync::Mutex;

/// The states [`show`] knows; any other is a Library that isn't synced.
pub const STATES: [&str; 11] = [
    "off", "elsewhere", "paused", "on", "stays-here", "store", "offline", "failed", "readers", "from-mac", "conflicts",
];
static SHOWN: Mutex<Option<Made>> = Mutex::new(None);

#[derive(Clone)]
struct Made {
    state: String,
    on: bool,
}
/// `state` until the next one.
pub fn show(state: &str) {
    let on = !matches!(state, "off" | "elsewhere");
    *SHOWN.lock().unwrap() = Some(Made { state: state.into(), on });
}
pub(super) fn shown() -> bool {
    SHOWN.lock().unwrap().is_some()
}
fn id(n: u32) -> Uuid {
    Uuid::new(format!("00000000-0000-4000-8000-{n:012x}")).expect("an id")
}
fn name(id: &str) -> ExtensionId {
    ExtensionId::new(id).expect("a name")
}
fn readers() -> Vec<LibraryReaders> {
    vec![
        serde_json::from_value(json!({
            "projectId": id(21), "name": "Spring Campaign", "workspaceId": id(1), "told": false,
            "guests": [{ "id": "kit", "name": "Kit Lindqvist", "invited": false }],
            "extensions": [{ "id": format!("ext_{}", id(72)), "extensionId": "soft-glow" }],
        }))
        .expect("readers"),
    ]
}
fn question(state: &str) -> Option<Question> {
    Some(match state {
        "readers" => Question::Readers(readers()),
        "from-mac" => Question::FromMac {
            mac: id(3),
            name: "MacBook Air".into(),
            extensions: vec![name("kinetic-type"), name("soft-glow")],
            store: false,
        },
        "conflicts" => {
            let extension = Extension {
                cloud_id: ExtensionCloudId::new(format!("ext_{}", id(72))).expect("an id"),
                id: name("soft-glow"),
                tree: Sha1(ObjectId::from_hex(&[b'7'; 40]).expect("a hash")),
            };
            let clash = |id: &str, path: &str| Clash {
                id: id.into(),
                path: path.into(),
                base: None,
                ours: Some(File { data: b"const glow = 0.4;\n".to_vec(), executable: false }),
                theirs: Some(File { data: b"const glow = 0.8;\n".to_vec(), executable: false }),
            };
            Question::Conflicts(vec![(extension, vec![clash("a", "index.js"), clash("b", "manifest.json")])])
        }
        _ => return None,
    })
}
/// Settled once its question has its answer.
fn synced(made: &Made, answers: &Answers) -> Synced {
    let mut out = Synced {
        standing: match &*made.state {
            _ if !made.on && made.state == "elsewhere" => Standing::Elsewhere,
            _ if !made.on => Standing::Off,
            "paused" => Standing::Paused,
            _ => Standing::On,
        },
        ..Synced::default()
    };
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
            out.kept.insert(name("old-grain"), Kept::Blocked);
            out.kept.insert(name("bloom"), Kept::StoreHasName);
        }
        "store" => out.install.push(StoreItem { repo_id: id(5), release: id(6), edited: false }),
        state => {
            let asked = question(state).map(Question::ask);
            let settled = |asked: &pm_cloud_client::library::Asked| match &asked.question {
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
pub(super) fn run(ask: &Ask) -> Result<Done> {
    let mut shown = SHOWN.lock().unwrap();
    let made = shown.as_mut().ok_or(Error::Unexpected)?;
    let settled = |made: &mut Made, answers: &Answers| {
        let synced = synced(made, answers);
        // It stays settled.
        if synced.settled() {
            made.state = "on".into();
        }
        Done::Synced(Box::new(synced))
    };
    Ok(match ask {
        _ if made.state == "offline" => return Err(Error::Offline),
        _ if made.state == "failed" => return Err(Error::Here("Your extensions folder can’t be read.".into())),
        Ask::TurnOn(answers) => {
            let macs = if made.state == "elsewhere" { vec!["Mac Studio".into()] } else { vec![] };
            let asked = Question::TurnOn { extensions: 12 * macs.len(), macs, readers: readers() }.ask();
            if !answers.yes.contains(&asked.id) {
                return Ok(Done::Question(asked));
            }
            (made.on, made.state) = (true, "on".into());
            settled(made, &Answers::default())
        }
        Ask::TurnOff => {
            (made.on, made.state) = (false, "off".into());
            Done::Off
        }
        Ask::Sync(answers) => settled(made, answers),
        Ask::KeepSeparate(_) => Done::Separate,
    })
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
    show("off");
    assert!(cx.update(|cx| super::run(Ask::TurnOn(Answers::default()), cx)));
    // One thing at a time.
    assert!(!cx.update(|cx| super::run(Ask::TurnOff, cx)));
    wait(cx);
    let asked = cx.update(|cx| match &super::status(cx).unwrap().last {
        Some((_, Ok(Done::Question(asked)))) => asked.id.clone(),
        other => panic!("{other:?}"),
    });
    let yes = Answers { yes: [asked].into(), ..Answers::default() };
    cx.update(|cx| super::run(Ask::TurnOn(yes), cx));
    wait(cx);
    assert_eq!(cx.update(|cx| super::status(cx).unwrap().standing()), Standing::On);
    // What it does by itself says so in what is shown, never as an answer.
    show("offline");
    cx.update(super::sync);
    wait(cx);
    cx.update(|cx| {
        let status = super::status(cx).unwrap();
        assert!(status.offline && status.standing() == Standing::On);
        assert!(matches!(status.last, Some((Ask::TurnOn(_), Ok(_)))));
    });
    *SHOWN.lock().unwrap() = None;
}
