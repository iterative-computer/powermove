//! An extension that keeps something in step with the project writes in
//! answer to each change it is told of ([`Request::follows`]). As a step of
//! its own that write trapped Undo: taking it back was a change too, the
//! extension answered it, and the person's edit below was never reached.

use crate::common::TempDir;
use pm_kernel::journal::{self, JournalConfig, Recovery};
use pm_kernel::tx::{Call, Caller, EditCall, HistoryCall, Project, Reply, Request};
use pm_kernel::{
    Command, DocumentStore, Kernel, KernelConfig, OpenSource, Origin, Selection, WriteBody,
};
use pm_model::json::{Value, parse};

const PROJECT: &str = r##"{
  "id": "P", "name": "Fixture", "compId": "C1", "compName": "Main",
  "w": 200, "h": 100, "fps": 30, "dur": 2, "bg": "#000000", "assets": {},
  "layers": [
    {"id": "lead", "type": "shape", "name": "a", "from": 0, "dur": 2, "on": true,
     "p": {"opacity": {"v": 100, "kf": [], "expr": null}}},
    {"id": "copy", "type": "shape", "name": "a", "from": 0, "dur": 2, "on": true,
     "p": {"opacity": {"v": 100, "kf": [], "expr": null}}}
  ],
  "comps": {}
}"##;

fn project() -> Project {
    Project::new(DocumentStore::new_untitled(parse(PROJECT).unwrap()))
}
fn person() -> Caller {
    Caller::native()
}
fn extension() -> Caller {
    Caller::realm(42, 1, Origin::Extension)
}
fn body(layer: &str, name: &str) -> WriteBody {
    WriteBody::Commands(vec![Command::SetLayerName {
        layer_id: layer.into(),
        name: name.into(),
    }])
}
fn rename(layer: &str, name: &str) -> Call {
    Call::Transact {
        label: Some(format!("Rename {name}")),
        body: body(layer, name),
        expected_revision: None,
    }
}
fn apply(name: &str) -> EditCall {
    EditCall::Apply {
        body: body("copy", name),
        base_revision: None,
        label: Some("Sync".into()),
    }
}
fn call(p: &mut Project, caller: Caller, call: impl Into<Call>) -> Reply {
    p.handle(Request::new(caller, call)).reply.unwrap().reply
}
fn follow(p: &mut Project, call: impl Into<Call>) -> Reply {
    p.handle(Request::new(extension(), call).following(true))
        .reply
        .unwrap()
        .reply
}
fn names_in(root: &Value) -> (String, String) {
    let layers = root.get("comps").unwrap().get("C1").unwrap();
    let layers = layers.get("layers").unwrap().as_array().unwrap();
    let name = |i: usize| layers[i].get("name").unwrap().as_str().unwrap().to_owned();
    (name(0), name(1))
}
fn names(p: &Project) -> (String, String) {
    names_in(&p.store().snapshot().root().unwrap().to_value())
}
fn is(p: &Project, name: &str) {
    assert_eq!(names(p), (name.to_owned(), name.to_owned()));
}
/// What an extension does on `project:changed`: writes only when it differs.
fn answer(p: &mut Project) -> bool {
    let (lead, copy) = names(p);
    if lead == copy {
        return false;
    }
    assert!(matches!(follow(p, apply(&lead)), Reply::Edit(r) if r.ok));
    true
}
fn labels(p: &Project) -> Vec<&str> {
    p.store().history().labels()
}

#[test]
fn one_undo_takes_back_an_edit_with_its_follow_up_and_redo_returns_both() {
    let mut p = project();
    for name in ["b", "c"] {
        call(&mut p, person(), rename("lead", name));
        assert!(answer(&mut p));
    }
    assert_eq!(labels(&p), ["Rename b", "Rename c"]);
    for name in ["b", "a"] {
        assert!(matches!(
            call(&mut p, person(), HistoryCall::Undo),
            Reply::Bool(true)
        ));
        is(&p, name);
        assert!(!answer(&mut p), "nothing is out of step after the undo");
    }
    for name in ["b", "c"] {
        assert!(matches!(
            call(&mut p, person(), HistoryCall::Redo),
            Reply::Bool(true)
        ));
        is(&p, name);
    }
}

/// A project saved before follow-ups joined has them as steps of their own.
#[test]
fn a_follow_up_that_is_already_a_step_no_longer_traps_undo() {
    let mut p = project();
    for name in ["b", "c"] {
        call(&mut p, person(), rename("lead", name));
        call(&mut p, extension(), apply(name));
    }
    assert_eq!(p.store().history().len(), 4);
    let mut presses = 0;
    while names(&p).0 != "a" {
        call(&mut p, person(), HistoryCall::Undo);
        answer(&mut p);
        presses += 1;
        assert!(presses <= 4, "Undo is trapped at {:?}", labels(&p));
    }
    is(&p, "a");
}

