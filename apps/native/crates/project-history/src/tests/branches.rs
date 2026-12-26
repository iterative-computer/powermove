use super::*;
use crate::InCloud;

/// Writes the staged document as the project's file.
struct Switch(PathBuf);
impl Steps for Switch {
    fn extensions(&mut self, _: &Pull, _: &Path) -> std::result::Result<(), String> {
        Ok(())
    }
    fn media(&mut self, _: &Pull, _: &Path) -> std::result::Result<(), String> {
        Ok(())
    }
    fn document(&mut self, _: &Pull, stage: &Path) -> std::result::Result<(), String> {
        fs::copy(stage.join("document"), &self.0).map(drop).map_err(|e| e.to_string())
    }
    fn save(&mut self, _: &Pull, _: &Path) -> std::result::Result<SavedFile, String> {
        Ok(saved(&self.0))
    }
}
fn says(since: u64, branches: &[(BranchId, String, ObjectId)], names: &[(ObjectId, String)]) -> InCloud {
    InCloud { since, branches: branches.to_vec(), makers: vec![], names: names.to_vec() }
}
impl Setup {
    /// A save of the project's file, and its version.
    fn saves(&self, text: &str) -> ObjectId {
        let file = saved(&self.write("film.pmv", text));
        noted(&self.history, text, SAVED, file).unwrap().id()
    }
    fn stage_switch(&self, to: &BranchId) -> Result<Pull> {
        let newest = self.history.newest_on(to)?.unwrap();
        let stage = self.history.stage()?;
        let text = self.history.file(newest, "project.json")?.unwrap();
        fs::write(stage.dir().join("document"), text).unwrap();
        stage.switch(to, newest, "Switched", serde_json::Value::Null)
    }
    fn go(&self, to: &BranchId) {
        self.stage_switch(to).unwrap();
        self.history.finish(&mut Switch(self.profile.path().join("film.pmv"))).unwrap();
    }
    fn film(&self) -> String {
        fs::read_to_string(self.profile.path().join("film.pmv")).unwrap()
    }
    /// A version by somebody else, as a pull would bring it.
    fn theirs(&self, parents: &[ObjectId], text: &str) -> ObjectId {
        let repo = self.history.existing().unwrap();
        let tree = repo.store(&plain(project(text))).unwrap();
        repo.commit(tree, parents, &Author::person(Some("Ana")), SAVED, &[], &[]).unwrap()
    }
    /// The newest both have, all of them here.
    fn common(&self, one: ObjectId, other: ObjectId) -> Vec<ObjectId> {
        let [one, other] = [one, other].map(|version| self.history.side(version).unwrap());
        let common = self.history.common(&one, &other, With::Branch).unwrap();
        assert_eq!(common.gone, None);
        common.here
    }
    fn stands_for(&self, one: ObjectId, whole: ObjectId) {
        crate::past::stands_for(&self.history.existing().unwrap(), one, whole).unwrap();
    }
    /// A look at the cloud, which has these branches and names.
    fn hears(&self, branches: &[(BranchId, String, ObjectId)], names: &[(ObjectId, String)]) {
        let since = self.history.changes().unwrap();
        assert!(self.history.note_cloud(&says(since, branches, names)).unwrap());
    }
    fn names(&self) -> Vec<(String, bool)> {
        self.history.branches().unwrap().into_iter().map(|b| (b.name, b.current)).collect()
    }
}

#[test]
fn work_on_a_branch_stays_there_and_main_s_stays_on_main() {
    let s = setup();
    assert!(s.history.branches().unwrap().is_empty());
    let one = s.saves("one");
    assert_eq!(s.names(), [("Main".to_owned(), true)]);
    let short = s.history.make_branch("Short version", one).unwrap();
    // Making one goes nowhere.
    assert!(s.history.branch().unwrap().is_main());
    s.go(&short);
    assert_eq!((s.film().as_str(), s.history.branch().unwrap()), ("one", short.clone()));
    let two = s.saves("short");
    assert_eq!(s.history.head().unwrap(), Some(two));
    assert_eq!(s.history.newest_on(&BranchId::default()).unwrap(), Some(one));
    s.go(&BranchId::default());
    assert_eq!((s.film().as_str(), s.history.head().unwrap()), ("one", Some(one)));
    let main = s.saves("main");
    s.go(&short);
    assert_eq!(s.film(), "short");
    let log: Vec<_> = s.history.log(9).unwrap().iter().map(|v| v.id).collect();
    assert_eq!(log, [two, one], "a branch's own, then what it was made from");
    let entries = s.history.entries(9).unwrap();
    let on = |id| entries.iter().find(|e| e.version.id == id).unwrap().branch.clone();
    assert_eq!((on(two), on(main).is_main(), on(one).is_main()), (short, true, true));
}

