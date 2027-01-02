//! Forced quits around recovery: the work of every session comes back, and
//! a session never leaves its journal where another project's open would try
//! to replay it. Synthetic projects only.
use crate::common;
use common::TempDir;
use pm_kernel::{journal, persistence::DiskFormat, session::*, *};
use pm_model::Value;
use std::path::Path;

fn value() -> Value {
    pm_model::json::parse(r##"{"id":"p","name":"Base","compId":"c","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##).unwrap()
}
fn config(root: &Path) -> KernelConfig {
    KernelConfig {
        journal_root: Some(root.join("journals")),
        backup_root: None,
        journal: journal::JournalConfig::default(),
        ..Default::default()
    }
}
fn kernel(root: &Path) -> Kernel {
    let mut k = Kernel::new(config(root));
    k.shell(ShellCall::AttachLibrary {
        profile: root.into(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    })
    .unwrap();
    k
}
fn rename(k: &mut Kernel, id: &str, name: &str) {
    let ack = k
        .handle(
            id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("Rename".into()),
                    body: vec![
                        CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                name: Some(name.into()),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]
                    .into(),
                    expected_revision: None,
                },
            ),
        )
        .unwrap()
        .reply
        .unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
}
fn widen(k: &mut Kernel, id: &str, width: f64) {
    let ack = k
        .handle(
            id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("Width".into()),
                    body: vec![
                        CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                width: Some(width),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ]
                    .into(),
                    expected_revision: None,
                },
            ),
        )
        .unwrap()
        .reply
        .unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
}
fn width(k: &Kernel, id: &str) -> f64 {
    let root = k.project(id).unwrap().store().root().unwrap().to_value();
    pm_model::canonical::realize_project(root)
        .get("w")
        .and_then(Value::as_f64)
        .unwrap()
}
fn name(k: &Kernel, id: &str) -> String {
    k.project(id)
        .unwrap()
        .store()
        .root()
        .unwrap()
        .get("name")
        .unwrap()
        .to_value()
        .as_str()
        .unwrap()
        .to_owned()
}

/// What a launch opens: the file, or a library project (a recovered copy).
#[derive(Clone)]
enum Opens {
    File(std::path::PathBuf),
    Library(std::path::PathBuf, String),
}

/// Launch: open as the app does (PrepareOpen) and, when asked, press
/// `choice`. Returns the open project's id and what was offered.
fn launch_of(k: &mut Kernel, opens: &Opens, choice: RecoveryDecision) -> (Option<String>, String) {
    let (id, source) = match opens {
        Opens::File(path) => ("file".to_owned(), SessionSource::File(path.clone())),
        Opens::Library(profile, slot) => (
            slot.clone(),
            SessionSource::Library {
                profile: profile.clone(),
                project: slot.clone(),
            },
        ),
    };
    let reply = k
        .shell(ShellCall::PrepareOpen {
            id,
            source,
            electron_profile: None,
        })
        .unwrap();
    match reply {
        ShellReply::Opened { session, .. } => (Some(session.project), "opened".into()),
        ShellReply::RecoveryRequired { ticket, recovery } => {
            let offered = format!("{recovery:?}");
            let decided = k.shell(ShellCall::DecideRecovery {
                ticket,
                decision: choice,
            });
            match decided {
                Ok(ShellReply::Opened { session, .. }) => (Some(session.project), offered),
                other => (None, format!("{offered} -> {other:?}")),
            }
        }
        other => (None, format!("{other:?}")),
    }
}
fn launch(k: &mut Kernel, path: &Path, choice: RecoveryDecision) -> (Option<String>, String) {
    launch_of(k, &Opens::File(path.to_owned()), choice)
}

/// The recovered copies' library slots, by their journal folders.
fn copies(root: &TempDir) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root.path("journals"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("recovery"))
        .collect();
    found.sort();
    found
}

/// Saves a new project as `project.pmv` under `root`.
fn saved_file(root: &TempDir, project: Value) -> std::path::PathBuf {
    let path = root.path("project.pmv");
    let mut store = DocumentStore::new_untitled(project);
    common::save_as(&mut store, &path).unwrap();
    path
}

/// The newest journal session in `folder` with its checkpoints removed: the
/// app was killed before the session's first checkpoint landed (a large
/// project takes seconds to write one).
fn kill_before_first_checkpoint(folder: &Path) {
    let session = journal::sessions(folder).pop().expect("a session");
    for e in std::fs::read_dir(&session).unwrap().flatten() {
        if e.file_name().to_string_lossy().starts_with("checkpoint-") {
            std::fs::remove_file(e.path()).unwrap();
        }
    }
}

/// A copy of `session` kept aside, to put back where it was: the on-disk
/// state of a kill before the session replacing it wrote checkpoint 0 (the
/// replaced one is retired only once that checkpoint is durable).
struct Kept {
    at: std::path::PathBuf,
    copy: std::path::PathBuf,
}
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(e.file_name()));
        } else {
            std::fs::copy(&path, to.join(e.file_name())).unwrap();
        }
    }
}
fn keep(session: &Path, root: &TempDir) -> Kept {
    let copy = root.path("kept").join(session.file_name().unwrap());
    copy_tree(session, &copy);
    Kept {
        at: session.to_path_buf(),
        copy,
    }
}
impl Kept {
    fn put_back(&self) {
        if !self.at.exists() {
            std::fs::rename(&self.copy, &self.at).unwrap();
        }
    }
}

/// Recovering, editing and being killed again, round after round (the
/// playback lane's sequence, and acceptance run 5's three recoveries): each
/// time the work comes back in place, in the same project under its own
/// name, as v1.2.0 brought a project back after a crash; never as a copy
/// while the file is unchanged.
#[test]
fn crash_recover_edit_crash_again_recovers_in_place() {
    let root = TempDir::new("recovery-chain");
    let path = saved_file(&root, value());
    let mut expected = 320.0;
    for round in 1..=5 {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("round {round}: {offered}"));
        let ask = if round == 1 {
            "opened"
        } else {
            "Recovered { truncated: false }"
        };
        assert_eq!(offered, ask, "round {round}");
        assert_eq!(id, "file");
        assert_eq!(name(&k, &id), "Base", "round {round}: the name stays");
        assert_eq!(
            width(&k, &id),
            expected,
            "round {round}: the work came back"
        );
        expected = 320.0 + round as f64;
        widen(&mut k, &id, expected);
        k.durability_barrier().unwrap();
        drop(k); // killed
    }
    assert!(copies(&root).is_empty(), "no copies: {:?}", copies(&root));
}

