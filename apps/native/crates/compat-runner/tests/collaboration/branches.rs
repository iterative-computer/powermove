//! Branches of a project: on one Mac, at every step of a switch and a merge,
//! and between two people.
use super::{
    from_here::{linked, stored},
    interrupted::{STEPS, What, copy_is_its_own, disk_for, layers_of, run},
    *,
};
use pm_cloud_client::shared::{Mac as _, Presence};
use pm_kernel::project_changes;
use pm_project_history::{BranchId, Kind};

impl Desk {
    pub(super) fn branch(&self) -> String {
        self.history().branches().unwrap().into_iter().find(|b| b.current).unwrap().name
    }
    pub(super) fn branches(&self) -> Vec<String> {
        self.history().branches().unwrap().into_iter().map(|b| b.name).collect()
    }
    pub(super) fn called(&self, name: &str) -> BranchId {
        let all = self.history().branches().unwrap();
        all.into_iter().find(|b| b.name == name).unwrap_or_else(|| panic!("no {name}")).id
    }
    pub(super) fn branch_off(&self, name: &str) -> BranchId {
        let id = self.shared(|shared| shared.make_branch(name, None)).unwrap();
        self.switch(name);
        id
    }
    pub(super) fn switch(&self, name: &str) -> Arrived {
        let to = self.called(name);
        match self.shared(|shared| shared.switch(&to)).unwrap() {
            Pulled::Done(arrived) => arrived,
            other => panic!("{other:?}"),
        }
    }
    pub(super) fn merge(&self, from: &str, into: &str, answers: &Answers) -> Pulled {
        let (from, into) = (self.called(from), self.called(into));
        self.shared(|shared| shared.merge(&from, &into, answers)).unwrap()
    }
    pub(super) fn sets(&self, layer: &str, to: &str) {
        self.edit(|project| layers_of(project, layer, to));
    }
    /// What layer `id` is called in the newest version of branch `name`.
    pub(super) fn says(&self, name: &str, id: &str) -> String {
        let history = self.history();
        let newest = history.newest_on(&self.called(name)).unwrap().unwrap();
        let layer = history.files(newest).unwrap().remove(&format!("comps/main/layers/{id}.json")).unwrap();
        let layer: Value = serde_json::from_slice(&layer).unwrap();
        layer["value"]["name"].as_str().unwrap().to_owned()
    }
}