#[test]
fn a_crash_anywhere_in_a_switch_leaves_one_branch_or_the_other_whole() {
    for at in [Fault::BeforeReady, Fault::BeforeRefs, Fault::BeforeSidecar, Fault::BeforeCleared] {
        for only_in_cloud in [false, true] {
            let s = setup();
            let one = s.saves("one");
            let short = s.history.make_branch("Short", one).unwrap();
            if only_in_cloud {
                let theirs = s.theirs(&[one], "short");
                let repo = s.history.existing().unwrap();
                repo.unname(&short.here(), one).unwrap();
                s.hears(&[(short.clone(), "Short".into(), theirs)], &[]);
            } else {
                s.go(&short);
                s.saves("short");
                s.go(&BranchId::default());
            }
            let main = s.saves("main");
            let path = s.profile.path().join("film.pmv");
            crash(at, || {
                s.stage_switch(&short).unwrap();
                s.history.finish(&mut Switch(path.clone())).unwrap();
            });
            // The next launch, before the project opens.
            let recovered = s.history.recover(&mut Switch(path.clone())).unwrap();
            let (branch, film) = (s.history.branch().unwrap(), s.film());
            if at == Fault::BeforeReady {
                assert_eq!(recovered, Recovery::Nothing);
                assert_eq!((branch.is_main(), film.as_str()), (true, "main"), "{at:?}");
            } else {
                assert_eq!((branch, film.as_str()), (short.clone(), "short"), "{at:?}");
                assert_eq!(s.history.head().unwrap(), s.history.newest_on(&short).unwrap());
            }
            // Nothing of the other was touched, and the file is noted.
            assert_eq!(s.history.newest_on(&BranchId::default()).unwrap(), Some(main), "{at:?}");
            assert_eq!(s.history.sidecar().unwrap().file, Some(saved(&path)), "{at:?}");
            let next = s.saves("next");
            assert_eq!(s.history.head().unwrap(), Some(next));
        }
    }
}

#[test]
fn a_save_on_the_way_out_isn_t_left_behind() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    let stage = s.history.stage().unwrap();
    s.saves("more");
    let late = stage.switch(&short, one, "Switched", serde_json::Value::Null);
    assert_eq!(late.unwrap_err(), Error::Moved);
    // Nor what the branch got since it was staged.
    let stage = s.history.stage().unwrap();
    let late = stage.switch(&short, s.theirs(&[], "older"), "Switched", serde_json::Value::Null);
    assert_eq!(late.unwrap_err(), Error::Moved);
    assert!(s.history.branch().unwrap().is_main());
    // While a switch waits to be finished, no version goes anywhere.
    s.stage_switch(&short).unwrap();
    assert_eq!(s.commit(project("late"), &me(), SAVED).unwrap_err(), Error::PullUnfinished);
    assert_eq!(s.history.remove_branch(&short).unwrap_err(), Error::OnBranch);
}

#[test]
fn names_are_one_line_and_each_its_own() {
    let s = setup();
    let one = s.saves("one");
    let make = |name: &str| s.history.make_branch(name, one).unwrap();
    let short = make("  Short\n version ");
    make("short version");
    make("Main");
    make("\n");
    let mut names: Vec<_> = s.names().into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["Branch", "Main", "Main 2", "Short version", "short version 2"]);
    // Its own name is no reason for a number.
    s.history.rename_branch(&short, "SHORT version").unwrap();
    s.history.rename_branch(&short, &"x".repeat(200)).unwrap();
    assert!(s.names().iter().any(|(name, _)| *name == "x".repeat(LABEL)));
    assert_eq!(s.history.rename_branch(&BranchId::default(), "Trunk").unwrap_err(), Error::NoBranch);
    let id = short.as_str();
    assert_eq!((BranchId::new(id), id.as_bytes()[14]), (Some(short.clone()), b'4'));
    for bad in ["", "Main", "../main", &id[1..], &id.to_uppercase()] {
        assert_eq!(BranchId::new(bad), None, "{bad}");
    }
}

#[test]
fn a_removed_branch_s_versions_stay_in_the_history() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    s.go(&short);
    let two = s.saves("short");
    assert_eq!(s.history.remove_branch(&short).unwrap_err(), Error::OnBranch);
    assert_eq!(s.history.remove_branch(&BranchId::default()).unwrap_err(), Error::OnBranch);
    s.go(&BranchId::default());
    s.history.remove_branch(&short).unwrap();
    assert_eq!(s.names(), [("Main".to_owned(), true)]);
    s.history.remove_branch(&short).unwrap();
    let entries = s.history.entries(9).unwrap();
    assert_eq!(entries.iter().map(|e| (e.version.id, &e.branch)).collect::<Vec<_>>(), [(two, &short), (one, &BranchId::default())]);
    assert_eq!(s.history.files(two).unwrap(), project("short"));
}