/// Whether Home leaves project `id` out as a new one never saved: its row's
/// mark in the library as the next launch reads it.
fn hidden(root: &TempDir, id: &str) -> bool {
    let store = LibraryStore::open(&root.0);
    let marked = |v: &Value| v.get("unsavedNew").and_then(Value::as_bool) == Some(true);
    let rows = store.read("projects").unwrap().unwrap();
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row.get("id").and_then(Value::as_str) == Some(id))
        .unwrap_or_else(|| panic!("no row for {id}"));
    let meta = store.read(&format!("projectMeta.{id}")).unwrap().unwrap();
    assert_eq!(marked(row), marked(&meta), "the row and its project agree");
    marked(row)
}
/// Opens library project "p", answering `choice` if asked. The session, and
/// whether it asked.
fn open_p(k: &mut Kernel, root: &TempDir, choice: RecoveryDecision) -> (SessionHandle, bool) {
    let source = SessionSource::Library { profile: root.0.clone(), project: "p".into() };
    match k.shell(ShellCall::PrepareOpen { id: "p".into(), source, electron_profile: None }).unwrap() {
        ShellReply::Opened { session, .. } => (session, false),
        ShellReply::RecoveryRequired { ticket, .. } => {
            match k.shell(ShellCall::DecideRecovery { ticket, decision: choice }).unwrap() {
                ShellReply::Opened { session, .. } => (session, true),
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
}
/// A new project "p", saved or not, then edited; the app is killed.
fn new_edited_and_killed(root: &TempDir, saved: bool) {
    let mut k = kernel(&root.0);
    let source = SessionSource::New(value());
    let ShellReply::Opened { session, .. } =
        k.shell(ShellCall::Open { id: "p".into(), source, electron_profile: None }).unwrap()
    else {
        panic!("not opened")
    };
    if saved {
        k.shell(ShellCall::Save(session)).unwrap();
    }
    assert_eq!(hidden(root, "p"), !saved);
    widen(&mut k, "p", 640.);
    k.durability_barrier().unwrap();
}

/// A new project nobody saved, its work recovered after a crash, then closed
/// without a question: Home shows it, and it opens as it was. It kept the
/// mark of a project never used, so nothing showed it again.
#[test]
fn recovered_work_never_saved_before_shows_on_home() {
    for saved in [false, true] {
        let root = TempDir::new("recovery-shown");
        new_edited_and_killed(&root, saved);
        let mut k = kernel(&root.0);
        let (session, asked) = open_p(&mut k, &root, RecoveryDecision::Recover);
        assert!(asked);
        assert_eq!(width(&k, "p"), 640.);
        assert!(!hidden(&root, "p"), "shown as soon as it is recovered");
        k.shell(ShellCall::Close(session)).unwrap();
        k.shell(ShellCall::PrepareQuit).unwrap();
        drop(k);

        assert!(!hidden(&root, "p"), "saved before: {saved}");
        let mut k = kernel(&root.0);
        let (_, asked) = open_p(&mut k, &root, RecoveryDecision::Recover);
        assert!(!asked);
        assert_eq!(width(&k, "p"), 640.);
        assert!(!hidden(&root, "p"));
    }
}

/// The app dies again right after Recover, before or after another edit.
#[test]
fn recovered_work_shows_on_home_after_a_second_crash() {
    for edited in [false, true] {
        let root = TempDir::new("recovery-shown-twice");
        new_edited_and_killed(&root, false);
        let mut k = kernel(&root.0);
        open_p(&mut k, &root, RecoveryDecision::Recover);
        if edited {
            widen(&mut k, "p", 800.);
            k.durability_barrier().unwrap();
        }
        drop(k); // killed

        assert!(!hidden(&root, "p"));
        let mut k = kernel(&root.0);
        let (_, asked) = open_p(&mut k, &root, RecoveryDecision::Recover);
        assert_eq!(asked, edited);
        assert_eq!(width(&k, "p"), if edited { 800. } else { 640. });
        assert!(!hidden(&root, "p"));
    }
}

/// The other answers leave the new project as it was: Discard opens it blank
/// and still out of Home, Open as Copy shows the copy that holds the work.
#[test]
fn only_recover_shows_a_project_never_saved() {
    for choice in [RecoveryDecision::Discard, RecoveryDecision::OpenAsCopy] {
        let root = TempDir::new("recovery-not-shown");
        new_edited_and_killed(&root, false);
        let mut k = kernel(&root.0);
        let (session, asked) = open_p(&mut k, &root, choice);
        assert!(asked);
        let id = session.project.clone();
        let copy = choice == RecoveryDecision::OpenAsCopy;
        assert_eq!(width(&k, &id), if copy { 640. } else { 320. });
        k.shell(ShellCall::Close(session)).unwrap();
        drop(k);
        assert!(hidden(&root, "p"), "{choice:?}");
        let rows = LibraryStore::open(&root.0).read("projects").unwrap().unwrap();
        let shown: Vec<&str> = (rows.as_array().unwrap().iter())
            .filter(|row| row.get("unsavedNew").is_none())
            .map(|row| row.get("id").and_then(Value::as_str).unwrap())
            .collect();
        assert_eq!(shown.len(), copy as usize, "{choice:?}: {shown:?}");
    }
}

/// The app dies while a card shows the project as it was before an agent's
/// turn: the work comes back, not what the card showed.
/// Library project "p", closed, its row marked as never used and its date
/// long ago: what a build that kept the mark through Recover left.
fn left_hidden(root: &TempDir, project: Value, edit: impl FnOnce(&mut Kernel)) {
    let mut k = kernel(&root.0);
    let source = SessionSource::New(project);
    let ShellReply::Opened { session, .. } =
        k.shell(ShellCall::Open { id: "p".into(), source, electron_profile: None }).unwrap()
    else {
        panic!("not opened")
    };
    edit(&mut k);
    k.shell(ShellCall::Save(session.clone())).unwrap();
    k.shell(ShellCall::Close(session)).unwrap();
    k.shell(ShellCall::PrepareQuit).unwrap();
    drop(k);
    for key in ["projects", "projectMeta.p"] {
        let path = root.0.join(format!("store/{key}.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let marked = if key == "projects" { &mut value[0] } else { &mut value };
        assert!(marked.is_object(), "{key}: {marked}");
        marked["unsavedNew"] = true.into();
        if key == "projects" {
            marked["at"] = 1000.into();
        }
        std::fs::write(&path, value.to_string()).unwrap();
    }
    assert!(hidden(root, "p"));
}
fn at(root: &TempDir) -> f64 {
    LibraryStore::open(&root.0).projects().unwrap()[0].at.unwrap()
}
/// The app starts, `before` happens in it, then it looks at what Home leaves
/// out. Whether Home has something new.
fn start(root: &TempDir, before: impl FnOnce(&KernelHandle)) -> bool {
    let actor = KernelActor::spawn(config(&root.0));
    let k = actor.handle();
    let profile = root.0.clone();
    k.shell(ShellCall::AttachLibrary { profile, format: DiskFormat::V1_2, electron_profile: None })
        .wait()
        .unwrap()
        .unwrap();
    before(&k);
    let shown = k.show_hidden_work(&root.0).unwrap();
    assert!(!k.show_hidden_work(&root.0).unwrap(), "nothing is left to show");
    actor.shutdown();
    shown
}
fn with(key: &str, item: &str) -> Value {
    let mut project = value();
    let Value::Object(map) = &mut project else { unreachable!() };
    map.insert(key, pm_model::json::parse(item).unwrap());
    project
}

/// Work an earlier build hid shows on Home at the next start, where its edit
/// date puts it. A project nobody touched stays out.
#[test]
fn work_hidden_earlier_shows_on_home_at_the_next_start() {
    let layer = r##"[{"id":"l","name":"Box","type":"rect","start":0,"dur":1}]"##;
    let asset = r#"{"a":{"id":"a","name":"a.png","kind":"image"}}"#;
    for (what, project, edited, shows) in [
        ("blank", value(), false, false),
        ("a layer", with("layers", layer), false, true),
        ("only an asset", with("assets", asset), false, true),
        ("only a changed setting", value(), true, true),
    ] {
        let root = TempDir::new("hidden-work");
        left_hidden(&root, project, |k| {
            if edited {
                widen(k, "p", 640.);
            }
        });
        let body = std::fs::read(root.0.join("store/project.p.json")).unwrap();
        assert_eq!(start(&root, |_| {}), shows, "{what}");
        assert_eq!(hidden(&root, "p"), !shows, "{what}");
        assert_eq!(at(&root), 1000., "{what}");
        assert_eq!(std::fs::read(root.0.join("store/project.p.json")).unwrap(), body, "{what}");
        assert!(!start(&root, |_| {}), "{what}: once");
    }
}

/// A project a window has open, or with work its next open offers to
/// recover, keeps its mark: those ways say themselves when it shows.
#[test]
fn hidden_work_that_is_open_or_unrecovered_is_left_alone() {
    let root = TempDir::new("hidden-open");
    left_hidden(&root, value(), |k| widen(k, "p", 640.));
    let opened = start(&root, |k| {
        let source = SessionSource::Library { profile: root.0.clone(), project: "p".into() };
        let reply = k
            .shell(ShellCall::PrepareOpen { id: "p".into(), source, electron_profile: None })
            .wait()
            .unwrap()
            .unwrap();
        assert!(matches!(reply, ShellReply::Opened { .. }), "{reply:?}");
    });
    assert!(!opened);
    assert!(hidden(&root, "p"));

    let root = TempDir::new("hidden-journal");
    new_edited_and_killed(&root, false);
    assert!(!start(&root, |_| {}));
    assert!(hidden(&root, "p"));
    let mut k = kernel(&root.0);
    let (_, asked) = open_p(&mut k, &root, RecoveryDecision::Recover);
    assert!(asked, "the work is still offered");
    assert!(!hidden(&root, "p"));
}

/// Put Back from the Trash shows the project on Home, also one nobody saved
/// (Don't Save puts it there with its mark). So does opening it there and
/// working on it. What was never marked comes back as it was.
#[test]
fn a_project_out_of_the_trash_shows_on_home() {
    let layer = r##"[{"id":"l","name":"Box","type":"rect","start":0,"dur":1}]"##;
    for (what, project) in [("blank", value()), ("a layer", with("layers", layer))] {
        for (marked, opened) in [(true, false), (false, false), (true, true)] {
            let root = TempDir::new("put-back");
            left_hidden(&root, project.clone(), |_| {});
            let mut k = kernel(&root.0);
            if !marked {
                k.shell(ShellCall::ShowHidden(vec!["p".into()])).unwrap();
            }
            let store = LibraryStore::open(&root.0);
            let meta = || store.read("projectMeta.p").unwrap();
            let before = (store.projects().unwrap()[0].raw.clone(), meta());
            let moved = k.shell(ShellCall::Trash("p".into())).unwrap();
            assert!(matches!(moved, ShellReply::Changed(true)));
            if opened {
                let (session, _) = open_p(&mut k, &root, RecoveryDecision::Recover);
                widen(&mut k, "p", 640.);
                k.shell(ShellCall::Close(session)).unwrap();
            } else {
                let back = k.shell(ShellCall::Restore("p".into())).unwrap();
                assert!(matches!(back, ShellReply::Changed(true)));
            }
            assert!(store.trash().unwrap().is_empty());
            assert!(!hidden(&root, "p"), "{what}, marked {marked}, opened {opened}");
            if !marked {
                assert_eq!((store.projects().unwrap()[0].raw.clone(), meta()), before, "{what}");
            }
            if !opened {
                assert_eq!(at(&root), 1000., "{what}");
            }
        }
    }
}

#[test]
fn a_crash_during_a_preview_brings_back_the_work_and_not_the_preview() {
    for ended in [false, true] {
        let root = TempDir::new("recovery-preview");
        let path = saved_file(&root, value());
        let mut k = kernel(&root.0);
        let (id, _) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap();
        widen(&mut k, &id, 640.);
        let call = |k: &mut Kernel, call: GestureCall| {
            let request = Request::new(Caller::native(), Call::Gesture(call));
            k.handle(&id, request).unwrap().reply.unwrap().reply
        };
        let Reply::Gesture(gesture) = call(&mut k, GestureCall::Preview { label: "Before".into() }) else {
            panic!("no gesture")
        };
        let body = WriteBody::Commands(vec![
            CompCommand::Set {
                patch: Box::new(pm_kernel::commands::comps::CompPatch { width: Some(320.), ..Default::default() }),
            }
            .into(),
        ]);
        let shown = call(&mut k, GestureCall::Step { gesture, body, replace: true });
        assert!(matches!(shown, Reply::Applied { .. }), "{shown:?}");
        assert_eq!(width(&k, &id), 320.);
        if ended {
            call(&mut k, GestureCall::Cancel { gesture });
            assert_eq!(width(&k, &id), 640.);
            rename(&mut k, &id, "After");
        }
        k.durability_barrier().unwrap();
        drop(k); // killed

        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        assert_eq!(offered, "Recovered { truncated: false }");
        assert_eq!(width(&k, &id), 640., "ended {ended}");
        if ended {
            assert_eq!(name(&k, &id), "After");
        }
    }
}

/// The playback lane's journal of 2026-11-14. Work offered as a copy
/// (here because another program replaced the file while it was pending)
/// opens with Recover in the file's window: under the file's project id,
/// saving to the copy's library slot. It is edited, and the app is killed
/// before that session's first checkpoint lands (a large project takes
/// seconds). The copy's journal belongs in the copy's folder; it was started
/// in the file's, so the next open of the file found it, could not replay it
/// onto the file ("the given document is not this journal's base") and said
/// the project couldn't be recovered, while the copy lost its edit.
#[test]
fn a_recovered_copys_session_is_journalled_under_the_copy() {
    let root = TempDir::new("recovery-copy-chain");
    let path = saved_file(&root, value());
    let journals = root.path("journals");
    // 1. Edit the file, killed.
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Edit 1");
        k.durability_barrier().unwrap();
    }
    // Another program replaces the file meanwhile.
    std::fs::remove_file(&path).unwrap();
    let mut other = value();
    other
        .as_object_mut()
        .unwrap()
        .insert("name", Value::from("Elsewhere"));
    let mut store = DocumentStore::new_untitled(other);
    common::save_as(&mut store, &path).unwrap();
    drop(store);
    // 2. The work is offered as a copy; Recover opens the copy; an edit;
    //    killed before the session's first checkpoint.
    let copy = {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("round 2: {offered}"));
        assert!(offered.starts_with("OfferCopy"), "{offered}");
        assert_eq!(name(&k, &id), "Edit 1 — Recovered");
        widen(&mut k, &id, 400.0);
        k.durability_barrier().unwrap();
        drop(k);
        let found = copies(&root);
        assert_eq!(
            found.len(),
            1,
            "the copy's journal is in its own folder: {found:?}"
        );
        found[0].clone()
    };
    kill_before_first_checkpoint(&journals.join(&copy));
    // 3. The file opens without a refusal: the copy holds that work.
    let mut k = kernel(&root.0);
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
    assert!(id.is_some(), "the file: {offered}");
    assert_eq!(offered, "opened", "the file");
    assert_eq!(name(&k, "file"), "Elsewhere");
    drop(k);
    // 4. The copy recovers its edit, in place, under its one name.
    let mut k = kernel(&root.0);
    let opens = Opens::Library(root.0.clone(), copy.clone());
    let (id, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
    let id = id.unwrap_or_else(|| panic!("the copy: {offered}"));
    assert_eq!(offered, "Recovered { truncated: false }");
    assert_eq!(width(&k, &id), 400.0);
    assert_eq!(name(&k, &id), "Edit 1 — Recovered");
    widen(&mut k, &id, 401.0);
    k.durability_barrier().unwrap();
    drop(k);
    // 5. Killed again: still in place, one suffix, one copy.
    let mut k = kernel(&root.0);
    let (id, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
    let id = id.unwrap_or_else(|| panic!("the copy again: {offered}"));
    assert_eq!(offered, "Recovered { truncated: false }");
    assert_eq!(width(&k, &id), 401.0);
    assert_eq!(name(&k, &id), "Edit 1 — Recovered");
    assert_eq!(copies(&root), [copy]);
}

/// `project` with one layer as an older version left it: an old 3D object.
fn old_model() -> Value {
    let mut p = value();
    p.as_object_mut().unwrap().insert(
        "layers",
        pm_model::json::parse(r#"[{"id":"M","type":"shape","name":"Model","from":0,"dur":1,"on":true,"p":{},"d":{"definition":"powermove.3d.obj-model"},"fx":[]}]"#).unwrap(),
    );
    p
}
/// As [`old_model`], with a pen path from before paths had their own track.
fn old_path() -> Value {
    let vertex = |id: &str, x: f64| {
        format!(
            r#"{{"id":"{id}","p":{{"x":{{"v":{x},"kf":[],"expr":null}},"y":{{"v":5,"kf":[],"expr":null}}}}}}"#
        )
    };
    let mut p = value();
    p.as_object_mut().unwrap().insert(
        "layers",
        pm_model::json::parse(&format!(
            r##"[{{"id":"L","type":"shape","name":"Outline","from":0,"dur":1,"on":true,"p":{{}},"fx":[],"d":{{"shape":"path","color":"#ffffff","paths":[{{"id":"outline","p":{{"closed":{{"v":true,"kf":[],"expr":null}}}},"vertices":[{},{},{}]}}]}}}}]"##,
            vertex("a", 0.0),
            vertex("b", 50.0),
            vertex("c", 90.0),
        ))
        .unwrap(),
    );
    p
}
/// Writes `project` as an older version left it: a store made here would
/// already hold the upgrades an open makes, and save those.
fn older_file(root: &TempDir, project: &Value) -> Opens {
    let path = root.path("project.pmv");
    let body = pm_model::json::to_canonical_string(project);
    std::fs::write(&path, format!(r#"{{"proj":{body},"v":1}}"#)).unwrap();
    Opens::File(path)
}
/// As [`older_file`], for a project kept in the library.
fn older_library(root: &TempDir, project: &Value) -> Opens {
    let store = root.path("store");
    std::fs::create_dir_all(&store).unwrap();
    let body = pm_model::json::to_canonical_string(project);
    std::fs::write(
        store.join("project.p.json"),
        format!(r#"{{"v":"1.2.0","proj":{body}}}"#),
    )
    .unwrap();
    std::fs::write(
        store.join("projects.json"),
        r#"[{"id":"p","name":"Base","at":1,"w":320,"h":180}]"#,
    )
    .unwrap();
    Opens::Library(root.0.clone(), "p".into())
}
/// Keys the pen path of [`old_path`], in the track its open gave it.
fn key_path(k: &mut Kernel, id: &str) {
    let command = pm_kernel::commands::vector::VectorCommand::EditPath {
        layer_id: "L".into(),
        path_id: "outline".into(),
        time: 0.0,
        edit: pm_kernel::commands::vector::PathEdit::Key,
    };
    let ack = k
        .handle(
            id,
            Request::new(
                Caller::native(),
                Call::Transact {
                    label: Some("Key".into()),
                    body: vec![Command::Vector(command)].into(),
                    expected_revision: None,
                },
            ),
        )
        .unwrap()
        .reply
        .unwrap();
    assert!(
        matches!(ack.reply, Reply::Applied { changed: true, .. }),
        "{ack:?}"
    );
}
fn document(k: &Kernel, id: &str) -> String {
    pm_model::json::to_canonical_string(&k.project(id).unwrap().store().root().unwrap().to_value())
}

/// A project whose opening upgrades it, edited and killed: the edit comes
/// back in place on exactly the document it was made to, whether or not the
/// first checkpoint landed, and again after a second kill.
fn upgraded_work_comes_back(
    tag: &str,
    project: &Value,
    write: fn(&TempDir, &Value) -> Opens,
    edit: fn(&mut Kernel, &str),
) {
    for checkpointed in [false, true] {
        let root = TempDir::new(tag);
        let opens = write(&root, project);
        let folder = root.path("journals").join(match &opens {
            Opens::File(_) => "file",
            Opens::Library(_, slot) => slot,
        });
        let mut expected = None;
        for n in 1..=3 {
            let replaced = journal::sessions(&folder).pop().map(|s| keep(&s, &root));
            let mut k = kernel(&root.0);
            let (id, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
            let id = id.unwrap_or_else(|| panic!("open {n}: {offered}"));
            if let Some(expected) = &expected {
                assert_eq!(offered, "Recovered { truncated: false }", "open {n}");
                assert_eq!(&document(&k, &id), expected, "open {n}");
                assert_eq!(copies(&root), [""; 0], "open {n}: in place");
            } else {
                assert_eq!(offered, "opened");
                assert_ne!(
                    document(&k, &id),
                    pm_model::json::to_canonical_string(&pm_kernel::model::to_canonical(
                        project.clone()
                    )),
                    "the open upgraded nothing"
                );
                edit(&mut k, &id);
            }
            rename(&mut k, &id, &format!("Edit {n}"));
            k.durability_barrier().unwrap();
            expected = Some(document(&k, &id));
            drop(k);
            if !checkpointed {
                kill_before_first_checkpoint(&folder);
                if let Some(replaced) = replaced {
                    replaced.put_back();
                }
            }
        }
    }
}

#[test]
fn work_on_a_file_with_old_3d_objects_comes_back() {
    upgraded_work_comes_back("recovery-old-model", &old_model(), older_file, |_, _| {});
}
#[test]
fn work_on_a_library_project_with_old_3d_objects_comes_back() {
    upgraded_work_comes_back(
        "recovery-old-model-lib",
        &old_model(),
        older_library,
        |_, _| {},
    );
}
#[test]
fn work_on_a_file_with_older_pen_paths_comes_back() {
    upgraded_work_comes_back("recovery-old-path", &old_path(), older_file, key_path);
}
#[test]
fn work_on_a_library_project_with_older_pen_paths_comes_back() {
    upgraded_work_comes_back(
        "recovery-old-path-lib",
        &old_path(),
        older_library,
        key_path,
    );
}

/// Journals version 2.1.2 left (`fixtures/journals-2.1.2`: each project as
/// it was stored, edited there and killed before the first checkpoint, with
/// the document it had by then) still come back in place.
#[test]
fn work_the_released_app_left_comes_back() {
    for (case, library) in [
        ("plain", false),
        ("path-file", false),
        ("path-library", true),
        ("model-file", false),
        ("model-library", true),
    ] {
        let root = TempDir::new("recovery-released");
        copy_tree(
            &common::crate_dir()
                .join("tests/fixtures/journals-2.1.2")
                .join(case),
            &root.0,
        );
        let opens = if library {
            Opens::Library(root.0.clone(), "p".into())
        } else {
            Opens::File(root.path("project.pmv"))
        };
        let mut k = kernel(&root.0);
        let (id, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
        assert_eq!(offered, "Recovered { truncated: false }", "{case}");
        let expected = std::fs::read_to_string(root.path("expected.json")).unwrap();
        assert_eq!(document(&k, &id.unwrap()), expected, "{case}");
    }
}

/// The same work is refused on another project's file, though opening
/// upgrades that one too, and its journal is kept.
#[test]
fn work_on_an_upgraded_project_is_refused_on_another_base() {
    let root = TempDir::new("recovery-old-model-other");
    let mut project = old_model();
    let opens = older_file(&root, &project);
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
        rename(&mut k, &id.unwrap_or_else(|| panic!("{offered}")), "Edited");
        k.durability_barrier().unwrap();
    }
    let folder = root.path("journals/file");
    kill_before_first_checkpoint(&folder);
    let crashed = journal::sessions(&folder).pop().unwrap();
    project
        .as_object_mut()
        .unwrap()
        .insert("name", Value::from("Replaced"));
    older_file(&root, &project);
    let mut k = kernel(&root.0);
    let (_, offered) = launch_of(&mut k, &opens, RecoveryDecision::Recover);
    assert!(offered.starts_with("Unrecoverable"), "{offered}");
    assert!(crashed.join("journal-00000000.log").exists(), "kept");
}

/// Work that cannot be replayed (its base file was replaced by another
/// program, and no checkpoint landed): the offer says what it was, and its
/// journal stays on disk whatever is answered: unanswered it is asked
/// again, and Open Saved Version sets it aside, still kept.
#[test]
fn unrecoverable_work_is_described_and_kept() {
    let root = TempDir::new("recovery-unrecoverable");
    let path = saved_file(&root, value());
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "First");
        rename(&mut k, &id, "Second");
        k.durability_barrier().unwrap();
    }
    let folder = root.path("journals/file");
    kill_before_first_checkpoint(&folder);
    let crashed = journal::sessions(&folder).pop().unwrap();
    // Another program replaces the file.
    let mut other = value();
    other
        .as_object_mut()
        .unwrap()
        .insert("name", Value::from("Replaced"));
    std::fs::remove_file(&path).unwrap();
    {
        let mut store = DocumentStore::new_untitled(other);
        common::save_as(&mut store, &path).unwrap();
    }
    let ask = |k: &mut Kernel| match k
        .shell(ShellCall::PrepareOpen {
            id: "file".into(),
            source: SessionSource::File(path.clone()),
            electron_profile: None,
        })
        .unwrap()
    {
        ShellReply::RecoveryRequired { ticket, recovery } => (ticket, recovery),
        other => panic!("{other:?}"),
    };
    let mut k = kernel(&root.0);
    let (_, recovery) = ask(&mut k);
    let RecoveryResult::Unrecoverable { lost, .. } = &recovery else {
        panic!("{recovery:?}");
    };
    assert_eq!(lost.changes, 2);
    assert_eq!(lost.steps, ["Rename"]);
    assert!(lost.from.is_some() && lost.until >= lost.from, "{lost:?}");
    drop(k); // no answer
    assert!(crashed.exists(), "kept while unanswered");
    let mut k = kernel(&root.0);
    let (ticket, _) = ask(&mut k);
    let ShellReply::Opened { .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::OpenSavedVersion,
        })
        .unwrap()
    else {
        panic!("the saved version did not open");
    };
    assert_eq!(name(&k, "file"), "Replaced");
    let kept = folder.join("discarded").join(crashed.file_name().unwrap());
    assert!(
        kept.join("journal-00000000.log").exists(),
        "set aside, kept"
    );
}

/// The project file with `document`'s content saved by another writer whose
/// own history holds one undone step (its redo), `name` set and taken back.
fn other_writers_file(path: &Path, from: &Path) {
    let mut store =
        DocumentStore::open(pm_kernel::project_io::open_project(from, Default::default()).unwrap());
    store
        .execute(
            Command::SetLayerName {
                layer_id: "none".into(),
                name: "x".into(),
            },
            Origin::Interface,
        )
        .ok();
    let comp = pm_kernel::CompCommand::Set {
        patch: Box::new(pm_kernel::commands::comps::CompPatch {
            name: Some("Their edit".into()),
            ..Default::default()
        }),
    };
    store.execute(comp.into(), Origin::Interface).unwrap();
    store.undo().unwrap();
    let other = path.with_extension("other.pmv");
    common::save_as(&mut store, &other).unwrap();
    drop(store);
    std::fs::rename(&other, path).unwrap();
}

/// Review w32, finding 1. Saved A; an edit, killed; Recover, another edit,
/// killed after its checkpoint. Meanwhile another writer saves the file
/// with the same document A and a history of its own (a redo step). The
/// recovered session inherited A only as a document: adopting the file in
/// place would replace that other history on the next save. It is offered
/// as a copy, as before the ancestors were carried.
#[test]
fn an_inherited_base_needs_the_history_it_had() {
    let root = TempDir::new("recovery-inherited-history");
    let path = saved_file(&root, value());
    for round in 1..=2 {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("round {round}: {offered}"));
        rename(&mut k, &id, &format!("Edit {round}"));
        k.durability_barrier().unwrap();
    }
    let original = root.path("original-copy.pmv");
    std::fs::copy(&path, &original).unwrap();
    other_writers_file(&path, &original);
    let mut k = kernel(&root.0);
    let (_, offered) = launch(&mut k, &path, RecoveryDecision::OpenAsCopy);
    assert!(offered.starts_with("OfferCopy"), "{offered}");
}

/// Review w32, finding 2. A recoverable session S1; then a kill while the
/// replacement session was being created, before its header: an empty
/// newest session. The open still finds S1's work and offers it.
#[test]
fn a_half_created_session_hides_nothing() {
    let root = TempDir::new("recovery-half-created");
    let path = saved_file(&root, value());
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Edited");
        k.durability_barrier().unwrap();
    }
    let folder = root.path("journals/file");
    // What an older build left: the folder made, no header yet; and what this
    // build would leave: its staging folder.
    std::fs::create_dir_all(folder.join("s999999999999999999999999-0000000001")).unwrap();
    std::fs::create_dir_all(folder.join(".creating-s999999999999999999999999-0000000002")).unwrap();
    let mut k = kernel(&root.0);
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
    let id = id.unwrap_or_else(|| panic!("{offered}"));
    assert_eq!(offered, "Recovered { truncated: false }");
    assert_eq!(name(&k, &id), "Edited");
}

/// A session's last segment ends in a torn line (killed mid-append).
fn tear_tail(session: &Path) {
    use std::io::Write;
    let mut segments: Vec<_> = std::fs::read_dir(session)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("journal-")
        })
        .collect();
    segments.sort();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(segments.last().unwrap())
        .unwrap();
    f.write_all(b"0123456789abcdef {\"t\":\"rev\",\"b\":")
        .unwrap();
}

/// Review w32, finding 4, the trigger. S1 recovered with a torn tail
/// (accepted as truncated); Recover, an edit in S2, killed before S2's first
/// checkpoint. S2 continues from S1's accepted prefix, which replays to
/// exactly what S2 adopted: both come back.
#[test]
fn a_torn_tail_recovered_then_killed_again_recovers() {
    let root = TempDir::new("recovery-torn");
    let path = saved_file(&root, value());
    let folder = root.path("journals/file");
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Before the tear");
        k.durability_barrier().unwrap();
    }
    let s1 = journal::sessions(&folder).pop().unwrap();
    tear_tail(&s1);
    let kept = keep(&s1, &root);
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        assert_eq!(offered, "Recovered { truncated: true }");
        widen(&mut k, &id, 333.0);
        k.durability_barrier().unwrap();
    }
    kill_before_first_checkpoint(&folder);
    kept.put_back();
    let mut k = kernel(&root.0);
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
    let id = id.unwrap_or_else(|| panic!("{offered}"));
    assert_eq!(name(&k, &id), "Before the tear");
    assert_eq!(width(&k, &id), 333.0);
}

/// Review w32, finding 4. Work that cannot be replayed, whose session
/// continues from an earlier one (killed before its first checkpoint):
/// Open Saved Version sets both aside, and a clean close of the saved
/// version deletes neither.
#[test]
fn open_saved_version_keeps_what_the_set_aside_session_needs() {
    let root = TempDir::new("recovery-archive-chain");
    let path = saved_file(&root, value());
    let folder = root.path("journals/file");
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "First");
        k.durability_barrier().unwrap();
    }
    let s1 = journal::sessions(&folder).pop().unwrap();
    let kept = keep(&s1, &root);
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Second");
        k.durability_barrier().unwrap();
    }
    kill_before_first_checkpoint(&folder);
    kept.put_back();
    let s2 = journal::sessions(&folder).pop().unwrap();
    assert_ne!(s1, s2);
    // S2's records no longer apply (a revision gap): unrecoverable.
    let segment = s2.join("journal-00000000.log");
    let text = std::fs::read_to_string(&segment).unwrap();
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let rev = lines
        .iter()
        .position(|l| l.contains("\"t\":\"rev\""))
        .expect("a rev record");
    let json = lines[rev]
        .split_once(' ')
        .unwrap()
        .1
        .replace("\"b\":", "\"b\":9");
    let sum = &pm_model::hash::sha256_hex(json.as_bytes())[..16];
    lines[rev] = format!("{sum} {json}");
    std::fs::write(&segment, lines.join("\n") + "\n").unwrap();
    let mut k = kernel(&root.0);
    let reply = k
        .shell(ShellCall::PrepareOpen {
            id: "file".into(),
            source: SessionSource::File(path.clone()),
            electron_profile: None,
        })
        .unwrap();
    let ShellReply::RecoveryRequired { ticket, recovery } = reply else {
        panic!("{reply:?}");
    };
    assert!(
        matches!(recovery, RecoveryResult::Unrecoverable { .. }),
        "{recovery:?}"
    );
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::OpenSavedVersion,
        })
        .unwrap()
    else {
        panic!("the saved version did not open");
    };
    k.shell(ShellCall::Close(session)).unwrap();
    drop(k);
    let discarded = folder.join("discarded");
    for s in [&s1, &s2] {
        assert!(
            discarded
                .join(s.file_name().unwrap())
                .join("journal-00000000.log")
                .exists(),
            "{s:?} kept beside the other"
        );
    }
}

