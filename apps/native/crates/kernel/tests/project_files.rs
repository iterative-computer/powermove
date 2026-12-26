//! What the keeper of project history is told, and the project ids it
//! gives: opens and saves are reported with the bytes on disk, a Save As from
//! a file is a new project, a failed one changes nothing, and a copy gets its
//! new id in the file at its next save. Synthetic fixtures only.
mod common;
use common::TempDir;
use pm_kernel::project_files::{Finds, ProjectFileSeen, ProjectFiles, Seen, SharedProjectFiles};
use pm_kernel::{persistence::DiskFormat, session::*, *};
use pm_model::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Gives new ids in order, and calls the files it is told to copies.
#[derive(Default)]
struct Keeper {
    ids: Mutex<usize>,
    copies: Mutex<BTreeMap<PathBuf, String>>,
    seen: Mutex<Vec<ProjectFileSeen>>,
    /// What each project uses.
    extensions: Mutex<BTreeMap<String, Value>>,
    /// Which originals its projects find.
    finds: Finds,
}
impl ProjectFiles for Keeper {
    fn identify(&self, path: &Path, id: &str) -> String {
        let copies = self.copies.lock().unwrap();
        copies.get(path).cloned().unwrap_or_else(|| id.into())
    }
    fn new_id(&self) -> String {
        let mut ids = self.ids.lock().unwrap();
        *ids += 1;
        format!("new-{ids}")
    }
    fn extensions(&self, project: &str, _: u64, document: &pm_model::Document) -> Option<Value> {
        assert!(document.root().is_some());
        self.extensions.lock().unwrap().get(project).cloned()
    }
    fn finds(&self, _: &Path, _: &str) -> Finds {
        self.finds.clone()
    }
    fn seen(&self, file: ProjectFileSeen) {
        self.seen.lock().unwrap().push(file);
    }
}
impl Keeper {
    /// What was reported since the last call: project, copy of, why, and the
    /// id in the bytes reported.
    fn take(&self) -> Vec<(String, Option<String>, Seen, String)> {
        let seen = std::mem::take(&mut *self.seen.lock().unwrap());
        seen.into_iter()
            .map(|f| (f.project, f.copy_of, f.why, id_in(&f.version)))
            .collect()
    }
}
fn id_in(version: &project_io::FileVersion) -> String {
    let file = version.reader().expect("held open").unwrap();
    let file = pm_model::container::read_container(&file, Default::default()).unwrap();
    let project = file.document.get("proj").unwrap_or(&file.document);
    project.get("id").and_then(Value::as_str).unwrap().to_owned()
}

