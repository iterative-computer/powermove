//! Undoing a pull means it isn't pulled, and a push never takes out what
//! others made unless the person took it out themselves.
use super::*;
use pm_ext_history::ObjectId;

/// What happens between the undo and what comes after it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Then {
    Nothing,
    Save,
    Quit,
    Crash,
}
/// Ada's project after `then`.
pub(super) fn after(then: Then, ada: &MacAt, desk: Desk) -> Desk {
    let file = desk.file();
    match then {
        Then::Nothing => return desk,
        Then::Crash => {}
        Then::Save | Then::Quit => {
            pm_cloud_client::shared::Mac::save(&desk.here.mac).unwrap();
        }
    }
    if then == Then::Save {
        return desk;
    }
    drop(desk);
    ada.open(&file)
}
fn has(desk: &Desk, layer: &str) -> bool {
    names(&desk.project()).contains_key(layer)
}
fn add(desk: &Desk, id: &str) {
    desk.edit(|project| layers(project).as_array_mut().unwrap().push(layer(id, None)));
}

#[test]
fn an_undone_pull_is_pulled_again() {
    for then in [Then::Nothing, Then::Save, Then::Quit, Then::Crash] {
        // With work of Ada's own the pull is a merge.
        for own in [false, true] {
            let case = format!("{then:?}, own {own}");
            let mut p = pair("film", &[layer("a", None)], |_| {});
            if own {
                p.two.edit(|project| layers(project)[0]["name"] = json!("Ada's"));
            }
            add(&p.one, "sam");
            p.one.push();
            p.two.pull();
            assert!(has(&p.two, "sam"), "{case}");
            p.two.does(HistoryCall::Undo);
            assert!(!has(&p.two, "sam"), "{case}");
            p.two = after(then, &p.ada, p.two);
            assert!(!has(&p.two, "sam"), "{case}");

            let state = p.two.state();
            assert_eq!((state.behind.count(), state.behind.by.iter().map(|who| who.name.as_str()).collect::<Vec<_>>()), (1, vec!["Sam"]), "{case}");
            assert!(matches!(p.two.try_push(&Answers::default(), None), Pushed::PullFirst), "{case}");
            assert_eq!(p.two.pull().label, "Pulled 1 change from Sam", "{case}");
            assert!(has(&p.two, "sam"), "{case}");
            assert_eq!(p.two.state().behind.count(), 0, "{case}");
            if own {
                p.two.push();
                p.one.pull();
                assert_eq!(names(&p.one.project())["a"], "Ada's", "{case}");
            } else {
                assert_eq!(p.two.state().ahead, 0, "{case}");
            }
            assert!(matches!(p.two.try_pull(&Answers::default()), Pulled::Nothing), "{case}");
            same(&p.one, &p.two);
        }
    }
}

#[test]
fn a_redone_pull_is_pulled() {
    let p = pair("film", &[layer("a", None)], |_| {});
    add(&p.one, "sam");
    p.one.push();
    p.two.pull();
    p.two.does(HistoryCall::Undo);
    pm_cloud_client::shared::Mac::save(&p.two.here.mac).unwrap();
    p.two.does(HistoryCall::Redo);
    let state = p.two.state();
    assert_eq!((state.behind.count(), has(&p.two, "sam")), (0, true));
    assert!(matches!(p.two.try_pull(&Answers::default()), Pulled::Nothing));
    add(&p.two, "ada");
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
    assert!(has(&p.one, "sam") && has(&p.one, "ada"));
}

/// Two pulls undone, with edits after, and more from Sam meanwhile.
#[test]
fn edits_after_the_undo_merge_as_usual() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    add(&p.one, "one");
    p.one.push();
    p.two.pull();
    add(&p.one, "two");
    p.one.edit(|project| layers(project)[0]["name"] = json!("Sam's"));
    p.one.push();
    p.two.pull();
    p.two.does(HistoryCall::Undo);
    assert_eq!(p.two.state().behind.changes, 1);
    p.two.does(HistoryCall::Undo);
    assert_eq!(p.two.state().behind.changes, 2);
    p.two.edit(|project| layers(project)[1]["name"] = json!("Ada's"));
    add(&p.two, "ada");
    add(&p.one, "three");
    p.one.push();
    assert_eq!(p.two.state().behind.changes, 3);
    assert_eq!(p.two.pull().label, "Pulled 3 changes from Sam");
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
    let all = names(&p.one.project());
    assert_eq!(all.len(), 6, "{all:?}");
    assert_eq!((&*all["a"], &*all["b"]), ("Sam's", "Ada's"));
    // Taking the second pull back takes back all of it, once more.
    p.two.does(HistoryCall::Undo);
    assert_eq!((p.two.state().behind.changes, names(&p.two.project()).len()), (3, 3));
    // What Ada had changed too is asked about as ever.
    p.two.edit(|project| layers(project)[0]["name"] = json!("Mine"));
    let Pulled::Ask(asked) = p.two.try_pull(&Answers::default()) else { panic!("it wasn't asked") };
    let Question::Conflicts(conflicts) = &asked.question else { panic!("{asked:?}") };
    let [conflict] = &conflicts.project[..] else { panic!("{conflicts:?}") };
    let mut answers = Answers::default();
    answers.project.insert(conflict.id.clone(), pm_kernel::project_merge::Choice::Theirs);
    assert!(matches!(p.two.try_pull(&answers), Pulled::Done(_)));
    same(&p.one, &p.two);
}

/// Brings the version `to` back, as its command does.
pub(super) fn restore(desk: &Desk, to: ObjectId) {
    let mac = &desk.here.mac;
    let published = mac.kernel.published(&mac.session.project).unwrap();
    let now = published.snapshot.root().unwrap().to_value();
    let restore = desk.history().restore(to, &now, &desk.file(), &published.media).unwrap();
    let call = restore.call(published.revision(), published.snapshot.doc_id);
    let request = Request::new(Caller::native(), call);
    mac.kernel.call_blocking(&mac.session.project, request).unwrap();
}
/// What was deleted by hand goes, what an old version lacks is asked about.
#[test]
fn a_restored_version_asks_once_before_it_takes_out_others_work() {
    let p = pair("film", &[layer("a", None)], |_| {});
    add(&p.one, "sam");
    p.one.push();
    let before = p.two.history().head().unwrap().unwrap();
    p.two.pull();
    let restore = |desk: &Desk| {
        restore(desk, before);
        assert!(!has(desk, "sam"));
    };
    restore(&p.two);
    // They asked for it: there is nothing to pull.
    assert_eq!(p.two.state().behind.count(), 0);
    let mut asked = 0;
    p.two.push_as(None, |question| {
        let Question::TakesOut(out) = question else { return None };
        assert_eq!((&out.names[..], &out.by[..]), (&["sam".to_owned()][..], &["Sam".to_owned()][..]));
        asked += 1;
        Some(Reply::Yes)
    });
    assert_eq!(asked, 1);
    p.one.pull();
    assert!(!has(&p.one, "sam"));
    p.two.edit(|project| layers(project)[0]["name"] = json!("Ada's"));
    p.two.push();
    // Undone, there is nothing to take out.
    p.one.pull();
    add(&p.one, "more");
    p.one.push();
    p.two.pull();
    restore(&p.two);
    p.two.does(HistoryCall::Undo);
    p.two.edit(|project| layers(project)[0]["name"] = json!("Again"));
    p.two.push();
    // A layer Ada deletes is hers to delete.
    p.two.edit(|project| {
        layers(project).as_array_mut().unwrap().retain(|layer| layer["id"] != "more");
    });
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
}