/// Ada goes from Main, with work not saved yet, to Short and back.
fn switches(what: What) {
    let (disk, folder) = disk_for(what);
    let layers = [layer("a", None), layer("b", None), layer("c", None)];
    let mut p = pair_on(folder, "film", &layers, |_| {});
    p.two.branch_off("Short");
    p.two.sets("a", "Short");
    p.two.switch("Main");
    let mut kept = BTreeMap::from([("Main", "c".to_owned()), ("Short", "c".to_owned())]);
    for at in 1..STEPS {
        let mine = format!("Main {at}");
        p.two.sets("a", &mine);
        if matches!(what, What::Quit | What::SaveAs) {
            p.two.here.mac.write().unwrap();
        }
        let (file, short, name) = (p.two.file(), p.two.called("Short"), format!("Late {at}"));
        let (set, seen) = (name.clone(), Arc::<Mutex<String>>::default());
        let saw = seen.clone();
        let ran = run(
            &mut p.two,
            what,
            at,
            disk.as_ref(),
            move |hand| {
                // It belongs to the branch that was on screen.
                *saw.lock().unwrap() = names(&hand.project())["a"].clone();
                hand.renames("c", &set)
            },
            |shared| shared.switch(&short),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        match &ran.done {
            Some(Ok(Pulled::Done(_))) | None => {}
            Some(Err(_)) if matches!(what, What::SaveAs | What::Full) => {}
            other => panic!("{step}: {other:?}"),
        }
        if ran.edited {
            let on = if *seen.lock().unwrap() == "Short" { "Short" } else { "Main" };
            kept.insert(on, name);
        }
        if let Some(copy) = &ran.copy {
            copy_is_its_own(&p.two, copy, &step);
        }
        if matches!(what, What::SaveAs | What::Quit) {
            drop(p.two);
            p.two = p.ada.open(&file);
        }
        // One cut short is finished once it can be.
        p.two.shared(|shared| shared.finish_pull()).unwrap();
        // Whichever it is on now, the document is that branch's.
        let on = p.two.branch();
        let now = names(&p.two.project());
        let a = if on == "Main" { &mine } else { "Short" };
        assert_eq!((&*now["a"], &now["c"]), (a, &kept[&*on]), "{step}, on {on}");
        if on == "Main" {
            p.two.switch("Short");
        }
        p.two.switch("Main");
        for (branch, a) in [("Main", &*mine), ("Short", "Short")] {
            assert_eq!((p.two.says(branch, "a"), p.two.says(branch, "c")), (a.to_owned(), kept[branch].clone()), "{step}: {branch}");
        }
        assert_eq!(names(&p.two.project())["a"], mine, "{step}");
        if !ran.happened {
            assert!(at > 4, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
#[test]
fn an_edit_at_any_step_of_a_switch_stays_on_its_branch() {
    switches(What::Edit);
}
#[test]
fn a_save_as_at_any_step_of_a_switch_is_another_project() {
    switches(What::SaveAs);
}
#[test]
fn a_quit_at_any_step_of_a_switch_loses_nothing() {
    switches(What::Quit);
}
#[test]
fn a_network_lost_at_any_step_of_a_switch_changes_nothing_of_it() {
    switches(What::Offline);
}
#[test]
fn a_disk_full_at_any_step_of_a_switch_loses_nothing() {
    switches(What::Full);
}

/// At any step of a switch, an edit makes the branch that is open look more
/// like the other one than like itself.
fn looks_like_the_other(what: What) {
    let layers = [layer("a", None), layer("b", None), layer("c", None)];
    let mut p = pair("film", &layers, |_| {});
    let short = p.two.branch_off("Short");
    let mut kept = BTreeMap::from([("Main", "c".to_owned()), ("Short", "c".to_owned())]);
    for at in 1..STEPS {
        let mut own = BTreeMap::from([("Main", format!("Main {at}")), ("Short", format!("Short {at}"))]);
        p.two.sets("a", &own["Short"]);
        p.two.switch("Main");
        p.two.sets("a", &own["Main"]);
        p.two.here.mac.write().unwrap();
        let (file, late) = (p.two.file(), format!("Late {at}"));
        let (of, set, seen) = (own.clone(), late.clone(), Arc::<Mutex<String>>::default());
        let saw = seen.clone();
        let ran = run(
            &mut p.two,
            what,
            at,
            None,
            move |hand| {
                let a = names(&hand.project())["a"].clone();
                let other = if a == of["Main"] { &of["Short"] } else { &of["Main"] };
                *saw.lock().unwrap() = a;
                hand.renames_all(&[("a", other), ("c", &set)])
            },
            |shared| shared.switch(&short),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        assert!(matches!(ran.done, Some(Ok(Pulled::Done(_))) | None), "{step}: {:?}", ran.done);
        if ran.edited {
            let (on, other) = if *seen.lock().unwrap() == own["Main"] { ("Main", "Short") } else { ("Short", "Main") };
            let name = own[other].clone();
            own.insert(on, name);
            kept.insert(on, late);
        }
        if what == What::EditQuit {
            drop(p.two);
            p.two = p.ada.open(&file);
        }
        p.two.shared(|shared| shared.finish_pull()).unwrap();
        p.two.here.mac.save().unwrap();
        for name in ["Main", "Short"] {
            let says = (p.two.says(name, "a"), p.two.says(name, "c"));
            assert_eq!(says, (own[name].clone(), kept[name].clone()), "{step}: {name}, on {}", p.two.branch());
        }
        let on = p.two.branch();
        assert_eq!(names(&p.two.project())["c"], kept[&*on], "{step}");
        // What is undone is that branch's.
        if p.two.branch() != "Short" {
            p.two.switch("Short");
        }
        if !ran.happened {
            assert!(at > 4, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
#[test]
fn an_edit_that_looks_like_the_other_branch_stays_on_its_own() {
    looks_like_the_other(What::Edit);
}
#[test]
fn such_an_edit_saved_before_a_quit_stays_on_its_branch_too() {
    looks_like_the_other(What::EditQuit);
}

/// The project's history can't be written from some step of a switch on, and
/// the person leaves the switch out, then and once it can be written again.
#[test]
fn a_switch_left_out_leaves_each_branch_its_cut() {
    use std::os::unix::fs::PermissionsExt as _;
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let two = &p.two;
    let short = two.branch_off("Short");
    let dir = two.history().dir().to_owned();
    let writable = |dir: &Path, yes: bool| {
        fs::set_permissions(dir, fs::Permissions::from_mode(if yes { 0o755 } else { 0o555 })).unwrap();
    };
    let mut finished = 0;
    for at in 1..STEPS {
        two.sets("a", &format!("Short {at}"));
        two.switch("Main");
        two.sets("a", &format!("Main {at}"));
        let shut = dir.clone();
        two.steps.at(at, move || writable(&shut, false));
        let done = two.shared(|shared| shared.switch(&short));
        let (steps, happened) = two.steps.end();
        let step = format!("at {at}, {steps:?}");
        if done.is_err() {
            assert!(two.shared(|shared| shared.finish_pull()).is_err() || !two.history().pull_waiting(), "{step}");
        }
        let _ = two.shared(|shared| shared.set_aside());
        writable(&dir, true);
        let waited = two.history().pull_waiting();
        two.shared(|shared| shared.set_aside()).unwrap();
        assert!(!two.history().pull_waiting(), "{step}");
        // The keeper has it as the branch's newest version.
        two.sets("b", &format!("b {at}"));
        two.here.mac.save().unwrap();
        let on = two.branch();
        assert_eq!(names(&two.project())["a"], format!("{on} {at}"), "{step}");
        for name in ["Main", "Short"] {
            assert_eq!(two.says(name, "a"), format!("{name} {at}"), "{step}: {name}, on {on}");
        }
        finished += usize::from(waited && on == "Short");
        if on == "Main" {
            two.switch("Short");
        }
        if !happened {
            assert!(finished > 0);
            return;
        }
    }
    panic!("more steps than that");
}

/// Two branches at one version: a second trip between them is a trip of its
/// own, and what is edited on the way stays where it was made.
#[test]
fn an_edit_on_the_way_back_between_two_equal_branches_stays_on_its_branch() {
    for quits in [false, true] {
        let mut p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
        for at in 1..STEPS {
            let name = format!("Short {at}");
            p.two.branch_off(&name);
            let (file, late, went) = (p.two.file(), format!("Late {at}"), p.two.history().head().unwrap());
            assert_eq!(went, p.two.history().newest_on(&BranchId::default()).unwrap());
            let before = p.two.says("Main", "a");
            let set = late.clone();
            let what = if quits { What::EditQuit } else { What::Edit };
            let ran = run(
                &mut p.two,
                what,
                at,
                None,
                move |hand| hand.renames("a", &set),
                |shared| shared.switch(&BranchId::default()),
            );
            let step = format!("{what:?} at {at}, {:?}", ran.steps);
            assert!(matches!(ran.done, Some(Ok(Pulled::Done(_))) | None), "{step}: {:?}", ran.done);
            // The last call before the edit says which of the two was open.
            let on = if ran.steps.iter().take(at - 1).any(|step| step == "cross") { "Main" } else { &*name };
            if quits {
                drop(p.two);
                p.two = p.ada.open(&file);
            }
            p.two.shared(|shared| shared.finish_pull()).unwrap();
            p.two.here.mac.save().unwrap();
            if ran.happened {
                assert!(ran.edited, "{step}");
                for branch in ["Main", &*name] {
                    let wanted = if branch == on { &late } else { &before };
                    assert_eq!(p.two.says(branch, "a"), *wanted, "{step}: {branch}");
                }
            }
            if p.two.branch() != "Main" {
                p.two.switch("Main");
            }
            if !ran.happened {
                assert!(at > 4, "{step}");
                break;
            }
        }
    }
}

/// What was undone can be redone on the branch it was undone on, also when
/// another was made there and nothing was changed on either.
#[test]
fn a_look_at_an_equal_branch_keeps_what_can_be_redone() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let two = &p.two;
    two.sets("a", "One");
    two.sets("a", "Two");
    two.does(HistoryCall::Undo);
    let redo = |two: &Desk| two.here.mac.kernel.published(&two.here.mac.session.project).unwrap().history.redo_label.clone();
    two.branch_off("Short");
    for _ in 0..2 {
        assert_eq!((two.undo_label().as_deref(), redo(two)), (Some("Edit"), None));
        two.switch("Main");
        assert_eq!((two.undo_label().as_deref(), redo(two).as_deref()), (Some("Edit"), Some("Edit")));
        two.switch("Short");
    }
    two.does(HistoryCall::Clear);
    two.switch("Main");
    two.does(HistoryCall::Redo);
    assert_eq!(names(&two.project())["a"], "Two");
    two.switch("Short");
    assert_eq!((names(&two.project())["a"].as_str(), two.undo_label(), redo(two)), ("One", None, None));
}

/// What a switch left behind can't be read for a while.
#[test]
fn a_switch_that_cannot_be_read_waits_until_it_can() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut p = pair("film", &[layer("a", None)], |_| {});
    let short = p.two.branch_off("Short");
    p.two.sets("a", "Short's");
    p.two.switch("Main");
    p.two.sets("a", "Main's");
    let journal = p.two.history().dir().join("pull.json");
    let mut waited = 0;
    for at in 1..STEPS {
        let file = p.two.file();
        let ran = run(&mut p.two, What::Quit, at, None, |_| false, |shared| shared.switch(&short));
        drop(p.two);
        p.two = p.ada.open(&file);
        if journal.exists() {
            waited += 1;
            let readable = |yes: bool| fs::set_permissions(&journal, fs::Permissions::from_mode(if yes { 0o644 } else { 0 })).unwrap();
            readable(false);
            let refused = p.two.shared(|shared| shared.set_aside()).unwrap_err();
            assert!(refused.to_string().contains("can’t be read"), "{refused}");
            assert!(journal.exists() && p.two.history().set_aside().is_err() && journal.exists());
            assert!(p.two.shared(|shared| shared.finish_pull()).is_err());
            readable(true);
            p.two.shared(|shared| shared.set_aside()).unwrap();
        }
        p.two.here.mac.save().unwrap();
        for name in ["Main", "Short"] {
            assert_eq!(p.two.says(name, "a"), format!("{name}'s"), "at {at}, {:?}", ran.steps);
        }
        if p.two.branch() != "Main" {
            p.two.switch("Main");
        }
        if !ran.happened {
            assert!(waited > 2);
            return;
        }
    }
    panic!("more steps than that");
}

/// Ada, on Short, merges it into Main.
fn merges(what: What) {
    let (disk, folder) = disk_for(what);
    let layers = [layer("a", None), layer("b", None), layer("c", None)];
    let mut p = pair_on(folder, "film", &layers, |_| {});
    p.two.branch_off("Short");
    let mut late = "c".to_owned();
    for at in 1..STEPS {
        let (main, mine) = (format!("Main {at}"), format!("Short {at}"));
        if p.two.branch() != "Main" {
            p.two.switch("Main");
        }
        p.two.sets("a", &main);
        p.two.switch("Short");
        p.two.sets("b", &mine);
        if matches!(what, What::Quit | What::SaveAs) {
            p.two.here.mac.write().unwrap();
        }
        let file = p.two.file();
        let (short, into) = (p.two.called("Short"), BranchId::default());
        let (name, answers) = (format!("Late {at}"), Answers::default());
        let set = name.clone();
        let ran = run(
            &mut p.two,
            what,
            at,
            disk.as_ref(),
            move |hand| hand.renames("c", &set),
            |shared| shared.merge(&short, &into, &answers),
        );
        let step = format!("{what:?} at {at}, {}", ran.at());
        match &ran.done {
            Some(Ok(Pulled::Done(_))) | None => {}
            Some(Err(_)) if matches!(what, What::SaveAs | What::Full) => {}
            other => panic!("{step}: {other:?}"),
        }
        if ran.edited {
            late = name;
        }
        if let Some(copy) = &ran.copy {
            copy_is_its_own(&p.two, copy, &step);
        }
        if matches!(what, What::SaveAs | What::Quit) {
            drop(p.two);
            p.two = p.ada.open(&file);
            p.two.shared(|shared| shared.finish_pull()).unwrap();
        }
        // Asked for again, it is done, once.
        p.two.merge("Short", "Main", &Answers::default());
        if p.two.branch() != "Main" {
            p.two.switch("Main");
        }
        let now = names(&p.two.project());
        assert_eq!((&now["a"], &now["b"], &now["c"]), (&main, &mine, &late), "{step}");
        let entries = p.two.history().entries(400).unwrap();
        let merged = entries.iter().filter(|entry| entry.kind == Kind::Merged).count();
        assert!(merged >= at, "{step}: {merged}");
        assert_eq!(p.two.says("Short", "b"), mine, "{step}");
        if !ran.happened {
            assert!(at > 4, "{:?}", ran.steps);
            return;
        }
    }
    panic!("more steps than that");
}
#[test]
fn an_edit_at_any_step_of_a_merge_is_kept() {
    merges(What::Edit);
}
#[test]
fn a_quit_at_any_step_of_a_merge_loses_nothing() {
    merges(What::Quit);
}
#[test]
fn a_disk_full_at_any_step_of_a_merge_loses_nothing() {
    merges(What::Full);
}

#[test]
fn each_branch_keeps_its_undo_and_its_footage() {
    let world = World::start();
    let ada = MacAt::new(&world, &world.person("Ada", None));
    // Nobody shares it, and it has no branch but Main.
    let desk = ada.open(&ada.file("film.pmv", &project("film", &[layer("a", None), layer("b", None)])));
    let clip = ada.0.path().join("clip.bin");
    fs::write(&clip, "a clip").unwrap();
    desk.sets("a", "One");
    desk.branch_off("Short");
    assert_eq!((desk.branch().as_str(), desk.undo_label().as_deref()), ("Short", Some("Edit")));
    desk.brings(&[&clip], &[]);
    desk.edit(|project| {
        project["assets"] = json!({ "clip": {
            "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 6, "videoColor": "electron",
        } });
        layers_of(project, "b", "Short");
    });
    desk.switch("Main");
    let now = desk.project();
    assert_eq!((names(&now)["b"].as_str(), now["assets"].as_object().map_or(0, |all| all.len())), ("b", 0));
    // Main's own steps, not Short's.
    desk.does(HistoryCall::Undo);
    assert_eq!(names(&desk.project())["a"], "a");
    assert_eq!(desk.undo_label(), None);
    desk.sets("a", "Main");
    desk.switch("Short");
    let now = desk.project();
    assert_eq!((names(&now)["a"].as_str(), names(&now)["b"].as_str()), ("One", "Short"));
    let there = now["assets"]["clip"]["path"].as_str().map(fs::read_to_string);
    assert_eq!(there.and_then(Result::ok).as_deref(), Some("a clip"));
    desk.does(HistoryCall::Undo);
    assert_eq!(names(&desk.project())["b"], "b");
    // A switch says what it was, and what changed in between.
    let history = desk.history();
    let of = |name: &str| history.files(history.newest_on(&desk.called(name)).unwrap().unwrap()).unwrap();
    let changes = project_changes::between(&of("Main"), &of("Short")).unwrap();
    assert!(changes.iter().any(|change| change.line.contains("b")), "{changes:?}");
    // The file alone says which branch it is of.
    let file = desk.file();
    drop(desk);
    let desk = ada.open(&file);
    assert_eq!(desk.branch(), "Short");
    desk.switch("Main");
    assert_eq!(names(&desk.project())["a"], "Main");
}

/// Which pulls the project holds is each branch's own.
#[test]
fn a_pull_undone_on_one_branch_is_offered_again_there_only() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    p.two.branch_off("Short");
    // Everyone gets it before anything is changed there.
    p.two.push();
    assert_eq!(p.two.state().presence, Presence::Shared);
    p.one.state();
    assert_eq!(p.one.branches(), ["Main", "Short"]);
    p.two.switch("Main");
    p.one.sets("a", "Sam's");
    p.one.push();
    p.two.pull();
    p.two.does(HistoryCall::Undo);
    assert_eq!((names(&p.two.project())["a"].as_str(), p.two.state().behind.count()), ("a", 1));
    p.two.switch("Short");
    let state = p.two.state();
    assert_eq!((state.behind.count(), state.ahead, state.undone()), (0, 0, false));
    p.two.sets("b", "Short's");
    p.two.push();
    p.two.switch("Main");
    let state = p.two.state();
    assert_eq!((state.behind.count(), state.undone()), (1, true));
    assert!(matches!(p.two.try_push(&Answers::default(), None), Pushed::PullFirst));
    // Merged into it, the branch brings only what is its own.
    p.two.merge("Short", "Main", &Answers::default());
    assert_eq!(p.two.state().behind.count(), 1);
    p.two.pull();
    let now = names(&p.two.project());
    assert_eq!((&*now["a"], &*now["b"]), ("Sam's", "Short's"));
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
}

/// Footage only a branch has, which others may not have been given yet.
#[test]
fn footage_of_a_branch_is_safe_whatever_happens_on_another() {
    let mut p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let clip = p.ada.0.path().join("clip.bin");
    fs::write(&clip, "a clip").unwrap();
    let at = |desk: &Desk| PathBuf::from(desk.project()["assets"]["clip"]["sourcePath"].as_str().unwrap());
    p.two.branch_off("Short");
    p.two.brings(&[&clip], &[]);
    p.two.edit(|project| {
        project["assets"] = json!({ "clip": {
            "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 6, "videoColor": "electron",
        } });
    });
    p.two.switch("Main");
    p.two.sets("a", "Main's");
    p.two.push();
    // The original goes, and Short's push still has it.
    fs::remove_file(&clip).unwrap();
    p.two.switch("Short");
    p.two.push();

    // Sam goes there signed out: it opens without it.
    p.one.pull();
    p.one.state();
    let account = std::mem::replace(&mut p.one.here.account, Account { id: String::new(), name: String::new() });
    p.one.switch("Short");
    assert_eq!(names(&p.one.project()).len(), 2);
    assert!(!at(&p.one).exists());
    p.one.sets("b", "Sam's");
    p.one.switch("Main");
    p.one.switch("Short");
    p.one.here.account = account;
    assert_eq!(p.one.shared(|shared| shared.fetch_rest(&BTreeSet::new())).unwrap(), []);
    assert_eq!(fs::read_to_string(at(&p.one)).unwrap(), "a clip");
    p.one.push();
    p.two.pull();
    same(&p.one, &p.two);
}

/// Files a branch names that nobody put in the project here.
#[test]
fn files_only_a_branch_names_are_asked_about_there() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let two = &p.two;
    let files = [("letter", "a letter of Ada's", Reply::Withhold), ("clip", "a clip for the film", Reply::Yes)];
    two.branch_off("Short");
    for (id, says, reply) in files {
        let path = p.ada.0.path().join(format!("{id}.mov"));
        fs::write(&path, says).unwrap();
        two.edit(|project| project["assets"][id] = linked(id, &path, says.len()));
        // Main has nothing to ask about.
        two.switch("Main");
        two.sets("a", &format!("Main, with {id}"));
        two.push();
        two.switch("Short");
        let mut asked = 0;
        two.push_as(None, |question| {
            let Question::FromHere(files) = question else { return None };
            assert_eq!(files.iter().map(|file| &*file.name).collect::<Vec<_>>(), [format!("{id}.mov")]);
            asked += 1;
            Some(reply.clone())
        });
        assert_eq!((asked, stored(&p.ada, &two.link(), says)), (1, reply == Reply::Yes), "{id}");
    }
    p.one.state();
    p.one.switch("Short");
    let there = p.one.project();
    let read = |id: &str| fs::read_to_string(there["assets"][id]["sourcePath"].as_str()?).ok();
    assert_eq!((read("clip").as_deref(), read("letter")), (Some("a clip for the film"), None));
    // Merged, they are what they were.
    let Pulled::Done(_) = two.merge("Short", "Main", &Answers::default()) else { panic!("asked") };
    two.push();
    for (_, says, reply) in files {
        assert_eq!(stored(&p.ada, &two.link(), says), reply == Reply::Yes, "{says}");
    }
}

/// Sam's originals on a branch stay on Sam's drive. Which of them Ada has for
/// something else is nobody's business, there or once it is merged.
#[test]
fn footage_of_a_branch_is_matched_to_the_projects_own_only() {
    let p = pair("rushes", &[layer("a", None)], |_| {});
    assert!(p.sam.cloud().set_proxies_only(&p.sam.1.workspace, true).unwrap().proxies_only);
    let (theirs, own) = ("film three", "film four");
    let retained = p.ada.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    for bytes in [theirs, own] {
        fs::write(retained.join(hash(bytes.as_bytes())), bytes).unwrap();
    }
    // Ada put one of the two in this project, too.
    p.two.brings(&[], &[own.as_bytes()]);
    p.one.branch_off("Rushes");
    for (id, bytes) in [("three", theirs), ("four", own)] {
        let path = p.sam.0.path().join(format!("{id}.mov"));
        fs::write(&path, bytes).unwrap();
        p.one.brings(&[&path], &[]);
        p.one.edit(|project| project["assets"][id] = linked(id, &path, bytes.len()));
    }
    p.one.push();
    p.two.state();
    p.two.switch("Rushes");
    let there = |step: &str| {
        let rest = p.two.shared(|shared| shared.fetch_rest(&BTreeSet::new())).unwrap();
        assert!(matches!(&rest[..], [file] if file.name == "three.mov" && matches!(file.why, Fetched::Drive(_))), "{step}: {rest:?}");
        let project = p.two.project();
        let read = |id: &str| fs::read_to_string(project["assets"][id]["sourcePath"].as_str()?).ok();
        assert_eq!((read("three"), read("four").as_deref()), (None, Some(own)), "{step}");
        assert!(p.two.history().not_ours().unwrap().contains(&hash(theirs.as_bytes())), "{step}");
    };
    there("on the branch");
    p.two.sets("a", "Ada's");
    p.two.push();
    let Pulled::Done(_) = p.two.merge("Rushes", "Main", &Answers::default()) else { panic!("asked") };
    there("merged");
    p.two.push();
    assert!(!stored(&p.ada, &p.two.link(), theirs));
}

/// The whole story: Ada makes a branch and pushes it, Sam works on Main and
/// on the branch too, Ada merges it with a clash, and Sam sees it arrive.
#[test]
fn two_people_and_a_branch() {
    let p = pair("film", &[layer("a", None), layer("b", None), layer("c", None)], |_| {});
    let Pair { sam, one, two, .. } = &p;
    two.branch_off("Short");
    let state = two.state();
    assert_eq!((state.presence, state.ahead, state.newer.count()), (Presence::OnlyHere, 0, 0));
    let clip = p.ada.0.path().join("clip.bin");
    fs::write(&clip, "a clip").unwrap();
    two.brings(&[&clip], &[]);
    two.edit(|project| {
        layers_of(project, "a", "Ada's");
        project["assets"] = json!({ "clip": {
            "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 6, "videoColor": "electron",
        } });
    });
    two.push();
    let state = two.state();
    assert_eq!((state.presence, state.ahead, state.newer.count()), (Presence::Shared, 0, 0));
    // Sam is told of the branch and stays where they are.
    one.sets("a", "Sam's");
    one.push();
    let state = one.state();
    assert_eq!((state.behind.count(), one.branch()), (0, "Main".to_owned()));
    assert_eq!(one.branches(), ["Main", "Short"]);
    assert_eq!(names(&one.project())["a"], "Sam's");
    // Going there brings its footage.
    one.switch("Short");
    same(one, two);
    let there = one.project()["assets"]["clip"]["sourcePath"].as_str().map(fs::read_to_string);
    assert_eq!(there.and_then(Result::ok).as_deref(), Some("a clip"));
    one.sets("b", "Sam's on Short");
    one.push();
    let state = two.state();
    assert_eq!((state.behind.count(), state.behind.by.iter().map(|who| who.name.as_str()).collect::<Vec<_>>()), (1, vec!["Sam"]));
    // What it would bring can be shown before it is there.
    let (history, newest) = (two.history(), state.newest.unwrap());
    let changes = project_changes::between(
        &history.files(history.head().unwrap().unwrap()).unwrap(),
        &history.files(newest).unwrap(),
    );
    assert_eq!(changes.unwrap().len(), 1);
    assert_eq!(two.pull().label, "Pulled 1 change from Sam");
    same(one, two);

    // Main has had Sam's name for the layer since.
    two.state();
    let into = |answers: &Answers| two.merge("Short", "Main", answers);
    let Pulled::Done(_) = into(&Answers::default()) else { panic!("Main isn't pulled yet") };
    assert_eq!((two.branch().as_str(), two.undo_label().as_deref()), ("Main", Some("Merged Short")));
    let Pulled::Ask(asked) = two.try_pull(&Answers::default()) else { panic!("both named the layer") };
    let Question::Conflicts(conflicts) = asked.question else { panic!("{asked:?}") };
    let [conflict] = &conflicts.project[..] else { panic!("{conflicts:?}") };
    let answers = Answers {
        project: [(conflict.id.clone(), pm_kernel::project_merge::Choice::Ours)].into(),
        ..Answers::default()
    };
    assert!(matches!(two.try_pull(&answers), Pulled::Done(_)));
    two.push();
    one.switch("Main");
    one.pull();
    same(one, two);
    let now = names(&one.project());
    assert_eq!((&*now["a"], &*now["b"]), ("Ada's", "Sam's on Short"));
    // It is one project history for both, with the merge in it.
    let entries = one.history().entries(50).unwrap();
    let merge = entries.iter().find(|entry| entry.kind == Kind::Merged).unwrap();
    assert_eq!((merge.version.message.trim(), merge.parents.len(), merge.sent), ("Merged Short", 2, true));

    // A version's name goes to everyone.
    let version = one.history().head().unwrap().unwrap();
    one.shared(|shared| shared.name_version(version, Some("For the client"))).unwrap();
    two.state();
    let entries = two.history().entries(50).unwrap();
    assert_eq!(entries.iter().find(|e| e.version.id == version).unwrap().name.as_deref(), Some("For the client"));

    // Removed for everyone, it comes back for everyone.
    let short = one.called("Short");
    one.shared(|shared| shared.remove_branch(&short)).unwrap();
    two.state();
    assert_eq!((one.branches(), two.branches()), (vec!["Main".to_owned()], vec!["Main".to_owned()]));
    let removed = two.shared(|shared| shared.removed_branches()).unwrap();
    assert_eq!(removed[0].by.as_ref().unwrap().0, "Sam");
    one.shared(|shared| shared.restore_branch(&shared.removed_branches()?[0])).unwrap();
    two.state();
    assert_eq!((one.branches().len(), two.branches().len()), (2, 2));
    // Whoever is on it is told who took it away.
    two.switch("Short");
    one.shared(|shared| shared.remove_branch(&short)).unwrap();
    let Presence::Removed(removed) = two.state().presence else { panic!("{:?}", two.state().presence) };
    assert_eq!((&removed.id, removed.by.unwrap().0.as_str()), (&short, "Sam"));
    one.shared(|shared| shared.restore_branch(&shared.removed_branches()?[0])).unwrap();
    assert_eq!(two.state().presence, Presence::Shared);
    // Someone's own cloud says the same.
    assert_eq!(sam.cloud().refs(&one.link()).unwrap().branches.unwrap().len(), 1);
}

/// Ada takes a branch away that has work of hers nobody has, and it comes
/// back: put back by her, or by Sam.
#[test]
fn a_branch_put_back_has_what_was_not_pushed_from_it() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let (one, two) = (&p.one, &p.two);
    let short = two.branch_off("Short");
    two.sets("a", "Short's");
    two.push();
    for (at, by_sam) in [false, true, true].into_iter().enumerate() {
        let (mine, clip) = (format!("Not pushed {at}"), p.ada.0.path().join(format!("clip {at}.bin")));
        fs::write(&clip, &mine).unwrap();
        two.brings(&[&clip], &[]);
        two.edit(|project| {
            layers_of(project, "b", &mine);
            project["assets"][&*mine] = json!({
                "id": mine, "name": "clip.bin", "kind": "video", "path": clip, "size": mine.len(), "videoColor": "electron",
            });
        });
        two.switch("Main");
        let newest = two.history().newest_on(&short).unwrap().unwrap();
        two.shared(|shared| shared.remove_branch(&short)).unwrap();
        let by = if by_sam { one } else { two };
        by.state();
        by.shared(|shared| shared.restore_branch(&shared.removed_branches()?[0])).unwrap();
        two.state();
        assert_eq!(two.history().newest_on(&short).unwrap(), Some(newest), "by Sam: {by_sam}");
        assert_eq!(two.says("Short", "b"), mine);
        // Taken away by somebody else meanwhile, it is hers alone.
        if at == 1 {
            one.shared(|shared| shared.remove_branch(&short)).unwrap();
            two.state();
            assert_eq!(two.says("Short", "b"), mine);
            one.shared(|shared| shared.restore_branch(&shared.removed_branches()?[0])).unwrap();
            two.state();
        }
        // Its footage waits for its push, whatever Main sends.
        two.sets("a", &format!("Main {at}"));
        two.push();
        fs::remove_file(&clip).unwrap();
        two.switch("Short");
        two.push();
        assert!(stored(&p.ada, &two.link(), &mine), "{at}");
    }
    one.state();
    one.switch("Short");
    same(one, two);
}

/// The app quits at any step of taking a branch away for everyone, and of
/// putting it back, with work on it nobody else has.
#[test]
fn a_quit_while_a_branch_is_taken_away_or_put_back_loses_nothing() {
    let mut p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let short = p.two.branch_off("Short");
    p.two.push();
    for putting_back in [false, true] {
        for at in 1..STEPS {
            if p.two.branch() != "Short" {
                p.two.switch("Short");
            }
            let mine = format!("Not pushed {putting_back} {at}");
            p.two.sets("a", &mine);
            p.two.switch("Main");
            let newest = p.two.history().newest_on(&short).unwrap().unwrap();
            let gone = |desk: &Desk| desk.shared(|shared| shared.removed_branches()).unwrap().into_iter().find(|b| b.id == short);
            if putting_back {
                p.two.shared(|shared| shared.remove_branch(&short)).unwrap();
            }
            let (file, removed) = (p.two.file(), gone(&p.two));
            let ran = run(&mut p.two, What::Quit, at, None, |_| false, |shared| match &removed {
                Some(removed) => shared.restore_branch(removed),
                None => shared.remove_branch(&short),
            });
            let step = format!("putting back {putting_back}, at {at}, {:?}", ran.steps);
            drop(p.two);
            p.two = p.ada.open(&file);
            p.two.state();
            // It is there or it isn't, as it is for everyone.
            let there = p.one.here.cloud.refs(&p.one.link()).unwrap().branches.unwrap().iter().any(|b| b.id.as_str() == short.as_str());
            assert_eq!(p.two.branches().contains(&"Short".to_owned()), there, "{step}");
            if !there {
                p.two.shared(|shared| shared.restore_branch(&gone(&p.two).unwrap())).unwrap();
            }
            p.two.state();
            assert_eq!(p.two.history().newest_on(&short).unwrap(), Some(newest), "{step}");
            assert_eq!(p.two.says("Short", "a"), mine, "{step}");
            if !ran.happened {
                assert!(at > 2, "{step}");
                break;
            }
        }
    }
}

/// What a version is called was changed while the cloud was out of reach.
#[test]
fn a_name_given_alone_is_the_one_shown_once_back() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let mut two = p.two;
    let version = two.history().head().unwrap().unwrap();
    let there = |desk: &Desk| {
        let refs = desk.here.cloud.refs(&desk.link()).unwrap();
        refs.names.into_iter().flatten().find(|named| named.commit.0 == version).map(|named| named.name)
    };
    for name in [Some("First"), Some("Second"), None] {
        let nobody = Account { id: String::new(), name: String::new() };
        let account = std::mem::replace(&mut two.here.account, nobody);
        two.shared(|shared| shared.name_version(version, name)).unwrap();
        two.here.account = account;
        two.state();
        let here = two.history().names().unwrap().remove(&version);
        assert_eq!((here.as_deref(), there(&two).as_deref()), (name, name));
    }
}

/// A look at the cloud can take a while. What was named and sent in it is not
/// what its answer says, and stays.
#[test]
fn a_name_sent_while_the_cloud_is_looked_at_stays() {
    let mut p = pair("film", &[layer("a", None)], |_| {});
    let version = p.two.history().head().unwrap().unwrap();
    for at in 1..STEPS {
        let (history, cloud, project) = (p.two.history(), p.two.here.cloud.clone(), p.two.link());
        let name = format!("Named {at}");
        let given = name.clone();
        let ran = run(
            &mut p.two,
            What::Edit,
            at,
            None,
            move |_| {
                history.name_version(version, Some(&given)).unwrap();
                cloud.name_version(&project, &pm_cloud_client::wire::Sha1(version), Some(&given)).unwrap();
                history.sent_name(version, Some(&given)).unwrap();
                true
            },
            |shared| shared.check(),
        );
        let step = format!("at {at}, {}", ran.at());
        ran.done.unwrap().unwrap();
        if !ran.happened {
            return;
        }
        assert_eq!(p.two.history().names().unwrap().get(&version), Some(&name), "{step}");
    }
    panic!("more steps than that");
}

/// A push gets there and its answer doesn't: the next look finds it.
#[test]
fn what_got_there_is_sent_even_when_nobody_heard_so() {
    let mut p = pair("film", &[layer("a", None)], |_| {});
    let mut unheard = 0;
    for at in 1..STEPS {
        p.two.sets("a", &format!("Ada {at}"));
        let answers = Answers::default();
        let ran = run(&mut p.two, What::Offline, at, None, |_| false, |shared| {
            shared.push(Push { answers: &answers, workspace: None })
        });
        p.two.here.mac.save().unwrap();
        let state = p.two.state();
        let there = p.two.here.cloud.refs(&p.two.link()).unwrap().project.unwrap().commit.0;
        let entries = p.two.history().entries(99).unwrap();
        assert!(entries.iter().find(|entry| entry.version.id == there).unwrap().sent, "at {at}, {}", ran.at());
        let newest = p.two.history().head().unwrap() == Some(there);
        assert_eq!(state.ahead == 0, newest, "at {at}, {}", ran.at());
        unheard += usize::from(newest && matches!(ran.done, Some(Err(_))));
        let sent = p.two.try_push(&Answers::default(), None);
        assert_eq!(matches!(sent, Pushed::Nothing), newest, "at {at}, {}: {sent:?}", ran.at());
        if !ran.happened {
            assert!(unheard > 0);
            return;
        }
    }
    panic!("more steps than that");
}

/// Which versions the others have is the same whoever looks.
#[test]
fn a_version_is_sent_once_any_branch_was_sent_with_it() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &[layer("a", None), layer("b", None)])));
    one.sets("a", "Before");
    one.here.mac.save().unwrap();
    let before = one.history().head().unwrap().unwrap();
    one.sets("a", "Shared");
    one.push_as(Some(&sam.1.workspace), |_| None);
    let sent = |version: pm_ext_history::ObjectId| {
        let said = pm_compat_runner::shared_tools::versions(&one.history(), &json!({ "limit": 100 })).unwrap();
        let all = said["versions"].as_array().unwrap();
        let one = all.iter().find(|shown| shown["id"] == version.to_string()).unwrap_or_else(|| panic!("{said}"));
        one["sent"].as_bool().unwrap()
    };
    assert!(!sent(before), "from before it was shared");
    assert!(sent(one.history().head().unwrap().unwrap()));
    // Not pushed on Main, and pushed with the branch made from it.
    one.sets("a", "Main's");
    one.here.mac.save().unwrap();
    let mains = one.history().head().unwrap().unwrap();
    assert!(!sent(mains));
    one.branch_off("Short");
    one.sets("b", "Short's");
    one.push();
    one.switch("Main");
    assert!(sent(mains));
}