#[test]
fn an_edit_that_answers_nothing_stays_a_step_of_its_own() {
    let mut p = project();
    call(&mut p, person(), rename("lead", "b"));
    call(&mut p, extension(), apply("mine"));
    assert_eq!(labels(&p), ["Rename b", "Sync"]);
    // Only an extension follows: nobody else can hide a step.
    p.handle(Request::new(person(), rename("copy", "c")).following(true));
    assert_eq!(p.store().history().len(), 3);
}

#[test]
fn a_structural_follow_up_joins_as_one_edit() {
    let mut p = project();
    call(&mut p, person(), rename("lead", "b"));
    let Reply::Mutation(lease) = follow(
        &mut p,
        EditCall::MutateBegin {
            label: "Sync".into(),
        },
    ) else {
        panic!("no lease")
    };
    follow(&mut p, rename("copy", "b"));
    follow(
        &mut p,
        EditCall::MutateFinish {
            lease,
            ops: Vec::new(),
            label: None,
        },
    );
    assert_eq!(labels(&p), ["Rename b"]);
    call(&mut p, person(), HistoryCall::Undo);
    is(&p, "a");
}

#[test]
fn a_selection_made_before_the_follow_up_stays_above_the_edit() {
    let mut p = project();
    call(&mut p, person(), rename("lead", "b"));
    call(
        &mut p,
        person(),
        HistoryCall::Selection {
            before: Selection::default(),
            after: Selection::from_parts(vec!["lead".into()], vec![], None),
        },
    );
    assert!(answer(&mut p));
    assert_eq!(labels(&p), ["Rename b", "Selection"]);
    call(&mut p, person(), HistoryCall::Undo);
    is(&p, "b");
    call(&mut p, person(), HistoryCall::Undo);
    is(&p, "a");
}

/// With no step to join there is nothing of the person's to take back.
#[test]
fn a_follow_up_with_no_step_below_adds_none() {
    let mut p = project();
    assert!(matches!(follow(&mut p, apply("b")), Reply::Edit(r) if r.ok));
    assert_eq!(names(&p).1, "b");
    assert!(!p.store().history().can_undo());
    assert!(p.store().is_dirty());
}

/// A mark (an agent's turn) and an Undo button made before the follow-up
/// came still name the step it joined.
#[test]
fn marks_and_undo_buttons_outlive_the_join() {
    let mut p = project();
    call(&mut p, person(), rename("lead", "b"));
    let agent = Caller::realm(41, 1, Origin::Mcp);
    let Reply::Mark(mark) = call(&mut p, agent, HistoryCall::Mark) else {
        panic!("no mark")
    };
    assert!(answer(&mut p));
    call(&mut p, agent, rename("lead", "agent"));
    call(
        &mut p,
        agent,
        HistoryCall::UndoSince {
            mark,
            label: "Roll back".into(),
        },
    );
    is(&p, "b");
    let mut p = project();
    call(&mut p, person(), rename("lead", "b"));
    let second = p.store().history().peek_undo().unwrap().id;
    assert!(answer(&mut p));
    assert!(matches!(
        call(&mut p, person(), HistoryCall::UndoIfTop { entry: second }),
        Reply::Bool(true)
    ));
    is(&p, "a");
}

/// Recovery after a crash has the joined step, also when it replaced undone ones.
#[test]
fn the_journal_replays_a_join() {
    let dir = TempDir::new("follow-up");
    let mut k = Kernel::new(KernelConfig {
        journal_root: Some(dir.0.clone()),
        journal: JournalConfig::default(),
        ..Default::default()
    });
    k.open("P", OpenSource::Untitled(parse(PROJECT).unwrap()))
        .unwrap();
    let mut run = |caller, call: Call, follows| {
        k.handle("P", Request::new(caller, call).following(follows))
            .unwrap();
    };
    run(person(), rename("lead", "b"), false);
    run(extension(), apply("b").into(), true);
    run(person(), rename("lead", "c"), false);
    run(person(), HistoryCall::Undo.into(), false);
    run(extension(), apply("late").into(), true);
    let live = k.project("P").unwrap().store();
    let live = (
        names_in(&live.snapshot().root().unwrap().to_value()),
        live.history().labels().join(","),
        live.history().applied(),
    );
    k.sync_all();
    let Recovery::Recovered(r) = journal::recover(&dir.0.join("P"), None, None) else {
        panic!("not recovered")
    };
    let history = &r.history;
    assert_eq!(live.1, "Rename b");
    assert_eq!(
        (
            names_in(&r.document.to_value().unwrap()),
            history.labels().join(","),
            history.applied()
        ),
        live
    );
}