#[test]
fn a_branch_the_others_removed_goes_unless_there_is_work_on_it_here() {
    let s = setup();
    let one = s.saves("one");
    s.history.set_cloud_head(one).unwrap();
    let id = |n: u32| BranchId::new(&format!("00000000-0000-4000-a000-00000000000{n}")).unwrap();
    let theirs = s.theirs(&[one], "theirs");
    let all: Vec<_> = (1..4).map(|n| (id(n), format!("B{n}"), theirs)).collect();
    s.hears(&all, &[]);
    assert_eq!(s.names().len(), 4);
    s.go(&id(2));
    let mine = s.saves("mine");
    s.go(&id(3));
    s.hears(&[], &[]);
    // The first is gone; the second has a version nobody else has; this Mac
    // is on the third.
    let mut left = s.names();
    left.sort();
    assert_eq!(left, [("B2".to_owned(), false), ("B3".to_owned(), true), ("Main".to_owned(), false)]);
    assert_eq!(s.history.newest_on(&id(2)).unwrap(), Some(mine));
    assert!(s.history.branches().unwrap().iter().all(|b| b.id.is_main() || b.cloud.is_none()));
}

/// What was on a branch when it was taken away stays, whatever is taken away
/// under its name later.
#[test]
fn a_branch_taken_away_twice_keeps_what_it_had_both_times() {
    let s = setup();
    let one = s.saves("one");
    let (main, short) = (BranchId::default(), BranchId::new("00000000-0000-4000-a000-000000000001").unwrap());
    let there = |main_at: ObjectId, short_at: Option<ObjectId>| {
        let mut all = vec![(main.clone(), String::new(), main_at)];
        all.extend(short_at.map(|at| (short.clone(), "Short".to_owned(), at)));
        s.hears(&all, &[]);
    };
    let first = s.theirs(&[one], "first");
    there(one, Some(first));
    there(one, None);
    // The history was started again, and the branch with it.
    let again = s.theirs(&[], "one");
    let second = s.theirs(&[again], "second");
    there(again, Some(second));
    assert_eq!(s.history.newest_on(&short).unwrap(), Some(second));
    there(again, None);
    let mut kept: Vec<_> = s.history.removed_branches().unwrap().into_iter().map(|(_, name, newest)| (name, newest.id)).collect();
    kept.sort();
    let mut wanted = [("Short".to_owned(), first), ("Short".to_owned(), second)];
    wanted.sort();
    assert_eq!(kept, wanted);
    // Each can be put back.
    for (id, ..) in s.history.removed_branches().unwrap() {
        s.history.restore_branch(&id).unwrap();
    }
    let mut names: Vec<_> = s.names().into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["Main", "Short", "Short 2"]);
}

/// One that was being taken away goes, and what only this Mac had of it is
/// there to be put back: also when others have the branch again by then.
#[test]
fn a_crash_while_a_branch_is_taken_away_keeps_what_only_this_mac_has() {
    for at in [Fault::BeforeRefs, Fault::BetweenRefs] {
        for back in [false, true] {
            let s = setup();
            let one = s.saves("one");
            s.history.set_cloud_head(one).unwrap();
            let (main, short) = (BranchId::default(), BranchId::new("00000000-0000-4000-a000-000000000001").unwrap());
            let theirs = s.theirs(&[one], "theirs");
            let (alone, both) = (
                vec![(main.clone(), String::new(), one)],
                vec![(main.clone(), String::new(), one), (short.clone(), "Short".to_owned(), theirs)],
            );
            s.hears(&both, &[]);
            s.go(&short);
            let mine = s.saves("mine");
            s.go(&main);
            s.history.note_removing(&short, true).unwrap();
            crash(at, || s.history.remove_branch(&short).unwrap());
            // The next launch looks at the cloud.
            s.hears(if back { &both } else { &alone }, &[]);
            if !back {
                assert_eq!(s.names(), [("Main".to_owned(), true)], "{at:?}");
                let kept = s.history.removed_branches().unwrap();
                assert_eq!(kept.iter().map(|(id, _, newest)| (id, newest.id)).collect::<Vec<_>>(), [(&short, mine)]);
                s.history.restore_branch(&short).unwrap();
            }
            assert_eq!(s.history.newest_on(&short).unwrap(), Some(mine), "{at:?} {back}");
            assert!(s.history.removed_branches().unwrap().is_empty(), "{at:?} {back}");
        }
    }
}