/// Whom to ask to render depends on what of the branch they have.
#[test]
fn a_branch_is_rendered_by_those_who_have_it() {
    use pm_cloud_client::shared::render::render_people;
    let p = pair("film", &[layer("a", None)], |_| {});
    let short = p.two.branch_off("Short");
    let people = || render_people(&p.two.here.cloud, &p.two.link(), &short).unwrap();
    assert_eq!((people().commit, people().people.len()), (None, 0));
    p.two.sets("a", "Short's");
    p.two.push();
    let head = p.two.history().head().unwrap().unwrap();
    assert_eq!((people().commit.map(|commit| commit.0), people().people.len()), (Some(head), 1));
}

/// Main keeps all it had when Short is merged into it: that they are merged
/// is still something to send.
#[test]
fn a_merge_that_changes_nothing_is_still_sent() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let two = &p.two;
    two.branch_off("Short");
    two.sets("a", "Short's");
    two.push();
    two.switch("Main");
    two.sets("a", "Main's");
    two.push();
    assert_eq!(two.state().ahead, 0);
    let Pulled::Ask(asked) = two.merge("Short", "Main", &Answers::default()) else { panic!("no question") };
    let Question::Conflicts(conflicts) = asked.question else { panic!("{asked:?}") };
    let answers = Answers {
        project: [(conflicts.project[0].id.clone(), pm_kernel::project_merge::Choice::Ours)].into(),
        ..Answers::default()
    };
    assert!(matches!(two.merge("Short", "Main", &answers), Pulled::Done(_)));
    assert_eq!(names(&two.project())["a"], "Main's");
    assert_eq!(two.state().ahead, 1);
    two.push();
    assert_eq!(two.state().ahead, 0);
    p.one.pull();
    p.one.state();
    assert!(matches!(p.one.merge("Short", "Main", &Answers::default()), Pulled::Nothing));
}