fn value() -> Value {
    pm_model::json::parse(r##"{"id":"p","name":"Base","compId":"c","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##).unwrap()
}
fn kernel(root: &Path, keeper: &Arc<Keeper>) -> Kernel {
    let mut k = Kernel::new(KernelConfig {
        journal_root: Some(root.join("journals")),
        project_files: Some(SharedProjectFiles(keeper.clone())),
        ..Default::default()
    });
    k.shell(ShellCall::AttachLibrary {
        profile: root.into(),
        format: DiskFormat::V1_2,
        electron_profile: None,
    })
    .unwrap();
    k
}
fn open(k: &mut Kernel, id: &str, source: SessionSource) -> SessionHandle {
    match k
        .shell(ShellCall::Open {
            id: id.into(),
            source,
            electron_profile: None,
        })
        .unwrap()
    {
        ShellReply::Opened { session, .. } => session,
        other => panic!("{other:?}"),
    }
}
fn save_as(k: &mut Kernel, s: &SessionHandle, path: PathBuf) -> Result<ShellReply, KernelFailure> {
    k.shell(ShellCall::SaveAs {
        session: s.clone(),
        path,
        replace: false,
    })
}
fn rename(k: &mut Kernel, s: &SessionHandle, name: &str, by: Origin) {
    let caller = match by {
        Origin::Agent => Caller::realm(7, 1, by),
        _ => Caller::native(),
    };
    let call = Call::Transact {
        label: Some("Rename".into()),
        body: vec![
            CompCommand::Set {
                patch: Box::new(commands::comps::CompPatch {
                    name: Some(name.into()),
                    ..Default::default()
                }),
            }
            .into(),
        ]
        .into(),
        expected_revision: None,
    };
    k.handle(&s.project, Request::new(caller, call))
        .unwrap()
        .reply
        .unwrap();
}
fn document_id(k: &Kernel, s: &SessionHandle) -> String {
    let root = k.project(&s.project).unwrap().store().root().unwrap();
    let id = root.get("id").unwrap().to_value();
    id.as_str().unwrap().to_owned()
}

#[test]
fn a_new_project_keeps_its_id_and_a_save_as_from_its_file_is_another_project() {
    let root = TempDir::new("project-files-save-as");
    let keeper = Arc::new(Keeper::default());
    let mut k = kernel(&root.0, &keeper);
    let s = open(&mut k, "p", SessionSource::New(value()));
    assert_eq!(keeper.take(), [], "a project without a file has no history");

    let person = Seen::Saved {
        by: Origin::Interface,
    };
    save_as(&mut k, &s, root.path("one.pmv")).unwrap();
    assert_eq!(keeper.take(), [("p".into(), None, person.clone(), "p".into())]);

    rename(&mut k, &s, "Two", Origin::Agent);
    k.shell(ShellCall::Save(s.clone())).unwrap();
    let agent = Seen::Saved { by: Origin::Agent };
    assert_eq!(keeper.take(), [("p".into(), None, agent, "p".into())]);

    let take = r#"{"id":"t1","label":"Take 1","at":1,"project":"p","json":"{}"}"#;
    k.shell(ShellCall::ReplaceTakes {
        expected: vec![],
        next: vec![pm_model::json::parse(take).unwrap()],
    })
    .unwrap();
    save_as(&mut k, &s, root.path("two.pmv")).unwrap();
    assert_eq!(
        keeper.take(),
        [("new-1".into(), None, person, "new-1".into())]
    );
    assert_eq!(k.file_project(&s.project), Some("new-1"));
    // A take of the project is one of what it was saved as.
    let ShellReply::Recent(takes) = k.shell(ShellCall::Takes).unwrap() else {
        panic!("takes")
    };
    assert!(project_files::take_is_of(&takes[0], "p"));
    assert!(project_files::take_is_of(&takes[0], "new-1"));
    assert!(!project_files::take_is_of(&takes[0], "other"));

    // Undo reaches back past the Save As without bringing the old id back.
    k.handle(&s.project, Request::new(Caller::native(), Call::History(HistoryCall::Undo)))
        .unwrap()
        .reply
        .unwrap();
    assert_eq!(document_id(&k, &s), "new-1");
}

/// Asked of the project that is open, also by the save that makes it another;
/// and by one that finds nothing to write.
#[test]
fn a_save_says_which_extensions_the_project_uses() {
    let root = TempDir::new("project-files-extensions");
    let keeper = Arc::new(Keeper::default());
    let mut k = kernel(&root.0, &keeper);
    let s = open(&mut k, "p", SessionSource::New(value()));
    let uses = |project: &str, what: &str| {
        keeper.extensions.lock().unwrap().insert(project.into(), what.into());
    };
    let said = || {
        let seen = std::mem::take(&mut *keeper.seen.lock().unwrap());
        let seen = seen.into_iter().map(|file| (file.project, file.locks.extensions));
        seen.collect::<Vec<_>>()
    };
    uses("p", "before it had a file");
    save_as(&mut k, &s, root.path("one.pmv")).unwrap();
    assert_eq!(said(), [("p".into(), Some("before it had a file".into()))]);
    uses("p", "glow");
    k.shell(ShellCall::Save(s.clone())).unwrap();
    assert_eq!(said(), [("p".into(), Some("glow".into()))]);
    save_as(&mut k, &s, root.path("two.pmv")).unwrap();
    assert_eq!(said(), [("new-1".into(), Some("glow".into()))]);
    k.shell(ShellCall::Save(s.clone())).unwrap();
    assert_eq!(said(), [("new-1".into(), None)], "nobody can say");
}

#[test]
fn a_save_as_that_fails_leaves_the_project_it_was() {
    let root = TempDir::new("project-files-failed");
    let keeper = Arc::new(Keeper::default());
    let mut k = kernel(&root.0, &keeper);
    let s = open(&mut k, "p", SessionSource::New(value()));
    save_as(&mut k, &s, root.path("one.pmv")).unwrap();
    keeper.take();

    std::fs::write(root.path("taken.pmv"), b"someone's").unwrap();
    save_as(&mut k, &s, root.path("taken.pmv")).unwrap_err();
    assert_eq!(keeper.take(), []);
    assert_eq!(document_id(&k, &s), "p");
    assert_eq!(k.file_project(&s.project), Some("p"));
    let store = k.project(&s.project).unwrap().store();
    assert!(!store.needs_save(), "nothing became unsaved");
}

#[test]
fn a_copy_is_another_project_and_says_so_in_its_file_when_saved() {
    let root = TempDir::new("project-files-copy");
    let keeper = Arc::new(Keeper::default());
    let mut k = kernel(&root.0, &keeper);
    let s = open(&mut k, "p", SessionSource::New(value()));
    save_as(&mut k, &s, root.path("one.pmv")).unwrap();
    k.shell(ShellCall::Close(s)).unwrap();
    std::fs::copy(root.path("one.pmv"), root.path("copy.pmv")).unwrap();
    let before = std::fs::read(root.path("copy.pmv")).unwrap();
    keeper.take();

    // The library knows `one.pmv` as it was saved.
    let one = open(
        &mut k,
        "p",
        SessionSource::File(root.path("one.pmv")),
    );
    let opened = Seen::Opened { ours: true };
    assert_eq!(keeper.take(), [("p".into(), None, opened, "p".into())]);
    k.shell(ShellCall::Close(one)).unwrap();

    let copies = BTreeMap::from([(root.path("copy.pmv"), "copy".to_owned())]);
    *keeper.copies.lock().unwrap() = copies;
    let s = open(
        &mut k,
        "q",
        SessionSource::File(root.path("copy.pmv")),
    );
    let seen = keeper.take();
    assert_eq!(seen.len(), 1);
    assert_eq!((&*seen[0].0, seen[0].1.as_deref()), ("copy", Some("p")));
    // Opening it changes nothing, nor does saving nothing.
    k.shell(ShellCall::Save(s.clone())).unwrap();
    assert_eq!(std::fs::read(root.path("copy.pmv")).unwrap(), before);
    keeper.take();

    rename(&mut k, &s, "Copy", Origin::Interface);
    k.shell(ShellCall::Save(s.clone())).unwrap();
    let person = Seen::Saved {
        by: Origin::Interface,
    };
    assert_eq!(keeper.take(), [("copy".into(), None, person, "copy".into())]);
}

/// Where the app dies during a save that gives the project an id.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Dies {
    /// Before the file is written.
    Prepared,
    /// With the file written and nothing else.
    Written,
    /// With the save done.
    Finished,
    /// With the save done in one call, as agents and tests save.
    Saved,
    /// After a save that failed.
    Failed,
}

