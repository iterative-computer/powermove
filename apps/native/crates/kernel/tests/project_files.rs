//! What the keeper of project history is told, and the project ids it
//! gives: opens and saves are reported with the bytes on disk, a Save As from
//! a file is a new project, a failed one changes nothing, and a copy gets its
//! new id in the file at its next save. Synthetic fixtures only.
mod common;
use common::TempDir;
use pm_kernel::project_files::{ProjectFileSeen, ProjectFiles, Seen, SharedProjectFiles};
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
    let s = open(&mut k, "session", SessionSource::New(value()));
    let uses = |project: &str, what: &str| {
        keeper.extensions.lock().unwrap().insert(project.into(), what.into());
    };
    let said = || {
        let seen = std::mem::take(&mut *keeper.seen.lock().unwrap());
        let seen = seen.into_iter().map(|file| (file.project, file.extensions));
        seen.collect::<Vec<_>>()
    };
    uses("session", "before it had a file");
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