#[test]
fn a_merge_with_a_clash_asks_before_anything_changes() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let two = &p.two;
    two.branch_off("Short");
    two.sets("a", "Short's");
    two.switch("Main");
    two.sets("a", "Main's");
    two.switch("Short");
    let before = (two.project(), two.undo_label(), two.history().entries(9).unwrap().len());
    let Pulled::Ask(asked) = two.merge("Short", "Main", &Answers::default()) else { panic!("no question") };
    let Question::Conflicts(conflicts) = asked.question else { panic!("{asked:?}") };
    let shown = [&conflicts.project[0].ours, &conflicts.project[0].theirs].map(|v| v.as_ref().unwrap().as_str().unwrap());
    // Ours is the branch it goes into.
    assert_eq!(shown, ["Main's", "Short's"]);
    assert_eq!((two.project(), two.undo_label()), (before.0, before.1));
    let answers = Answers {
        project: [(conflicts.project[0].id.clone(), pm_kernel::project_merge::Choice::Theirs)].into(),
        ..Answers::default()
    };
    assert!(matches!(two.merge("Short", "Main", &answers), Pulled::Done(_)));
    assert_eq!((names(&two.project())["a"].as_str(), two.branch().as_str()), ("Short's", "Main"));
    // One undo takes it back, and Main is Main again.
    two.does(HistoryCall::Undo);
    assert_eq!(names(&two.project())["a"], "Main's");
    // Then it isn't merged, and asks the same again.
    assert!(matches!(two.merge("Short", "Main", &Answers::default()), Pulled::Ask(_)));
    assert!(matches!(two.merge("Short", "Main", &answers), Pulled::Done(_)));
    assert_eq!(names(&two.project())["a"], "Short's");
}