/// Opens as the app does after a crash, taking the work back if asked.
fn reopen(k: &mut Kernel, id: &str, path: PathBuf) -> SessionHandle {
    let reply = k.shell(ShellCall::PrepareOpen {
        id: id.into(),
        source: SessionSource::File(path),
        electron_profile: None,
    });
    match reply.unwrap() {
        ShellReply::Opened { session, .. } => session,
        ShellReply::RecoveryRequired { ticket, recovery } => {
            assert!(matches!(recovery, RecoveryResult::Recovered { truncated: false }), "{recovery:?}");
            let decided = k.shell(ShellCall::DecideRecovery {
                ticket,
                decision: RecoveryDecision::Recover,
            });
            match decided.unwrap() {
                ShellReply::Opened { session, .. } => session,
                other => panic!("{other:?}"),
            }
        }
        other => panic!("{other:?}"),
    }
}

/// A Save As, and the first save of a copy made in the Finder, killed at
/// every step, with and without an edit after: the work comes back, in the
/// project its file is.
#[test]
fn a_crash_around_a_save_that_gives_an_id_loses_nothing() {
    for copy in [false, true] {
        for dies in [Dies::Prepared, Dies::Written, Dies::Finished, Dies::Saved, Dies::Failed] {
            for edited in [false, true] {
                let case = format!("copy {copy}, {dies:?}, edited {edited}");
                let root = TempDir::new("project-files-crash");
                let keeper = Arc::new(Keeper::default());
                let mut k = kernel(&root.0, &keeper);
                let s = open(&mut k, "p", SessionSource::New(value()));
                let (one, two) = (root.path("one.pmv"), root.path("two.pmv"));
                save_as(&mut k, &s, one.clone()).unwrap();
                k.shell(ShellCall::Close(s)).unwrap();
                let (session, from, to, new) = if copy {
                    std::fs::copy(&one, &two).unwrap();
                    let copies = BTreeMap::from([(two.clone(), "copy".to_owned())]);
                    *keeper.copies.lock().unwrap() = copies;
                    ("q", two.clone(), two, "copy")
                } else {
                    ("p", one, two, "new-1")
                };
                let s = open(&mut k, session, SessionSource::File(from.clone()));
                rename(&mut k, &s, "Before", Origin::Interface);
                let path = (!copy).then(|| to.clone());
                match dies {
                    Dies::Saved if copy => drop(k.shell(ShellCall::Save(s.clone())).unwrap()),
                    Dies::Saved => drop(save_as(&mut k, &s, to.clone()).unwrap()),
                    _ => {
                        let save = k.prepare_session_save(s.clone(), path, false).unwrap();
                        if dies == Dies::Failed {
                            std::fs::write(&to, b"someone's").unwrap();
                            k.finish_session_save(save.run()).unwrap_err();
                            // Theirs, moved away again.
                            std::fs::remove_file(&to).unwrap();
                            if copy {
                                std::fs::copy(root.path("one.pmv"), &to).unwrap();
                            }
                        } else if dies != Dies::Prepared {
                            let saved = save.run();
                            if dies == Dies::Finished {
                                k.finish_session_save(saved).unwrap();
                            }
                        }
                    }
                }
                let name = if edited { "After" } else { "Before" };
                if edited {
                    rename(&mut k, &s, name, Origin::Interface);
                }
                k.durability_barrier().unwrap();
                drop(k); // killed

                let saved = matches!(dies, Dies::Finished | Dies::Saved);
                let mut k = kernel(&root.0, &keeper);
                let at = if saved { to.clone() } else { from.clone() };
                let s = reopen(&mut k, session, at);
                let root_of = k.project(&s.project).unwrap().store().root().unwrap();
                assert_eq!(root_of.get("name").unwrap().to_value().as_str(), Some(name), "{case}");
                let project = if saved || copy { new } else { "p" };
                assert_eq!(k.file_project(&s.project), Some(project), "{case}");
                // And it goes on: saved, it is that project in its file.
                rename(&mut k, &s, "Later", Origin::Interface);
                k.shell(ShellCall::Save(s.clone())).unwrap();
                assert_eq!(document_id(&k, &s), project, "{case}");
                k.shell(ShellCall::Close(s)).unwrap();
                // What a Save As had written is whole as well.
                if !copy && dies == Dies::Written {
                    let s = reopen(&mut k, "r", to);
                    assert_eq!(document_id(&k, &s), new, "{case}");
                }
            }
        }
    }
}