#[test]
fn a_new_branch_sends_only_what_the_cloud_lacks() {
    let s = setup();
    let one = s.saves("one");
    assert_eq!(s.history.sent().unwrap(), None);
    s.history.set_cloud_head(one).unwrap();
    // Made over a version of Main's that wasn't pushed.
    let main = s.saves("main");
    let short = s.history.make_branch("Short", main).unwrap();
    s.go(&short);
    let two = s.saves("short");
    let unsent = |s: &Setup| s.history.unsent_versions().unwrap().iter().map(|v| v.id).collect::<Vec<_>>();
    assert_eq!((s.history.sent().unwrap(), unsent(&s)), (Some(one), vec![main, two]));
    s.history.set_cloud_head(two).unwrap();
    assert!(unsent(&s).is_empty());
    s.go(&BranchId::default());
    assert_eq!(unsent(&s), [main], "Main's own is still Main's to push");
    let entries = s.history.entries(9).unwrap();
    assert!(entries.iter().all(|e| e.sent), "the cloud has them all by the branch");
}

#[test]
fn a_version_s_name_goes_to_the_others_and_theirs_come_here() {
    let s = setup();
    let (one, two) = (s.saves("one"), s.saves("two"));
    s.history.set_cloud_head(two).unwrap();
    s.history.name_version(one, Some(" Sent to the client ")).unwrap();
    let named = |s: &Setup| -> Vec<Option<String>> {
        s.history.entries(9).unwrap().into_iter().map(|e| e.name).collect()
    };
    assert_eq!(named(&s), [None, Some("Sent to the client".to_owned())]);
    // What the cloud says doesn't undo what it hasn't heard yet.
    s.hears(&[], &[(one, "Old".into()), (two, "Theirs".into())]);
    assert_eq!(named(&s), [Some("Theirs".to_owned()), Some("Sent to the client".to_owned())]);
    assert_eq!(s.history.unsent_names().unwrap(), [(one, Some("Sent to the client".to_owned()))]);
    s.history.sent_name(one, Some("Something else")).unwrap();
    assert_eq!(s.history.unsent_names().unwrap().len(), 1);
    s.history.sent_name(one, Some("Sent to the client")).unwrap();
    s.hears(&[], &[]);
    assert_eq!((named(&s), s.history.unsent_names().unwrap()), (vec![None, None], vec![]));
    s.history.name_version(two, None).unwrap();
    // One the cloud doesn't have yet goes there after its version.
    s.history.name_version(s.saves("three"), Some("Three")).unwrap();
    assert_eq!(s.history.unsent_names().unwrap(), [(two, None)]);
}

/// The cloud was asked before something went there from here, or before a
/// later answer was heard: what it said then isn't so any more.
#[test]
fn an_answer_from_before_changes_nothing() {
    let s = setup();
    let one = s.saves("one");
    s.history.set_cloud_head(one).unwrap();
    let short = BranchId::new("00000000-0000-4000-a000-000000000001").unwrap();
    let theirs = s.theirs(&[one], "theirs");
    let now = [(BranchId::default(), String::new(), one), (short.clone(), "Short".to_owned(), theirs)];
    let late = |since: u64, branches: &[(BranchId, String, ObjectId)]| {
        assert!(!s.history.note_cloud(&says(since, branches, &[])).unwrap());
    };
    // It had no branch then.
    let asked = s.history.changes().unwrap();
    s.hears(&now, &[]);
    late(asked, &now[..1]);
    assert_eq!(s.history.newest_on(&short).unwrap(), Some(theirs));
    // Nor the name.
    s.history.name_version(one, Some("First")).unwrap();
    let asked = s.history.changes().unwrap();
    s.history.sent_name(one, Some("First")).unwrap();
    late(asked, &now);
    assert_eq!(s.history.names().unwrap()[&one], "First");
    // Nor what was pushed.
    let asked = s.history.changes().unwrap();
    let two = s.saves("two");
    s.history.set_cloud_head(two).unwrap();
    late(asked, &now);
    // The branch was still there.
    let asked = s.history.changes().unwrap();
    s.hears(&[(BranchId::default(), String::new(), two)], &[]);
    late(asked, &now);
    assert_eq!(s.names(), [("Main".to_owned(), true)]);
}