/// What others did on Main meanwhile is theirs, also where a look from a branch
/// knew of it first.
#[test]
fn what_came_to_main_while_on_a_branch_is_said_to_be_whose_it_is() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let two = &p.two;
    two.branch_off("Short");
    two.push();
    for (layer, to) in [("a", "One"), ("b", "Two")] {
        p.one.sets(layer, to);
        p.one.push();
        two.state();
    }
    two.switch("Main");
    let behind = two.state().behind;
    assert_eq!((behind.changes, behind.by.iter().map(|who| who.name.as_str()).collect::<Vec<_>>()), (2, vec!["Sam"]));
    assert_eq!(two.pull().label, "Pulled 2 changes from Sam");
    same(&p.one, two);
}

/// Undoing the merge of a branch means it isn't merged, for everyone who has
/// the two: it can be merged again, whoever does, and what it brought is
/// nothing that Main took out.
#[test]
fn a_merge_that_was_undone_can_be_made_again() {
    // Undone before anyone had it, or after; and with something done to Main
    // since, saved with the undo as one version or not.
    for sent in [false, true] {
        for edit in [None, Some(false), Some(true)] {
            let case = format!("sent {sent}, edit {edit:?}");
            let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
            let two = &p.two;
            two.branch_off("Short");
            two.sets("a", "Short's");
            two.push();
            two.switch("Main");
            assert!(matches!(two.merge("Short", "Main", &Answers::default()), Pulled::Done(_)));
            assert_eq!(two.state().ahead, 1, "{case}");
            if sent {
                two.push();
                p.one.pull();
                assert_eq!(names(&p.one.project())["a"], "Short's", "{case}");
            }
            two.does(HistoryCall::Undo);
            if edit != Some(true) {
                two.here.mac.save().unwrap();
                assert_eq!(two.state().ahead, usize::from(sent), "{case}");
            }
            if edit.is_some() {
                two.sets("b", "Main's");
            }
            if sent || edit.is_some() {
                two.push();
                p.one.pull();
                same(&p.one, two);
            }
            assert_eq!(two.state().ahead, 0, "{case}");
            for desk in [&p.one, two] {
                desk.state();
                let has = names(&desk.project());
                assert_eq!((&*has["a"], &*has["b"]), ("a", if edit.is_some() { "Main's" } else { "b" }), "{case}");
            }
            // Taking Main into the branch takes out nothing of it either.
            assert!(!matches!(two.merge("Main", "Short", &Answers::default()), Pulled::Ask(_)), "{case}");
            assert_eq!(names(&two.project())["a"], "Short's", "{case}");
            let head = || p.one.history().head().unwrap().unwrap();
            let was = head();
            assert!(matches!(p.one.merge("Short", "Main", &Answers::default()), Pulled::Done(_)), "{case}");
            let made = p.one.history().authors(Some(was), head()).unwrap();
            let who: Vec<_> = made.iter().filter(|(path, _)| path.ends_with("/a.json")).map(|(_, who)| who.as_str()).collect();
            assert_eq!(who, ["Ada"], "{case}");
            let has = names(&p.one.project());
            assert_eq!((&*has["a"], &*has["b"]), ("Short's", if edit.is_some() { "Main's" } else { "b" }), "{case}");
            assert!(matches!(p.one.merge("Short", "Main", &Answers::default()), Pulled::Nothing), "{case}");
        }
    }
}
/// What Main lacks of a branch is told from the open project, also before an
/// undo is saved.
#[test]
fn a_merge_is_undone_in_the_open_project_before_that_is_saved() {
    let p = pair("film", &[layer("a", None)], |_| {});
    let one = &p.one;
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.here.mac.save().unwrap();
    one.switch("Main");
    let short = one.history().newest_on(&one.called("Short")).unwrap().unwrap();
    let before = one.history().head().unwrap();
    assert!(matches!(one.merge("Short", "Main", &Answers::default()), Pulled::Done(_)));
    let both = || {
        let history = one.history();
        let mac = &one.here.mac;
        let open = pm_project_history::undone::merged_into(&mac.kernel.published(&mac.session.project).unwrap().snapshot);
        history.branched(history.as_open(history.head().unwrap().unwrap(), open).unwrap(), short).unwrap()
    };
    assert_eq!(both(), Some(short));
    one.does(HistoryCall::Undo);
    assert_eq!(both(), before);
    one.does(HistoryCall::Redo);
    assert_eq!(both(), Some(short));
}