/// Review w32, finding 5. Work recovered into a copy is durable in the
/// copy: the journal it came from is retired, not kept in `discarded/`.
#[test]
fn a_materialised_copy_retires_its_source_journal() {
    let root = TempDir::new("recovery-copy-retired");
    let path = saved_file(&root, value());
    let folder = root.path("journals/file");
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Edited");
        k.durability_barrier().unwrap();
    }
    let crashed = journal::sessions(&folder).pop().unwrap();
    std::fs::remove_file(&path).unwrap();
    let mut other = value();
    other
        .as_object_mut()
        .unwrap()
        .insert("name", Value::from("Elsewhere"));
    let mut store = DocumentStore::new_untitled(other);
    common::save_as(&mut store, &path).unwrap();
    drop(store);
    let mut k = kernel(&root.0);
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::OpenAsCopy);
    let id = id.unwrap_or_else(|| panic!("{offered}"));
    assert!(offered.starts_with("OfferCopy"), "{offered}");
    assert_eq!(name(&k, &id), "Edited — Recovered");
    assert!(!crashed.exists(), "the source session is retired");
    assert!(
        !folder
            .join("discarded")
            .join(crashed.file_name().unwrap())
            .exists(),
        "not archived"
    );
}

/// Review w32 re-check, finding 1. An edit fully journalled, then a layer
/// name with an emoji whose append a machine crash cut inside the emoji's
/// bytes, before the session's first checkpoint. The header is intact: the
/// session is offered, with the complete edit, not skipped (and later
/// deleted by a clean close).
#[test]
fn a_tail_torn_inside_a_character_hides_nothing() {
    let root = TempDir::new("recovery-torn-utf8");
    let path = saved_file(&root, value());
    let folder = root.path("journals/file");
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "Complete");
        rename(&mut k, &id, "Torn \u{1F3AC} scene");
        k.durability_barrier().unwrap();
    }
    kill_before_first_checkpoint(&folder);
    let session = journal::sessions(&folder).pop().unwrap();
    let segment = session.join("journal-00000000.log");
    let bytes = std::fs::read(&segment).unwrap();
    let emoji = "\u{1F3AC}".as_bytes();
    let at = bytes
        .windows(emoji.len())
        .position(|w| w == emoji)
        .expect("the emoji in the journal");
    std::fs::write(&segment, &bytes[..at + 2]).unwrap();
    let mut k = kernel(&root.0);
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
    let id = id.unwrap_or_else(|| panic!("{offered}"));
    assert_eq!(offered, "Recovered { truncated: true }");
    assert_eq!(name(&k, &id), "Complete");
}