/// Somebody hears that a push got there only with the next look.
#[test]
fn what_the_cloud_has_of_this_branch_is_sent() {
    let s = setup();
    let (one, two) = (s.saves("one"), s.saves("two"));
    let main = |newest: ObjectId| [(BranchId::default(), String::new(), newest)];
    s.hears(&main(one), &[]);
    assert_eq!(s.history.cloud_head().unwrap(), Some(one));
    s.hears(&main(two), &[]);
    assert_eq!(s.history.unsent_made().unwrap(), (0, false));
    // One that is only there waits for a pull.
    s.hears(&main(s.theirs(&[two], "theirs")), &[]);
    assert_eq!(s.history.cloud_head().unwrap(), Some(two));
}

#[test]
fn a_removed_branch_comes_back_as_it_was() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    s.go(&short);
    let two = s.saves("short");
    s.go(&BranchId::default());
    s.history.remove_branch(&short).unwrap();
    let removed: Vec<_> = s.history.removed_branches().unwrap().into_iter().map(|(id, name, v)| (id, name, v.id)).collect();
    assert_eq!(removed, [(short.clone(), "Short".to_owned(), two)]);
    // Its name went to another meanwhile.
    s.history.make_branch("Short", one).unwrap();
    s.history.restore_branch(&short).unwrap();
    assert!(s.history.removed_branches().unwrap().is_empty());
    assert_eq!(s.history.newest_on(&short).unwrap(), Some(two));
    assert_eq!(s.names().into_iter().filter(|(name, _)| name == "Short 2").count(), 1);
    assert_eq!(s.history.restore_branch(&short).unwrap_err(), Error::NoBranch);
}

#[test]
fn what_was_made_before_the_project_was_shared_still_has_its_place() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    let main = s.saves("main");
    let root = s.history.start_shared(&me(), "Shared").unwrap();
    s.go(&short);
    let two = s.saves("short");
    // The branch parts where it was made, though the others' past starts
    // later.
    assert_eq!(s.common(root, two), [one]);
    assert_eq!(s.common(two, root), [one]);
    assert_eq!(s.common(two, main), [one]);
    assert!(s.common(root, s.theirs(&[], "theirs")).is_empty());
    // Nobody else can read that: they aren't of one history.
    assert_eq!(s.history.merge_base(root, two).unwrap(), None);
    // A merge that leaves that past here.
    let both = s.history.commit_merge(project("both"), [root], Some(two), Without::new(), &me(), "Merged Short").unwrap();
    let stage = s.history.stage().unwrap();
    fs::write(stage.dir().join("document"), "both").unwrap();
    stage.switch(&BranchId::default(), both, "Merged Short", serde_json::Value::Null).unwrap();
    s.history.finish(&mut Switch(s.profile.path().join("film.pmv"))).unwrap();
    assert_eq!((s.history.head().unwrap(), s.history.branch().unwrap().is_main()), (Some(both), true));
    let entries = s.history.entries(9).unwrap();
    assert_eq!((entries[0].version.id, &entries[0].parents[..]), (both, &[root, two][..]));
    assert_eq!(entries.len(), 5);
    // Merged again, only what is new since is.
    s.go(&short);
    let more = s.saves("more");
    assert_eq!(s.common(both, more), [two]);
}

#[test]
fn a_history_started_again_has_every_branch_go_on_from_it() {
    let s = setup();
    let one = s.saves("one");
    s.history.set_cloud_head(one).unwrap();
    let short = s.history.make_branch("Short", one).unwrap();
    s.go(&short);
    let two = s.saves("short");
    // From versions this Mac never saw, and a second time.
    let mut again = s.theirs(&[one], "theirs");
    for _ in 0..2 {
        again = s.history.restart_from(again, &me(), "Started again").unwrap();
        s.hears(&[(BranchId::default(), String::new(), again)], &[]);
        assert_eq!(s.common(two, again), [one]);
        assert_eq!(s.history.merge_base(two, again).unwrap(), None);
    }
    assert_eq!(s.history.newest_on(&BranchId::default()).unwrap(), Some(one));
}

#[test]
fn merging_a_branch_moves_only_the_one_it_goes_into() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    s.go(&short);
    let two = s.saves("short");
    s.go(&BranchId::default());
    // Also when Main hadn't moved: the merge is a version of its own.
    let both = s.history.commit_merge(project("short"), [one, two], None, Without::new(), &me(), "Merged Short").unwrap();
    let stage = s.history.stage().unwrap();
    fs::write(stage.dir().join("document"), "short").unwrap();
    stage.ready(both, None, "Merged Short", Brought::default(), serde_json::Value::Null).unwrap();
    s.history.finish(&mut Switch(s.profile.path().join("film.pmv"))).unwrap();
    assert_eq!((s.history.head().unwrap(), s.history.cloud_head().unwrap()), (Some(both), None));
    assert_eq!(s.history.newest_on(&short).unwrap(), Some(two));
    let entries = s.history.entries(9).unwrap();
    assert_eq!((entries[0].kind, &entries[0].parents[..], entries[0].branch.is_main()), (Kind::Merged, &[one, two][..], true));
    assert_eq!(entries.iter().find(|e| e.version.id == two).unwrap().branch, short);
}