/// A branch made while a merge stood has what that brought, and brings it
/// along when it is merged after the undo.
#[test]
fn a_branch_made_with_a_merge_that_is_undone_since_brings_it_along() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let two = &p.two;
    two.branch_off("Short");
    two.sets("a", "Short's");
    two.switch("Main");
    assert!(matches!(two.merge("Short", "Main", &Answers::default()), Pulled::Done(_)));
    let merged = two.history().head().unwrap().unwrap();
    two.does(HistoryCall::Undo);
    two.shared(|shared| shared.make_branch("Long", Some(merged))).unwrap();
    two.switch("Long");
    two.sets("b", "Long's");
    assert!(matches!(two.merge("Long", "Main", &Answers::default()), Pulled::Done(_)));
    let has = names(&two.project());
    assert_eq!((two.branch().as_str(), &*has["a"], &*has["b"]), ("Main", "Short's", "Long's"));
}

/// Redone it is merged again, also after a save in between, and with another
/// merge undone and redone on top of it.
#[test]
fn a_merge_that_was_redone_is_merged() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    let two = &p.two;
    for (branch, layer) in [("Short", "a"), ("Long", "b")] {
        two.branch_off(branch);
        two.sets(layer, branch);
        two.push();
        two.switch("Main");
    }
    for branch in ["Short", "Long"] {
        assert!(matches!(two.merge(branch, "Main", &Answers::default()), Pulled::Done(_)));
    }
    let save = || _ = two.here.mac.save().unwrap();
    for saved in [true, false] {
        for _ in 0..2 {
            two.does(HistoryCall::Undo);
            if saved {
                save();
            }
        }
        save();
        assert_eq!(two.state().ahead, 0);
        for _ in 0..2 {
            two.does(HistoryCall::Redo);
            if saved {
                save();
            }
        }
        save();
        for branch in ["Short", "Long"] {
            assert!(matches!(two.merge(branch, "Main", &Answers::default()), Pulled::Nothing), "{branch}, {saved}");
        }
    }
    two.push();
    p.one.pull();
    same(&p.one, two);
    p.one.state();
    for branch in ["Short", "Long"] {
        assert!(matches!(p.one.merge(branch, "Main", &Answers::default()), Pulled::Nothing), "{branch}");
    }
}