/// Review w32 re-check, finding 3. Saved A; an edit, killed; Recover,
/// another edit, killed before that session's first checkpoint (it
/// continues the first). Another writer saves the file with the same
/// document A and its own history. Replaying from the predecessor must not
/// bring back the predecessor's hash-only base: offered as a copy.
#[test]
fn a_continued_session_matches_only_its_own_bases() {
    let root = TempDir::new("recovery-continued-bases");
    let path = saved_file(&root, value());
    let folder = root.path("journals/file");
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "R");
        k.durability_barrier().unwrap();
    }
    let kept = keep(&journal::sessions(&folder).pop().unwrap(), &root);
    {
        let mut k = kernel(&root.0);
        let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
        let id = id.unwrap_or_else(|| panic!("{offered}"));
        rename(&mut k, &id, "T");
        k.durability_barrier().unwrap();
    }
    kill_before_first_checkpoint(&folder);
    kept.put_back();
    let original = root.path("original-copy.pmv");
    std::fs::copy(&path, &original).unwrap();
    other_writers_file(&path, &original);
    let mut k = kernel(&root.0);
    let (_, offered) = launch(&mut k, &path, RecoveryDecision::OpenAsCopy);
    assert!(offered.starts_with("OfferCopy"), "{offered}");
}

/// PM-360. A library project that opens as a copy each time (here: its
/// file is missing on this Mac, as for a "— Native" project made from an
/// original-app project): opened, edited, saved, renamed, killed before
/// the save's journal checkpoint landed. Its journal was kept with the copy
/// that open made, which no later open looks at: the next open asked
/// nothing and the rename was lost. And the save's journal took the copy's
/// saved state, which the next open does not read, as its base: replayed
/// onto the project that opens, it could not be recovered. Now the next
/// open of the same project asks, and Recover brings the rename back.
#[test]
fn a_project_opened_as_a_copy_recovers_on_the_next_open() {
    let root = TempDir::new("recovery-as-copy");
    // The project is in another library (the original app's): it opens as a
    // copy in this one. (A project of this library whose file is gone opens
    // as itself: PM-421.)
    let orig = TempDir::new("copy-source");
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&orig.0, DiskFormat::V1_2, None).unwrap();
        let mut project = value();
        let o = project.as_object_mut().unwrap();
        o.insert("id", Value::from("sync"));
        o.insert("name", Value::from("Sync — Native"));
        let meta = pm_model::json::parse(&format!(
            r#"{{"file":{{"path":"{}"}}}}"#,
            root.path("gone/Sync.pmv").display()
        ))
        .unwrap();
        w.save_project("sync", project, Value::Null, Value::Null, meta)
            .unwrap();
    }
    let kept;
    let open = |k: &mut Kernel| {
        k.shell(ShellCall::PrepareOpen {
            id: "sync".into(),
            source: SessionSource::Library {
                profile: orig.0.clone(),
                project: "sync".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    };
    {
        let mut k = kernel(&root.0);
        let ShellReply::Opened {
            session, decision, ..
        } = open(&mut k)
        else {
            panic!("not opened")
        };
        assert!(
            matches!(decision, pm_kernel::locks::OpenDecision::AsCopy(_)),
            "{decision:?}"
        );
        rename(&mut k, &session.project, "Before saving");
        k.durability_barrier().unwrap();
        let before_save = journal::sessions(&root.path("journals/sync"))
            .pop()
            .unwrap();
        kept = keep(&before_save, &root);
        k.shell(ShellCall::Save(session.clone())).unwrap();
        rename(&mut k, &session.project, "Renamed after saving");
        k.durability_barrier().unwrap();
    }
    // Killed a moment after the rename: the session the save started has
    // no checkpoint yet, and the one before it is still there.
    kill_before_first_checkpoint(&root.path("journals/sync"));
    kept.put_back();
    let mut k = kernel(&root.0);
    let reply = open(&mut k);
    let ShellReply::RecoveryRequired { ticket, recovery } = reply else {
        panic!("no recovery question: {reply:?}");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("{recovery:?} did not open");
    };
    // Recovered in the copy the save went to, which the next open of the
    // project takes up again (PM-379).
    assert!(
        name(&k, &session.project).starts_with("Renamed after saving"),
        "{}",
        name(&k, &session.project)
    );
    // Renamed again after Recover and killed: that rename is asked for too.
    rename(&mut k, &session.project, "Renamed after recovering");
    k.durability_barrier().unwrap();
    drop(k);
    let mut k = kernel(&root.0);
    let reply = open(&mut k);
    let ShellReply::RecoveryRequired { ticket, .. } = reply else {
        panic!("the rename after Recover was not offered: {reply:?}");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert!(
        name(&k, &session.project).starts_with("Renamed after recovering"),
        "{}",
        name(&k, &session.project)
    );
}

/// PM-379. A library project that opens as a copy (its file is missing on
/// this Mac: a "— Native" project made from an original-app project) is
/// edited, saved and closed, and the app quits. Opened again the way the
/// app reopens it (the entry the person opened), it made another copy of the
/// entry and showed the state from before the save; the save was only in the
/// copy the first open made. Now the open takes up the copy made last time:
/// the saved edit comes back, and however often it is opened Home lists the
/// entry and that one copy.
#[test]
fn a_project_opened_as_a_copy_reopens_with_its_saved_edits() {
    let root = TempDir::new("reopen-as-copy");
    // The project is in another library (the original app's): it opens as a
    // copy in this one. (A project of this library whose file is gone opens
    // as itself: PM-421.)
    let orig = TempDir::new("copy-source");
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&orig.0, DiskFormat::V1_2, None).unwrap();
        let mut project = value();
        let o = project.as_object_mut().unwrap();
        o.insert("id", Value::from("sync"));
        o.insert("name", Value::from("Sync — Native"));
        let meta = pm_model::json::parse(&format!(
            r#"{{"file":{{"path":"{}"}}}}"#,
            root.path("gone/Sync.pmv").display()
        ))
        .unwrap();
        w.save_project("sync", project, Value::Null, Value::Null, meta)
            .unwrap();
    }
    let open = |k: &mut Kernel| {
        let ShellReply::Opened {
            session, decision, ..
        } = k
            .shell(ShellCall::PrepareOpen {
                id: "sync".into(),
                source: SessionSource::Library {
                    profile: orig.0.clone(),
                    project: "sync".into(),
                },
                electron_profile: None,
            })
            .unwrap()
        else {
            panic!("not opened")
        };
        assert!(
            matches!(decision, pm_kernel::locks::OpenDecision::AsCopy(_)),
            "{decision:?}"
        );
        session
    };
    let entries = || {
        let mut rows: Vec<String> = pm_kernel::library::LibraryStore::open(&root.0)
            .projects()
            .unwrap()
            .into_iter()
            .map(|row| format!("{} {}", row.id, row.name))
            .collect();
        rows.sort();
        rows
    };
    {
        let mut k = kernel(&root.0);
        let session = open(&mut k);
        assert_eq!(width(&k, &session.project), 320.);
        widen(&mut k, &session.project, 640.);
        k.shell(ShellCall::Save(session.clone())).unwrap();
        k.shell(ShellCall::Close(session)).unwrap();
    }
    let after_save = entries();
    eprintln!("after the save: {after_save:?}");
    for reopen in 1..=2 {
        let mut k = kernel(&root.0);
        let session = open(&mut k);
        assert_eq!(
            width(&k, &session.project),
            640.,
            "open {reopen} after the save shows the state before it"
        );
        k.shell(ShellCall::Close(session)).unwrap();
        assert_eq!(entries(), after_save, "open {reopen} made another entry");
    }
    // This library holds the one copy; the project stays in its own.
    assert_eq!(after_save.len(), 1, "{after_save:?}");
    // Work not saved in that copy, then a forced quit: the next open asks,
    // and Recover brings it back in the same copy.
    {
        let mut k = kernel(&root.0);
        let session = open(&mut k);
        widen(&mut k, &session.project, 800.);
        k.durability_barrier().unwrap();
    }
    let mut k = kernel(&root.0);
    let reply = k
        .shell(ShellCall::PrepareOpen {
            id: "sync".into(),
            source: SessionSource::Library {
                profile: orig.0.clone(),
                project: "sync".into(),
            },
            electron_profile: None,
        })
        .unwrap();
    let ShellReply::RecoveryRequired { ticket, .. } = reply else {
        panic!("no recovery question: {reply:?}");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(width(&k, &session.project), 800.);
    // More unsaved work after Recover, and another forced quit: the next
    // open asks again (the recovered session journals where it looks).
    widen(&mut k, &session.project, 960.);
    k.durability_barrier().unwrap();
    drop(k);
    let mut k = kernel(&root.0);
    let reply = k
        .shell(ShellCall::PrepareOpen {
            id: "sync".into(),
            source: SessionSource::Library {
                profile: orig.0.clone(),
                project: "sync".into(),
            },
            electron_profile: None,
        })
        .unwrap();
    let ShellReply::RecoveryRequired { ticket, .. } = reply else {
        panic!("the work after Recover was not offered: {reply:?}");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(width(&k, &session.project), 960.);
    k.shell(ShellCall::Save(session.clone())).unwrap();
    k.shell(ShellCall::Close(session)).unwrap();
    assert_eq!(entries(), after_save, "the recovery made another entry");
}

/// PM-379 review. A copy duplicated on Home is a project of its own: it
/// does not stand in for the project its copy did. Opened as a copy C, saved;
/// C duplicated to D; C edited and saved, then D edited and saved last. The
/// next open of the project took D (the newest entry recorded as made from
/// it) without C's edit, and saved there. Now it takes C.
#[test]
fn a_duplicated_copy_does_not_take_over_its_project() {
    let root = TempDir::new("duplicated-copy");
    // The project is in another library (the original app's): it opens as a
    // copy in this one. (A project of this library whose file is gone opens
    // as itself: PM-421.)
    let orig = TempDir::new("copy-source");
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&orig.0, DiskFormat::V1_2, None).unwrap();
        let mut project = value();
        let o = project.as_object_mut().unwrap();
        o.insert("id", Value::from("sync"));
        o.insert("name", Value::from("Sync — Native"));
        let meta = pm_model::json::parse(&format!(
            r#"{{"file":{{"path":"{}"}}}}"#,
            root.path("gone/Sync.pmv").display()
        ))
        .unwrap();
        w.save_project("sync", project, Value::Null, Value::Null, meta)
            .unwrap();
    }
    let open = |k: &mut Kernel, id: &str| {
        let ShellReply::Opened { session, .. } = k
            .shell(ShellCall::PrepareOpen {
                id: id.into(),
                source: SessionSource::Library {
                    profile: if id == "sync" { orig.0.clone() } else { root.0.clone() },
                    project: id.into(),
                },
                electron_profile: None,
            })
            .unwrap()
        else {
            panic!("{id} not opened")
        };
        session
    };
    let edit = |k: &mut Kernel, id: &str, w: f64| {
        let session = open(k, id);
        widen(k, &session.project, w);
        k.shell(ShellCall::Save(session.clone())).unwrap();
        k.shell(ShellCall::Close(session)).unwrap();
    };
    let mut k = kernel(&root.0);
    edit(&mut k, "sync", 400.);
    let copy = pm_kernel::library::LibraryStore::open(&root.0)
        .projects()
        .unwrap()
        .into_iter()
        .map(|row| row.id)
        .find(|id| id != "sync")
        .expect("the copy");
    k.shell(ShellCall::Duplicate {
        project: copy.clone(),
        id: "duplicate".into(),
        name: "Sync — Native copy".into(),
    })
    .unwrap();
    edit(&mut k, &copy, 700.);
    std::thread::sleep(std::time::Duration::from_millis(20));
    edit(&mut k, "duplicate", 500.);
    let session = open(&mut k, "sync");
    assert_eq!(
        width(&k, &session.project),
        700.,
        "the project opened the duplicate, not its copy"
    );
}

/// PM-385. Home renames a project no window has open where it is kept. A
/// project with work a session left without saving (a forced quit) is not
/// renamed: the work is replayed onto what the project holds, which a rename
/// would change; the next open offers it, and once it is recovered and the
/// project closed, the rename goes through and the next open asks nothing.
#[test]
fn a_closed_project_is_renamed_unless_it_has_unsaved_work() {
    let root = TempDir::new("rename-closed");
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None).unwrap();
        let mut project = value();
        project
            .as_object_mut()
            .unwrap()
            .insert("id", Value::from("film"));
        w.save_project("film", project, Value::Null, Value::Null, Value::Null)
            .unwrap();
    }
    let prepare = |k: &mut Kernel| {
        k.shell(ShellCall::PrepareOpen {
            id: "film".into(),
            source: SessionSource::Library {
                profile: root.0.clone(),
                project: "film".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    };
    let rename = |k: &mut Kernel, name: &str| {
        k.shell(ShellCall::Rename {
            project: "film".into(),
            name: name.into(),
        })
        .unwrap()
    };
    let row_name = || {
        pm_kernel::library::LibraryStore::open(&root.0)
            .projects()
            .unwrap()
            .into_iter()
            .find(|row| row.id == "film")
            .unwrap()
            .name
    };
    {
        let mut k = kernel(&root.0);
        let ShellReply::Opened { session, .. } = prepare(&mut k) else {
            panic!("not opened")
        };
        widen(&mut k, &session.project, 640.);
        k.durability_barrier().unwrap();
    }
    let mut k = kernel(&root.0);
    assert!(matches!(rename(&mut k, "Other"), ShellReply::HasUnsavedWork));
    assert_eq!(row_name(), "Base");
    let ShellReply::RecoveryRequired { ticket, .. } = prepare(&mut k) else {
        panic!("the unsaved work was not offered");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(width(&k, &session.project), 640.);
    assert!(
        k.shell(ShellCall::Rename {
            project: "film".into(),
            name: "Open".into(),
        })
        .is_err(),
        "an open project is renamed by its window"
    );
    k.shell(ShellCall::Close(session)).unwrap();
    assert!(matches!(rename(&mut k, "Other"), ShellReply::Changed(true)));
    assert_eq!(row_name(), "Other");
    let ShellReply::Opened { session, .. } = prepare(&mut k) else {
        panic!("a recovery question after the rename");
    };
    assert_eq!(name(&k, &session.project), "Other");
    assert_eq!(width(&k, &session.project), 640.);
}

/// A rename changes the name, not when the project was last edited: Home
/// keeps it where it was, with its date (PM-385).
#[test]
fn a_rename_keeps_the_projects_place_and_date() {
    let root = TempDir::new("rename-place");
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None).unwrap();
        for id in ["film", "reel"] {
            let mut project = value();
            project
                .as_object_mut()
                .unwrap()
                .insert("id", Value::from(id));
            w.save_project(id, project, Value::Null, Value::Null, Value::Null)
                .unwrap();
        }
    }
    let rows = || {
        pm_kernel::library::LibraryStore::open(&root.0)
            .projects()
            .unwrap()
            .into_iter()
            .map(|row| (row.id, row.name, row.at))
            .collect::<Vec<_>>()
    };
    let before = rows();
    assert_eq!(before[0].0, "reel");
    let store = || pm_kernel::library::LibraryStore::open(&root.0);
    let body = || std::fs::read(store().dir().join("project.film.json")).unwrap();
    let saved = body();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let mut k = kernel(&root.0);
    assert!(matches!(
        k.shell(ShellCall::Rename {
            project: "film".into(),
            name: "Renamed".into(),
        })
        .unwrap(),
        ShellReply::Changed(true)
    ));
    k.durability_barrier().unwrap();
    let after = rows();
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1], ("film".into(), "Renamed".into(), before[1].2));
    assert_eq!(body(), saved, "a rename leaves the body as it was");
    let prepare = |k: &mut Kernel| {
        k.shell(ShellCall::PrepareOpen {
            id: "film".into(),
            source: SessionSource::Library {
                profile: root.0.clone(),
                project: "film".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    };
    let ShellReply::Opened { session, .. } = prepare(&mut k) else {
        panic!("not opened");
    };
    assert_eq!(name(&k, &session.project), "Renamed");
    // An edit, then a crash: the mark stays; Don't Save writes the saved
    // project again, under the name, and the mark comes off.
    widen(&mut k, &session.project, 640.);
    k.durability_barrier().unwrap();
    drop(k);
    assert_eq!(store().renamed("film").unwrap().as_deref(), Some("Renamed"));
    assert_eq!(body(), saved, "a crash leaves the body as it was");
    let mut k = kernel(&root.0);
    let ShellReply::RecoveryRequired { ticket, .. } = prepare(&mut k) else {
        panic!("the unsaved work was not offered");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Discard,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(name(&k, &session.project), "Renamed");
    k.shell(ShellCall::Close(session)).unwrap();
    k.durability_barrier().unwrap();
    assert_eq!(store().renamed("film").unwrap(), None);
    let p = store().load("film").unwrap().unwrap();
    assert_eq!(p.project.get("name").and_then(Value::as_str), Some("Renamed"));
    // Renamed again while closed: marked, the body untouched; a save writes
    // the name into the body, and the mark comes off.
    let saved = body();
    k.shell(ShellCall::Rename {
        project: "film".into(),
        name: "Again".into(),
    })
    .unwrap();
    k.durability_barrier().unwrap();
    assert_eq!(store().renamed("film").unwrap().as_deref(), Some("Again"));
    assert_eq!(body(), saved);
    let ShellReply::Opened { session, .. } = prepare(&mut k) else {
        panic!("not opened");
    };
    widen(&mut k, &session.project, 480.);
    k.shell(ShellCall::Save(session.clone())).unwrap();
    k.durability_barrier().unwrap();
    assert_eq!(store().renamed("film").unwrap(), None);
    let p = store().load("film").unwrap().unwrap();
    assert_eq!(p.project.get("name").and_then(Value::as_str), Some("Again"));
    assert!(rows().iter().any(|(id, name, _)| id == "film" && name == "Again"));
}

/// A body saved while its project is in the Trash (quit compaction of
/// recovered work) names its row there and takes off a rename's mark: Put
/// Back then opens the saved name, not the older rename (Sol review, PM-385).
#[test]
fn a_body_saved_in_the_trash_names_its_row_and_takes_off_a_renames_mark() {
    let root = TempDir::new("rename-trash");
    let writer = || {
        pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None).unwrap()
    };
    let named = |name: &str| {
        let mut project = value();
        let m = project.as_object_mut().unwrap();
        m.insert("id", Value::from("film"));
        m.insert("name", Value::from(name));
        project
    };
    writer()
        .save_project("film", named("A"), Value::Null, Value::Null, Value::Null)
        .unwrap();
    {
        let mut k = kernel(&root.0);
        k.shell(ShellCall::Rename {
            project: "film".into(),
            name: "B".into(),
        })
        .unwrap();
        k.durability_barrier().unwrap();
    }
    {
        let w = writer();
        assert!(w.trash("film").unwrap());
        w.compact_project("film", named("C"), Value::Null, Value::Null, Value::Null)
            .unwrap();
        let store = w.store();
        let row = store.trash().unwrap().into_iter().find(|r| r.id == "film").unwrap();
        assert_eq!(row.name, "C", "the trashed row says what the body says");
        assert_eq!(store.renamed("film").unwrap(), None);
        assert!(w.restore("film").unwrap());
    }
    let mut k = kernel(&root.0);
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::PrepareOpen {
            id: "film".into(),
            source: SessionSource::Library {
                profile: root.0.clone(),
                project: "film".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(name(&k, &session.project), "C");
}

/// Metadata naming a backing file in the library's own `recovery-files` that
/// is gone (an earlier copy's file): the project has a body of its own, so it
/// is a library project, and it opens as a copy (its file is offline).
fn offline_file(root: &Path) -> Value {
    let store = pm_kernel::library::LibraryStore::open(root).dir().to_path_buf();
    let path = store.parent().unwrap().join("recovery-files").join("film.pmv");
    let mut file = pm_model::json::Map::new();
    file.insert("path", Value::from(path.to_string_lossy().into_owned()));
    let mut meta = pm_model::json::Map::new();
    meta.insert("file", Value::Object(file));
    Value::Object(meta)
}
/// A quit folds in nothing the person did not choose: work a forced quit
/// left in a project no window has open stays in its journal, untouched, and
/// the next open asks (Recover question), whether it would replay cleanly,
/// its file is gone, or its saved project changed under it; no entry is made
/// (acceptance run 16, Sol review). Work the person recovered and kept open
/// is saved by the quit, and the next open asks nothing.
#[test]
fn a_quit_folds_in_nothing_the_person_did_not_choose() {
    let library = |root: &Path| pm_kernel::library::LibraryStore::open(root);
    let rows = |root: &Path| {
        library(root)
            .projects()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect::<Vec<_>>()
    };
    let prepare = |k: &mut Kernel, root: &Path| {
        k.shell(ShellCall::PrepareOpen {
            id: "film".into(),
            source: SessionSource::Library {
                profile: root.to_path_buf(),
                project: "film".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    };
    // A saved project with work a killed session left: widened to 640.
    let killed = |name: &str| {
        let root = TempDir::new(name);
        pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None)
            .unwrap()
            .save_project(
                "film",
                {
                    let mut p = value();
                    p.as_object_mut().unwrap().insert("id", Value::from("film"));
                    p
                },
                Value::Null,
                Value::Null,
                Value::Null,
            )
            .unwrap();
        {
            let mut k = kernel(&root.0);
            let ShellReply::Opened { session, .. } = prepare(&mut k, &root.0) else {
                panic!("not opened");
            };
            widen(&mut k, &session.project, 640.);
            k.durability_barrier().unwrap();
        }
        root
    };
    let journals = |root: &Path| journal::sessions(&root.join("journals/film"));
    for (case, change) in [
        ("quit-clean", ""),
        ("quit-offline", "file"),
        ("quit-base-changed", "body"),
    ] {
        let root = killed(case);
        {
            let w = pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None)
                .unwrap();
            if change == "file" {
                w.set("projectMeta.film", offline_file(&root.0)).unwrap();
            } else if change == "body" {
                let mut p = value();
                let m = p.as_object_mut().unwrap();
                m.insert("id", Value::from("film"));
                m.insert("name", Value::from("Changed"));
                w.save_project("film", p, Value::Null, Value::Null, Value::Null)
                    .unwrap();
            }
            w.flush().unwrap();
        }
        let before = (rows(&root.0), journals(&root.0));
        assert!(!before.1.is_empty(), "{case}: work left");
        kernel(&root.0).shell(ShellCall::PrepareQuit).unwrap();
        assert_eq!((rows(&root.0), journals(&root.0)), before, "{case}: left untouched");
        let mut k = kernel(&root.0);
        assert!(
            matches!(prepare(&mut k, &root.0), ShellReply::RecoveryRequired { .. }),
            "{case}: the next open asks"
        );
    }
    // Recovered by the person and kept open: the quit saves it.
    let root = killed("quit-accepted");
    let mut k = kernel(&root.0);
    let ShellReply::RecoveryRequired { ticket, .. } = prepare(&mut k, &root.0) else {
        panic!("not asked");
    };
    k.shell(ShellCall::DecideRecovery {
        ticket,
        decision: RecoveryDecision::Recover,
    })
    .unwrap();
    k.shell(ShellCall::PrepareQuit).unwrap();
    drop(k);
    let mut k = kernel(&root.0);
    let ShellReply::Opened { session, .. } = prepare(&mut k, &root.0) else {
        panic!("accepted work asks again");
    };
    assert_eq!(width(&k, &session.project), 640.);
    assert_eq!(rows(&root.0), vec![("film".to_owned(), "Base".to_owned())]);
}

/// Opening a library project whose file is gone, from Home or as a launch
/// restores its tab (both open it by its library id), opens it as itself:
/// never a new "— Native" entry, however often and however its library is
/// named (its profile, or its store folder as a quit and a copy's reopen
/// name it). A copy an earlier build made for it is reopened instead
/// (PM-379). PM-361, PM-421.
#[test]
fn an_offline_project_opens_as_itself_and_an_earlier_copy_is_reopened() {
    let root = TempDir::new("offline-open");
    let store = pm_kernel::library::LibraryStore::open(&root.0).dir().to_path_buf();
    let save = |id: &str, meta: Value| {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None).unwrap();
        let mut p = value();
        p.as_object_mut().unwrap().insert("id", Value::from(id));
        w.save_project(id, p, Value::Null, Value::Null, meta).unwrap();
        w.flush().unwrap();
    };
    let ids = || {
        pm_kernel::library::LibraryStore::open(&root.0)
            .projects()
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let open = |k: &mut Kernel, round: usize, profile: &Path, project: &str| {
        let ShellReply::Opened { session, .. } = k
            .shell(ShellCall::PrepareOpen {
                id: format!("open{round}"),
                source: SessionSource::Library {
                    profile: profile.to_path_buf(),
                    project: project.into(),
                },
                electron_profile: None,
            })
            .unwrap()
        else {
            panic!("round {round}: not opened");
        };
        let slot = match k.session_metadata(&session.project).unwrap().destination {
            SessionDestination::Library(slot) => slot,
            other => panic!("round {round}: {other:?}"),
        };
        k.shell(ShellCall::Close(session)).unwrap();
        k.durability_barrier().unwrap();
        slot
    };
    save("reel", offline_file(&root.0));
    // An old copy of another project, opened as its own entry (a restored
    // tab of a copy: run 17's "Run6 — Native ×5").
    save("copyfive", offline_file(&root.0));
    let before = ids();
    let mut k = kernel(&root.0);
    for (round, (profile, project)) in [
        (root.0.clone(), "reel"),
        (store.clone(), "reel"),
        (root.0.clone(), "copyfive"),
        (store.clone(), "copyfive"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(open(&mut k, round, &profile, project), project, "round {round}: as itself");
        assert_eq!(ids(), before, "round {round}: no entry made");
    }
    drop(k);
    // A project an earlier build copied when its file was gone (the copy
    // recorded under the store folder's name) reopens that copy, where its
    // work went.
    save("film", offline_file(&root.0));
    let hash = pm_kernel::base_hash_of(
        &pm_kernel::library::LibraryStore::open(&root.0)
            .load("film")
            .unwrap()
            .unwrap()
            .project,
    );
    let record = pm_model::json::parse(&format!(
        r#"{{"copyOf":{{"entry":"film","library":{},"reason":"OfflineFile","source":{{"hash":"{hash}"}}}}}}"#,
        pm_model::json::to_canonical_string(&Value::from(store.to_string_lossy().into_owned())),
    ))
    .unwrap();
    // The copy holds work of its own (wider: 700), as an edited copy does.
    {
        let w =
            pm_kernel::persistence::LibraryWriter::open(&root.0, DiskFormat::V1_2, None).unwrap();
        let mut p = value();
        let m = p.as_object_mut().unwrap();
        m.insert("id", Value::from("copyold"));
        m.insert("w", Value::from(700.));
        w.save_project("copyold", p, Value::Null, Value::Null, record).unwrap();
        w.flush().unwrap();
    }
    let before = ids();
    let mut k = kernel(&root.0);
    for (round, profile) in [root.0.clone(), store.clone()].into_iter().enumerate() {
        assert_eq!(open(&mut k, round, &profile, "film"), "copyold", "round {round}: its copy");
        assert_eq!(ids(), before, "round {round}: no entry made");
    }
    // Edited in that copy and killed: the next open of the project asks, and
    // Recover brings the work back in the same copy.
    let film = |k: &mut Kernel| {
        k.shell(ShellCall::PrepareOpen {
            id: "film".into(),
            source: SessionSource::Library {
                profile: root.0.clone(),
                project: "film".into(),
            },
            electron_profile: None,
        })
        .unwrap()
    };
    let ShellReply::Opened { session, .. } = film(&mut k) else {
        panic!("not opened");
    };
    assert_eq!(width(&k, &session.project), 700., "the copy's own work");
    widen(&mut k, &session.project, 800.);
    k.durability_barrier().unwrap();
    drop(k);
    let mut k = kernel(&root.0);
    let ShellReply::RecoveryRequired { ticket, .. } = film(&mut k) else {
        panic!("the copy's unsaved work was not offered");
    };
    let ShellReply::Opened { session, .. } = k
        .shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .unwrap()
    else {
        panic!("not opened");
    };
    assert_eq!(width(&k, &session.project), 800.);
    assert!(matches!(
        k.session_metadata(&session.project).unwrap().destination,
        SessionDestination::Library(slot) if slot == "copyold"
    ));
    assert_eq!(ids(), before, "recovered in the copy, no entry made");
}

/// A project saved to its own file has no library body: when the file is
/// gone, work a forced quit left is offered by the Recover question like any
/// other, never turned into an entry or set aside before the person
/// chooses; Discard sets it aside, Recover makes the one recovered copy
/// (Sol review of PM-405).
#[test]
fn a_file_entry_whose_file_is_gone_asks_before_recovering_its_work() {
    for decision in [RecoveryDecision::Discard, RecoveryDecision::Recover] {
        let root = TempDir::new(&format!("file-gone-{decision:?}"));
        let path = root.path("Film.pmv");
        {
            let mut k = kernel(&root.0);
            let mut project = value();
            project.as_object_mut().unwrap().insert("id", Value::from("film"));
            let ShellReply::Opened { session, .. } = k
                .shell(ShellCall::PrepareOpen {
                    id: "film".into(),
                    source: SessionSource::New(project),
                    electron_profile: None,
                })
                .unwrap()
            else {
                panic!("not opened");
            };
            k.shell(ShellCall::SaveAs {
                session: session.clone(),
                path: path.clone(),
                replace: false,
            })
            .unwrap();
            widen(&mut k, &session.project, 640.);
            k.durability_barrier().unwrap();
        }
        std::fs::remove_file(&path).unwrap();
        let ids = || {
            pm_kernel::library::LibraryStore::open(&root.0)
                .projects()
                .unwrap()
                .into_iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        };
        let journals = || journal::sessions(&root.path("journals/film"));
        let before = (ids(), journals());
        assert!(!before.1.is_empty(), "work left");
        let mut k = kernel(&root.0);
        let reply = k
            .shell(ShellCall::PrepareOpen {
                id: "film".into(),
                source: SessionSource::Library {
                    profile: root.0.clone(),
                    project: "film".into(),
                },
                electron_profile: None,
            })
            .unwrap();
        let ShellReply::RecoveryRequired { ticket, .. } = reply else {
            panic!("{decision:?}: not asked: {reply:?}");
        };
        assert_eq!((ids(), journals()), before, "asking changes nothing");
        let decided = k.shell(ShellCall::DecideRecovery { ticket, decision });
        match decision {
            RecoveryDecision::Discard => {
                assert!(decided.is_err(), "nothing opens without its file");
                assert_eq!(ids(), before.0, "Discard makes no entry");
                assert!(journals().is_empty(), "Discard sets the work aside");
            }
            _ => {
                let Ok(ShellReply::Opened { session, .. }) = decided else {
                    panic!("Recover did not open: {decided:?}");
                };
                assert_eq!(width(&k, &session.project), 640.);
                assert_eq!(ids().len(), before.0.len() + 1, "the one recovered copy");
            }
        }
    }
}

/// Cancelling the Recover question (Escape) calls the open off: the open it
/// prepared and its project lock go, nothing is recovered or copied, the
/// journal stays, and the next open asks again and opens the file itself,
/// not a copy (run 22: Escape answered Open as Copy).
#[test]
fn a_cancelled_recover_question_leaves_everything_and_asks_again() {
    let root = TempDir::new("recovery-cancel");
    let path = saved_file(&root, value());
    let mut k = kernel(&root.0);
    let (id, _) = launch(&mut k, &path, RecoveryDecision::Recover);
    let id = id.unwrap();
    widen(&mut k, &id, 333.0);
    k.durability_barrier().unwrap();
    drop(k); // killed
    let mut k = kernel(&root.0);
    let reply = k
        .shell(ShellCall::PrepareOpen {
            id: "file".into(),
            source: SessionSource::File(path.clone()),
            electron_profile: None,
        })
        .unwrap();
    let ShellReply::RecoveryRequired { ticket, .. } = reply else {
        panic!("asked first: {reply:?}");
    };
    k.shell(ShellCall::ForgetRecovery {
        ticket: ticket.clone(),
    })
    .unwrap();
    assert!(
        k.shell(ShellCall::DecideRecovery {
            ticket,
            decision: RecoveryDecision::Recover,
        })
        .is_err(),
        "the cancelled question is gone"
    );
    assert!(copies(&root).is_empty(), "nothing copied");
    // Opened again: asked again, as the file (its lock went), and Recover
    // brings the edit back.
    let (id, offered) = launch(&mut k, &path, RecoveryDecision::Recover);
    assert_eq!(offered, "Recovered { truncated: false }");
    let id = id.unwrap();
    assert_eq!(id, "file");
    assert_eq!(width(&k, &id), 333.0);
    assert!(copies(&root).is_empty(), "no copies: {:?}", copies(&root));
}