/// A name goes to the cloud, which refuses one that hides something.
#[test]
fn a_name_shows_all_it_says() {
    let kept = ["Fable’s cut", "نامه\u{200c}ها", "👩‍👩‍👧 family", "❤️‍🔥", "🏴󠁧󠁢󠁥󠁮󠁧󠁿 cut", "क्\u{200d}ष", "葛\u{e0100}"];
    for name in kept {
        assert_eq!(label(name).as_deref(), Some(name));
    }
    assert_eq!(label(" Short\u{200b}\u{202e} \n cut\u{feff} ").as_deref(), Some("Short cut"));
    assert_eq!(label("\u{200b}\u{2800}\t"), None);
    // The cloud counts an emoji as two, and half of one shows nothing.
    assert_eq!(label(&"🎬".repeat(40)).unwrap().encode_utf16().count(), LABEL);
    assert_eq!(label(&format!("{}👩‍👧", "x".repeat(61))).unwrap(), format!("{}👩", "x".repeat(61)));
}

/// One of the random versions, and what it goes on from by all this Mac knows.
struct Any {
    id: ObjectId,
    all: BTreeSet<ObjectId>,
    /// By what it says to everyone.
    said: BTreeSet<ObjectId>,
    /// What it says it holds beside its parents.
    holds: BTreeSet<ObjectId>,
    /// What it says again: its parents say it only for a merge, and it has
    /// that without the merge too.
    again: BTreeSet<ObjectId>,
    /// By the parents alone.
    parents: BTreeSet<ObjectId>,
    /// But for what merges took in.
    unmerged: BTreeSet<ObjectId>,
}

/// Whatever became of them, two versions have in common the newest ones both
/// go on from, also those that aren't here.
#[test]
fn what_two_versions_have_in_common_is_every_newest_one() {
    let s = setup();
    let mut seed = 7_u64;
    let mut any = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % below
    };
    s.saves("one");
    let repo = s.history.existing().unwrap();
    let (mut several, mut away, mut again) = (0, 0, 0);
    for round in 0..20 {
        let mut made: Vec<Any> = vec![];
        for n in 0..14 {
            // Some never got to this Mac.
            if n > 0 && any(5) == 0 {
                let id = ObjectId::from_hex(format!("{:040x}", round * 100 + n + 1).as_bytes()).unwrap();
                let [all, said, parents, unmerged] = [(); 4].map(|()| BTreeSet::from([id]));
                made.push(Any { id, all, said, holds: [].into(), again: [].into(), parents, unmerged });
                continue;
            }
            let of = |id: ObjectId| made.iter().find(|one| one.id == id).unwrap();
            let mut parents = BTreeSet::new();
            if n > 0 {
                parents.extend((0..any(3)).map(|_| made[any(n)].id).filter(|id| repo.has(*id)));
            }
            let whole = (n > 0 && any(2) == 0).then(|| &made[any(n)]);
            let mut said: BTreeSet<_> = parents.iter().flat_map(|id| of(*id).said.clone()).collect();
            let mut all: BTreeSet<_> = parents.iter().flat_map(|id| of(*id).all.clone()).collect();
            all.extend(whole.iter().flat_map(|whole| whole.all.clone()));
            let (parents, text) = (Vec::from_iter(parents), format!("{round} {n}"));
            let by = |of: fn(&Any) -> &BTreeSet<ObjectId>| -> BTreeSet<_> {
                made.iter().filter(|one| parents.contains(&one.id)).flat_map(|one| of(one).clone()).collect()
            };
            let (by_parents, own) = (by(|one| &one.parents), by(|one| &one.unmerged));
            let (mut holds, mut anew) = (BTreeSet::new(), BTreeSet::new());
            let mut unmerged = parents.first().map_or(BTreeSet::new(), |id| of(*id).unmerged.clone());
            let id = match whole {
                // Only this Mac knows.
                Some(whole) if repo.has(whole.id) && any(3) == 0 => {
                    let id = s.theirs(&parents, &text);
                    s.stands_for(id, whole.id);
                    id
                }
                _ => {
                    holds.extend(whole.iter().flat_map(|whole| &whole.all - &said));
                    let only_said = &(&said - &by_parents) - &own;
                    anew.extend(whole.iter().flat_map(|whole| &whole.all & &only_said));
                    let whole = whole.map(|whole| whole.id);
                    s.history.commit_merge(project(&text), &parents, whole, Without::new(), &me(), "Merged").unwrap()
                }
            };
            if parents.len() < 2
                && let Some(whole) = Past::of(&repo).unwrap().whole(id).unwrap()
            {
                unmerged.extend(&of(whole).unmerged);
            }
            said.extend(holds.iter().copied().chain([id]));
            (all.insert(id), unmerged.insert(id));
            let parents = &by_parents | &[id].into();
            made.push(Any { id, all, said, holds, again: anew, parents, unmerged });
        }
        for one in made.iter().filter(|one| repo.has(one.id)) {
            let said = repo.holds(one.id).unwrap();
            again += one.again.len();
            assert_eq!((said.len(), BTreeSet::from_iter(said)), (one.holds.len() + one.again.len(), &one.holds | &one.again));
            for other in made.iter().filter(|other| repo.has(other.id)) {
                let both = &one.all & &other.all;
                let newest = both.iter().filter(|id| {
                    !made.iter().any(|later| later.id != **id && both.contains(&later.id) && later.all.contains(*id))
                });
                let (here, gone): (Vec<_>, Vec<_>) = newest.copied().partition(|id| repo.has(*id));
                several += usize::from(here.len() > 1);
                away += usize::from(!gone.is_empty());
                let took = [one, other].map(|side| {
                    let by = made.iter().filter(|by| side.all.contains(&by.id) && !both.contains(&by.id));
                    let by: Vec<_> = by.filter(|by| gone.iter().any(|id| by.holds.contains(id))).collect();
                    (BTreeSet::from_iter(by.iter().map(|by| by.id)), by.iter().all(|by| by.holds.is_subset(&both)))
                });
                let sides = [one.id, other.id].map(|version| s.history.side(version).unwrap());
                let common = s.history.common(&sides[0], &sides[1], With::Same).unwrap();
                assert_eq!((common.here, common.gone.is_some()), (here, !gone.is_empty()));
                for (known, (by, only)) in common.gone.into_iter().flatten().zip(took) {
                    assert!(!known.by.is_empty() && known.by.is_sorted_by_key(|(id, _)| {
                        made.iter().find(|one| one.id == *id).unwrap().all.len()
                    }));
                    assert_eq!((known.by.into_iter().map(|(id, _)| id).collect::<BTreeSet<_>>(), known.only), (by, only));
                }
                assert_eq!(s.history.holds(one.id, other.id).unwrap(), one.all.contains(&other.id));
            }
        }
    }
    assert!(several > 10 && away > 10 && again > 0, "{several} {away} {again}");
}