/// Two make a branch of one name, one of them before the project is shared.
#[test]
fn a_branch_from_before_the_project_was_shared_joins_it() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::new(&world, &world.person("Ada", None));
    let one = sam.open(&sam.file("film.pmv", &project("film", &[layer("a", None), layer("b", None)])));
    one.sets("a", "Before");
    one.branch_off("Short");
    let clip = sam.0.path().join("clip.bin");
    fs::write(&clip, "a clip").unwrap();
    one.brings(&[&clip], &[]);
    one.edit(|project| {
        project["assets"] = json!({ "clip": {
            "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 6, "videoColor": "electron",
        } });
        layers_of(project, "b", "Short's");
    });
    let refused = one.shared(|shared| {
        shared.push(Push { answers: &Answers::default(), workspace: Some(&sam.1.workspace) })
    });
    assert!(refused.is_err());
    assert!(one.shared(|shared| shared.link()).unwrap().is_none(), "nothing was made in the cloud");
    one.switch("Main");
    one.sets("a", "Main's");
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.share_with(&sam, &ada);
    let two = ada.join("film");
    two.branch_off("Short");
    two.sets("a", "Ada's");
    two.push();
    // Sam's Short was made before anyone else had the project: it goes on
    // from what they were given, and gets a name of its own.
    one.state();
    let mine = one.history().branches().unwrap().into_iter().find(|b| b.cloud.is_none()).unwrap();
    one.shared(|shared| shared.switch(&mine.id)).unwrap();
    assert_eq!(one.state().behind.count(), 1);
    assert!(matches!(one.try_push(&Answers::default(), None), Pushed::PullFirst));
    one.pull();
    one.push();
    let names_of = names(&one.project());
    assert_eq!((&*names_of["a"], &*names_of["b"]), ("Main's", "Short's"));
    two.state();
    let mut all = two.branches();
    all.sort();
    assert_eq!(all, ["Main", "Short", "Short 2"]);
    // Nothing from before is there.
    let history = two.history();
    let newest = history.newest_on(&two.called("Short 2")).unwrap().unwrap();
    assert!(history.lacks(&[history.first(newest).unwrap()]).unwrap().is_empty());
    assert_eq!(history.first(newest).unwrap(), history.first(history.head().unwrap().unwrap()).unwrap());
    let said: Vec<_> = history.entries(50).unwrap().iter().map(|e| e.version.message.trim().to_owned()).collect();
    assert_eq!(said.iter().filter(|said| *said == "Shared").count(), 1, "{said:?}");
    two.switch("Short 2");
    let there = two.project()["assets"]["clip"]["sourcePath"].as_str().map(fs::read_to_string);
    assert_eq!(there.and_then(Result::ok).as_deref(), Some("a clip"));
}

