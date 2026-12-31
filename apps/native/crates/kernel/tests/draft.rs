//! A draft: an open project worked on beside itself.
use crate::common::TempDir;
use pm_kernel::{*, state::*};
use std::path::Path;

fn kernel(root: &Path) -> Kernel {
    let mut k = Kernel::new(KernelConfig { journal_root: Some(root.join("journals")), ..Default::default() });
    let project = r##"{"id":"p","name":"Base","compId":"c","w":320,"h":180,"fps":30,"dur":1,"bg":"#000000","layers":[],"assets":{},"comps":{}}"##;
    k.open("p", OpenSource::Untitled(pm_model::json::parse(project).unwrap())).unwrap();
    k
}
fn call(k: &mut Kernel, id: &str, call: Call) -> Reply {
    k.handle(id, Request::new(Caller::native(), call)).unwrap().reply.unwrap().reply
}
fn widen(width: f64) -> WriteBody {
    let patch = commands::comps::CompPatch { width: Some(width), ..Default::default() };
    WriteBody::Commands(vec![commands::comps::CompCommand::Set { patch: Box::new(patch) }.into()])
}
fn edit(k: &mut Kernel, id: &str, width: f64) {
    let reply = call(k, id, Call::Transact { label: None, body: widen(width), expected_revision: None });
    assert!(matches!(reply, Reply::Applied { changed: true, .. }), "{reply:?}");
}
fn width(k: &Kernel, id: &str) -> f64 {
    let project = pm_model::canonical::realize_project(k.project(id).unwrap().store().root().unwrap().to_value());
    project.get("w").unwrap().as_f64().unwrap()
}
fn draft(k: &mut Kernel) -> OpenInfo {
    k.open("draft", OpenSource::Draft { of: "p".into() }).unwrap()
}

#[test]
fn what_is_done_in_a_draft_is_done_there_only() {
    let root = TempDir::new("draft");
    let mut k = kernel(&root.0);
    edit(&mut k, "p", 640.);
    let info = draft(&mut k);
    assert_eq!((info.journal, info.history_entries), (None, 0));
    assert_eq!(width(&k, "draft"), 640.);
    edit(&mut k, "draft", 800.);
    edit(&mut k, "p", 1000.);
    assert_eq!((width(&k, "p"), width(&k, "draft")), (1000., 800.));
    assert_ne!(k.project("p").unwrap().store().doc_id(), k.project("draft").unwrap().store().doc_id());
    k.durability_barrier().unwrap();
    let journals: Vec<_> = std::fs::read_dir(root.path("journals")).unwrap().map(|one| one.unwrap().file_name()).collect();
    assert_eq!(journals, ["p"]);
    assert!(k.close("draft"));
    assert_eq!(width(&k, "p"), 1000.);
    call(&mut k, "p", Call::History(HistoryCall::Undo));
    assert_eq!(width(&k, "p"), 640.);
    let gone = k.open("draft", OpenSource::Draft { of: "draft".into() });
    assert!(matches!(gone, Err(KernelFailure::NoProject(_))));
}

#[test]
fn a_draft_is_of_the_project_and_not_of_a_preview() {
    let root = TempDir::new("draft-preview");
    let mut k = kernel(&root.0);
    edit(&mut k, "p", 640.);
    let Reply::Gesture(gesture) = call(&mut k, "p", Call::Gesture(GestureCall::Preview { label: "Before".into() })) else {
        panic!("no gesture")
    };
    call(&mut k, "p", Call::Gesture(GestureCall::Step { gesture, body: widen(320.), replace: true }));
    draft(&mut k);
    assert_eq!((width(&k, "p"), width(&k, "draft")), (320., 640.));
}

#[test]
fn a_drafts_steps_cost_the_person_none_of_theirs() {
    let root = TempDir::new("draft-history");
    let mut k = kernel(&root.0);
    k.set_history_budget(3, usize::MAX);
    for width in [400., 500., 600.] {
        edit(&mut k, "p", width);
    }
    draft(&mut k);
    for width in [700., 800., 900.] {
        edit(&mut k, "draft", width);
    }
    edit(&mut k, "p", 650.);
    assert_eq!(k.project("p").unwrap().store().history().len(), 3);
}

#[test]
fn a_draft_has_its_projects_extensions() {
    let root = TempDir::new("draft-extensions");
    let mut k = kernel(&root.0);
    draft(&mut k);
    let register = |project: &str| StateOp::Register {
        registry: "effects".into(),
        entry: Registration {
            project: Some(project.into()),
            token: project.into(),
            owner: Writer { realm: 1, generation: 1 },
            id: format!("glow-of-{project}"),
            definition: pm_model::json::parse(r#"{"label":"Glow"}"#).unwrap(),
        },
    };
    let tx = StateTransaction { expected_revision: None, ops: vec![register("p"), register("other")] };
    k.state_transaction(tx).unwrap();
    let has = |k: &Kernel, id: &str| k.state().for_project("draft").provider("effects", id).is_some();
    assert!(has(&k, "glow-of-p") && !has(&k, "glow-of-other"));
    k.close("draft");
    assert!(!has(&k, "glow-of-p"));
}