/// In a shared project an original can be on another Mac, whatever is thought
/// to be here.
#[test]
fn an_original_that_is_not_on_this_mac_holds_up_no_save() {
    use sha2::Digest as _;
    let root = TempDir::new("project-files-original");
    let keeper = Keeper { finds: Finds::OriginalsBut(Default::default()), ..Default::default() };
    let mut k = kernel(&root.0, &Arc::new(keeper));
    let (gone, here) = ("a".repeat(64), format!("{:x}", sha2::Sha256::digest(b"here")));
    std::fs::create_dir_all(root.path("media/retained")).unwrap();
    std::fs::write(root.path("media/retained").join(&here), "here").unwrap();
    let mut project = serde_json::from_str::<serde_json::Value>(&pm_model::json::to_canonical_string(&value())).unwrap();
    for (id, sha256) in [("gone", &gone), ("here", &here)] {
        project["assets"][id] = serde_json::json!({ "id": id, "name": id, "kind": "video", "originalVersion": id });
        project["nativeMediaVersions"]["originals"][id] =
            serde_json::json!({ "sha256": sha256, "length": 4, "mime": "video/mp4" });
    }
    project["nativeMediaVersions"]["version"] = 1.into();
    project["nativeMediaVersions"]["baselines"] = serde_json::json!({});
    project["nativeMediaVersions"]["owners"] = serde_json::json!({});
    std::fs::write(root.path("one.pmv"), project.to_string()).unwrap();
    let s = reopen(&mut k, "p", root.path("one.pmv"));
    rename(&mut k, &s, "Two", Origin::Interface);
    k.shell(ShellCall::Save(s.clone())).unwrap();
    let media = k.project("p").unwrap().store().media();
    assert_eq!(["gone", "here"].map(|id| media.get(id).is_some()), [false, true]);
}