/// Sam starts the history again while Ada is on a branch with work that
/// wasn't pushed.
#[test]
fn a_history_started_again_leaves_each_their_branch() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    p.two.branch_off("Short");
    p.two.sets("b", "Short's");
    p.two.push();
    p.two.sets("a", "Not pushed");
    p.one.state();
    // Not over work the person starting it hasn't seen.
    p.two.push();
    let refused = p.one.shared(|shared| shared.start_again(&[]));
    assert_eq!(refused.unwrap_err().to_string(), "Somebody changed this project meanwhile. Look at it again first.");
    p.two.sets("b", "Not pushed either");
    p.one.state();
    p.one.shared(|shared| shared.start_again(&[])).unwrap();
    p.one.state();
    assert_eq!(p.one.branches(), ["Main"]);
    let state = p.two.state();
    assert_eq!((state.presence, p.two.branch().as_str()), (Presence::OnlyHere, "Short"));
    let hers = names(&p.two.project());
    assert_eq!((&*hers["a"], &*hers["b"]), ("Not pushed", "Not pushed either"));
    p.two.pull();
    p.two.push();
    p.one.state();
    p.one.switch("Short");
    same(&p.one, &p.two);
    let shared = names(&p.one.project());
    assert_eq!((&*shared["a"], &*shared["b"]), ("Not pushed", "Not pushed either"));
}