#[test]
fn a_version_never_stands_for_one_that_goes_on_from_it() {
    let s = setup();
    let one = s.saves("one");
    let two = s.saves("two");
    s.stands_for(one, two);
    s.stands_for(two, one);
    assert_eq!((s.history.holds(one, two).unwrap(), s.history.log(9).unwrap().len()), (false, 2));
    // What it stands for only ever grows.
    let root = s.theirs(&[], "root");
    s.stands_for(root, two);
    s.stands_for(root, one);
    s.stands_for(root, s.theirs(&[], "another"));
    assert!(s.history.holds(root, two).unwrap());
}

/// The cloud takes no version larger than this.
#[test]
fn a_version_that_holds_very_many_says_the_newest() {
    let s = setup();
    s.saves("one");
    let repo = s.history.existing().unwrap();
    let away: Vec<_> = (1..=25_000).map(|n| ObjectId::from_hex(format!("{n:040x}").as_bytes()).unwrap()).collect();
    let tree = repo.version(s.saves("two")).unwrap().tree;
    let old = repo.commit(tree, &[], &me(), "Started again", &away, &[]).unwrap();
    let new = s.history.restart_from(old, &me(), "Started again").unwrap();
    let holds = repo.holds(new).unwrap();
    assert_eq!((holds.len(), holds[0], &holds[1..]), (20_000, old, &away[..19_999]));
    assert!(holds.len() * 41 + 1_000 < 1024 * 1024);
    assert_eq!(repo.version(new).unwrap().message, "Started again");
}

