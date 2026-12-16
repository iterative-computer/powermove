//! A project made from a Powermove Storyboard keeps its link to the board
//! (`storyboard`: id, path, name) from its first revision: edits and Undo
//! never touch it, and it survives the library save and a .pmv file, as
//! agents' pm.storyboard default to it. Synthetic fixtures only.
mod common;
use common::TempDir;
use pm_kernel::storyboard_link::{self, StoryboardLink};
use pm_kernel::{persistence::DiskFormat, session::*, *};
use pm_model::Value;
use std::path::{Path, PathBuf};

fn link() -> StoryboardLink {
    StoryboardLink {
        id: "Sb4k9QzX".into(),
        path: PathBuf::from("/Movies/Powermove/ENT.pmstoryboard"),
        name: "ENT".into(),
    }
}
fn value() -> Value {
    let mut project = pm_model::json::parse(r##"{"id":"p","name":"ENT","compId":"c","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##).unwrap();
    storyboard_link::write(&mut project, &link());
    project
}
fn kernel(root: &Path) -> Kernel {
    let mut k = Kernel::new(KernelConfig {
        journal_root: Some(root.join("journals")),
        backup_root: None,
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
fn opened(reply: ShellReply) -> SessionHandle {
    match reply {
        ShellReply::Opened { session, .. } => session,
        other => panic!("{other:?}"),
    }
}
fn linked(k: &Kernel) -> Option<StoryboardLink> {
    storyboard_link::read(k.project("p").unwrap().store().root().unwrap())
}
fn call(k: &mut Kernel, c: impl Into<Call>) -> Reply {
    k.handle("p", Request::new(Caller::native(), c))
        .unwrap()
        .reply
        .unwrap()
        .reply
}
fn rename(k: &mut Kernel, name: &str) {
    let reply = call(
        k,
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
    );
    assert!(
        matches!(reply, Reply::Applied { changed: true, .. }),
        "{reply:?}"
    );
}

#[test]
fn a_project_made_from_a_storyboard_keeps_its_link_through_edits_and_undo() {
    let root = TempDir::new("storyboard-link-undo");
    let mut k = kernel(&root.0);
    opened(
        k.shell(ShellCall::Open {
            id: "p".into(),
            source: SessionSource::New(value()),
            electron_profile: None,
        })
        .unwrap(),
    );
    assert_eq!(linked(&k), Some(link()));
    rename(&mut k, "Cut");
    call(&mut k, HistoryCall::Undo);
    call(&mut k, HistoryCall::Undo);
    assert_eq!(linked(&k), Some(link()), "Undo never takes the link away");
}

#[test]
fn the_link_survives_the_library_save_and_a_pmv_file() {
    let root = TempDir::new("storyboard-link-save");
    let mut k = kernel(&root.0);
    let s = opened(
        k.shell(ShellCall::Open {
            id: "p".into(),
            source: SessionSource::New(value()),
            electron_profile: None,
        })
        .unwrap(),
    );
    rename(&mut k, "Cut");
    let saved = k.shell(ShellCall::Save(s.clone())).unwrap();
    assert!(matches!(saved, ShellReply::Saved { .. }), "{saved:?}");
    k.shell(ShellCall::Close(s)).unwrap();
    let s = opened(
        k.shell(ShellCall::Open {
            id: "p".into(),
            source: SessionSource::Library {
                profile: root.0.clone(),
                project: "p".into(),
            },
            electron_profile: None,
        })
        .unwrap(),
    );
    assert_eq!(linked(&k), Some(link()), "reopened from the library");
    let file = root.path("ENT.pmv");
    let saved = k
        .shell(ShellCall::SaveAs {
            session: s.clone(),
            path: file.clone(),
            replace: false,
        })
        .unwrap();
    assert!(matches!(saved, ShellReply::Saved { .. }), "{saved:?}");
    k.shell(ShellCall::Close(s)).unwrap();
    opened(
        k.shell(ShellCall::Open {
            id: "p".into(),
            source: SessionSource::File(file),
            electron_profile: None,
        })
        .unwrap(),
    );
    assert_eq!(linked(&k), Some(link()), "reopened from its .pmv");
}

#[test]
fn a_project_made_any_other_way_has_no_link() {
    let plain = pm_model::json::parse(r##"{"id":"p","name":"Plain","layers":[]}"##).unwrap();
    assert_eq!(
        storyboard_link::read(&pm_model::Node::from_value(plain, 0)),
        None
    );
    let partial = pm_model::json::parse(r##"{"id":"p","storyboard":{"id":"Sb4k9QzX"}}"##).unwrap();
    assert_eq!(
        storyboard_link::read(&pm_model::Node::from_value(partial, 0)),
        None
    );
}