/// A save that says more of the newest version takes its place, unless
/// something was made from it.
#[test]
fn a_version_another_branch_has_is_never_replaced() {
    let s = setup();
    let one = s.saves("one");
    let short = s.history.make_branch("Short", one).unwrap();
    s.go(&short);
    let two = s.saves("short");
    let again = |text: &str| {
        let on = s.history.head().unwrap();
        s.history.make(on, project(text), &me(), SAVED, None, None, true).unwrap().id()
    };
    let more = again("short, said better");
    assert!(!s.history.holds(more, two).unwrap());
    // Main took it in.
    let both = s.history.commit_merge(project("both"), [one, more], None, Without::new(), &me(), "Merged Short").unwrap();
    s.go(&BranchId::default());
    let stage = s.history.stage().unwrap();
    fs::write(stage.dir().join("document"), "both").unwrap();
    stage.ready(both, None, "Merged Short", Brought::default(), serde_json::Value::Null).unwrap();
    s.history.finish(&mut Switch(s.profile.path().join("film.pmv"))).unwrap();
    s.go(&short);
    assert!(s.history.holds(again("short, once more"), more).unwrap());
}

/// A version says which merges it is without, for everybody: what those took
/// in then comes with the branch again, and with nothing else.
#[test]
fn an_undone_merge_took_nothing_in() {
    let s = setup();
    let root = s.saves("one");
    let repo = s.history.existing().unwrap();
    let short = s.theirs(&[root], "short");
    let more = s.theirs(&[short], "more");
    let merge = |parents: &[ObjectId], without: Without| {
        s.history.commit_merge(project("some"), parents, None, without, &me(), "Merged Short").unwrap()
    };
    let common = |one, other, with| {
        let [one, other] = [one, other].map(|version| s.history.side(version).unwrap());
        let common = s.history.common(&one, &other, with).unwrap();
        (common.here, Vec::from_iter(common.without.into_keys()))
    };
    let merged = merge(&[root, short], Without::new());
    let undone = merge(&[merged], [(merged, vec![])].into());
    // The branch has all of it for Main again, also what it made since.
    for theirs in [short, more] {
        assert_eq!(common(undone, theirs, With::Branch), (vec![root], vec![]));
    }
    // Main on another Mac loses it with the next pull, whoever pulls.
    let elsewhere = s.theirs(&[merged], "elsewhere");
    assert_eq!(common(undone, elsewhere, With::Same), (vec![merged], vec![merged]));
    assert_eq!(common(elsewhere, undone, With::Same), (vec![merged], vec![merged]));
    // A branch made while it was there keeps it, and doesn't bring it back.
    assert_eq!(common(elsewhere, undone, With::Branch).1, Vec::<ObjectId>::new());
    assert_eq!(common(undone, elsewhere, With::Branch), (vec![merged], vec![merged]));
    // Merged again, it is there, also for who had only heard of the undoing.
    let again = merge(&[undone, more], Without::new());
    let after = s.history.commit_merge(project("after"), [undone], None, [(merged, vec![])].into(), &me(), SAVED).unwrap();
    assert_eq!(common(again, more, With::Branch).0, [more]);
    for (one, other) in [(again, after), (after, again)] {
        assert_eq!(common(one, other, With::Same), (vec![undone], vec![]));
    }
    // Redone in one and merged again in the other, both have it, but not from
    // what is newest in both.
    let redone = s.history.commit_merge(project("some"), [undone], Some(merged), Without::new(), &me(), SAVED).unwrap();
    for (one, other) in [(redone, again), (again, redone)] {
        let (here, without) = common(one, other, With::Branch);
        assert_eq!((BTreeSet::from_iter(here), without), ([merged, undone].into(), vec![]));
    }
    // Bringing in the undone one takes it out of neither.
    for with in [With::Same, With::Branch] {
        assert_eq!(common(redone, undone, with), (vec![undone], vec![]));
    }
    // The second one undone too, it is as after the first.
    let twice = merge(&[again], [(merged, vec![]), (again, vec![])].into());
    assert_eq!(common(twice, more, With::Branch), (vec![root], vec![]));
    // Where others see neither the merge nor the branch before it, it says
    // what that took in, and once redone that it has it.
    let start = s.history.restart_from(merged, &me(), "Started again").unwrap();
    assert_eq!(common(start, short, With::Branch).0, [short]);
    let undone = s.history.commit_merge(project("one"), [start], None, [(merged, vec![])].into(), &me(), SAVED).unwrap();
    assert_eq!(repo.without(undone).unwrap(), [[merged, short]]);
    assert_eq!(common(undone, more, With::Branch), (vec![root], vec![]));
    let start = s.history.restart_from(undone, &me(), "Started again").unwrap();
    let holds = repo.holds(start).unwrap();
    assert!(!holds.contains(&merged) && !holds.contains(&short) && holds.contains(&root), "{holds:?}");
    let redone = s.history.commit_merge(project("some"), [start], Some(merged), Without::new(), &me(), SAVED).unwrap();
    assert_eq!(BTreeSet::from_iter(repo.holds(redone).unwrap()), [merged, short].into());
    assert_eq!(repo.version(undone).unwrap().message, SAVED);
}
