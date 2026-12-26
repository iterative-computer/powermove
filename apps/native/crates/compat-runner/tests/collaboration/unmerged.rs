//! Undoing a merge means it isn't merged: the branch is offered again with all
//! it has, and what both changed is asked again, on every Mac.
use super::{interrupted::{Hand, STEPS, What, run}, parted::three, undone::{Then, after}, *};
use pm_cloud_client::shared::Mac as _;
use pm_kernel::project_merge::Choice;

impl Desk {
    /// Merges `from` into `into`, keeping `keep` of what both changed: how much
    /// that was, and `None` where there was nothing to merge.
    fn keeps(&self, from: &str, into: &str, keep: Choice) -> Option<usize> {
        let (mut answers, mut asked) = (Answers::default(), 0);
        for _ in 0..5 {
            match self.merge(from, into, &answers) {
                Pulled::Ask(ask) => match &ask.question {
                    Question::Conflicts(conflicts) => {
                        asked += conflicts.project.len();
                        answers.project.extend(conflicts.project.iter().map(|one| (one.id.clone(), keep.clone())));
                    }
                    _ => _ = answers.replies.insert(ask.id, Reply::Yes),
                },
                Pulled::Done(_) => return Some(asked),
                Pulled::Nothing => return None,
            }
        }
        panic!("asked again and again")
    }
    fn undoes(&self) {
        assert!(self.undo_label().is_some_and(|label| label.starts_with("Merged ")), "{:?}", self.undo_label());
        self.does(HistoryCall::Undo);
    }
    fn catches(&self) -> [String; 3] {
        self.state();
        self.catches_up();
        self.called_now()
    }
}
/// Ada's Short changed "a" and "b", and her Main "a": both are pushed, and she
/// is on Main.
fn parted() -> Pair {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.sets("a", "Short's");
    p.two.sets("b", "Short's");
    p.two.push();
    p.two.switch("Main");
    p.two.sets("a", "Main's");
    p.two.push();
    p.one.state();
    p.one.pull();
    p
}
const BEFORE: [&str; 3] = ["Main's", "b", "c"];

#[test]
fn an_undone_merge_can_be_merged_again_and_chosen_better() {
    for pushed in [false, true] {
        for then in [Then::Nothing, Then::Save, Then::Quit] {
            // From the branch itself, Main opens with the merge.
            for from_main in [true, false] {
                let case = format!("pushed {pushed}, {then:?}, from Main {from_main}");
                let mut p = parted();
                if !from_main {
                    p.two.switch("Short");
                }
                assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(1), "{case}");
                assert_eq!(p.two.called_now(), ["Main's", "Short's", "c"], "{case}");
                if pushed {
                    p.two.push();
                }
                p.two.undoes();
                assert_eq!(p.two.called_now(), BEFORE, "{case}");
                p.two = after(then, &p.ada, p.two);
                assert_eq!(p.two.keeps("Short", "Main", Choice::Theirs), Some(1), "{case}");
                assert_eq!(p.two.called_now(), ["Short's", "Short's", "c"], "{case}");
                assert_eq!(p.two.keeps("Short", "Main", Choice::Theirs), None, "{case}");
                // The second one undone too.
                p.two.undoes();
                p.two.here.mac.save().unwrap();
                assert_eq!(p.two.called_now(), BEFORE, "{case}");
                assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(1), "{case}");
                assert_eq!(p.two.called_now(), ["Main's", "Short's", "c"], "{case}");
                p.two.push();
                assert_eq!(p.one.catches(), ["Main's", "Short's", "c"], "{case}");
                assert_eq!(p.one.keeps("Short", "Main", Choice::Ours), None, "{case}");
                same(&p.one, &p.two);
            }
        }
    }
}

/// Nothing changed in the project by it, nor by undoing it.
#[test]
fn a_merge_that_kept_all_of_main_can_be_undone_and_chosen_better() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.sets("a", "Short's");
    p.two.push();
    p.two.switch("Main");
    p.two.sets("a", "Main's");
    p.two.push();
    assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(1));
    p.two.push();
    p.two.undoes();
    assert_eq!(p.two.state().ahead, 0, "it isn't saved yet");
    p.two.here.mac.save().unwrap();
    assert_eq!(p.two.state().ahead, 1);
    p.two.push();
    p.one.catches();
    for desk in [&p.one, &p.two] {
        assert_eq!(desk.keeps("Short", "Main", Choice::Theirs), Some(1));
        assert_eq!(desk.called_now(), ["Short's", "b", "c"]);
    }
}

#[test]
fn an_undone_merge_that_was_pushed_can_be_merged_on_every_mac() {
    for who in ["the one who undid it", "another", "one that never had it", "both at once"] {
        let p = parted();
        p.two.keeps("Short", "Main", Choice::Ours);
        p.two.push();
        assert_eq!(p.one.catches(), ["Main's", "Short's", "c"]);
        p.two.undoes();
        p.two.push();
        assert_eq!(p.one.catches(), BEFORE, "the others see it");
        assert_eq!((p.one.state().ahead, p.two.state().ahead), (0, 0));
        let new = parted::fresh(&p.world, &p.sam, &p.one);
        new.1.state();
        let (first, other) = match who {
            "another" => (&p.one, &p.two),
            "one that never had it" => (&new.1, &p.one),
            _ => (&p.two, &p.one),
        };
        assert_eq!(first.keeps("Short", "Main", Choice::Theirs), Some(1), "{who}");
        assert_eq!(first.called_now(), ["Short's", "Short's", "c"], "{who}");
        if who == "both at once" {
            assert_eq!(other.keeps("Short", "Main", Choice::Theirs), Some(1));
            other.sets("c", "More");
        }
        first.push();
        let wanted = ["Short's", "Short's", if who == "both at once" { "More" } else { "c" }];
        assert_eq!(other.catches(), wanted, "{who}");
        assert_eq!(other.keeps("Short", "Main", Choice::Ours), None, "{who}");
        assert_eq!(first.keeps("Short", "Main", Choice::Ours), None, "{who}");
    }
}

#[test]
fn edits_after_an_undone_merge_stay_and_only_true_clashes_are_asked_about() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.sets("a", "Short's");
    p.two.sets("b", "Short's");
    p.two.switch("Main");
    assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(0));
    p.two.push();
    p.two.undoes();
    p.two.sets("b", "Later");
    p.two.sets("c", "Later");
    p.two.push();
    assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(1));
    assert_eq!(p.two.called_now(), ["Short's", "Later", "Later"]);
    p.two.push();
    assert_eq!(p.one.catches(), ["Short's", "Later", "Later"]);
}

/// Also once it took in Main, which had the merge then, or has it undone.
#[test]
fn a_branch_that_went_on_brings_its_old_and_its_new_work() {
    for took_main in [None, Some("with the merge"), Some("with it undone")] {
        let p = parted();
        p.two.keeps("Short", "Main", Choice::Ours);
        p.two.push();
        let short = |desk: &Desk| {
            desk.switch("Short");
            if took_main.is_some() {
                desk.keeps("Main", "Short", Choice::Theirs).unwrap();
            }
            desk.sets("c", "New");
            desk.push();
            desk.switch("Main");
        };
        if took_main == Some("with the merge") {
            p.one.catches();
            short(&p.one);
        }
        p.two.undoes();
        p.two.push();
        if took_main != Some("with the merge") {
            p.one.catches();
            short(&p.one);
        }
        p.two.state();
        p.two.switch("Short");
        p.two.catches_up();
        p.two.switch("Main");
        assert_eq!(p.two.called_now(), BEFORE);
        assert!(p.two.keeps("Short", "Main", Choice::Theirs).is_some(), "{took_main:?}");
        let a = if took_main.is_some() { "Main's" } else { "Short's" };
        assert_eq!(p.two.called_now(), [a, "Short's", "New"], "{took_main:?}");
        p.two.push();
        assert_eq!(p.one.catches(), [a, "Short's", "New"], "{took_main:?}");
        assert_eq!(p.one.keeps("Short", "Main", Choice::Ours), None, "{took_main:?}");
    }
}

#[test]
fn a_redone_merge_is_merged_and_not_offered_twice() {
    // How far the undo got.
    for undone in ["", "saved", "pushed"] {
        for merge_pushed in [false, true] {
            let p = parted();
            p.two.keeps("Short", "Main", Choice::Ours);
            if merge_pushed {
                p.two.push();
            }
            p.two.undoes();
            match undone {
                "saved" => _ = p.two.here.mac.save().unwrap(),
                "pushed" => _ = p.two.push_as(None, |_| None),
                _ => {}
            }
            if undone == "pushed" {
                assert_eq!(p.one.catches(), BEFORE);
            }
            p.two.does(HistoryCall::Redo);
            assert_eq!(p.two.called_now(), ["Main's", "Short's", "c"]);
            assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), None, "{undone}, {merge_pushed}");
            p.two.try_push(&Answers::default(), None);
            assert_eq!(p.one.catches(), ["Main's", "Short's", "c"]);
            assert_eq!(p.one.keeps("Short", "Main", Choice::Ours), None, "{undone}, {merge_pushed}");
            // And undone once more it isn't.
            p.two.undoes();
            assert_eq!(p.two.keeps("Short", "Main", Choice::Theirs), Some(1), "{undone}, {merge_pushed}");
        }
    }
}

/// What others did on Main meanwhile comes, and the merge doesn't come back
/// with it.
#[test]
fn a_pull_after_an_undone_merge_leaves_it_undone() {
    let p = parted();
    p.two.keeps("Short", "Main", Choice::Ours);
    p.two.push();
    p.one.catches();
    p.one.sets("c", "Sam's");
    p.one.push();
    p.two.undoes();
    assert_eq!(p.two.catches(), ["Main's", "b", "Sam's"]);
    p.two.push();
    assert_eq!(p.one.catches(), ["Main's", "b", "Sam's"]);
    for desk in [&p.one, &p.two] {
        assert_eq!(desk.keeps("Short", "Main", Choice::Theirs), Some(1));
        assert_eq!(desk.called_now(), ["Short's", "Short's", "Sam's"]);
    }
}

/// Undone while a pull is under way, whatever that has done by then.
#[test]
fn a_merge_undone_in_the_middle_of_a_pull_is_undone_after_it() {
    let mut p = parted();
    let mut was = "c".to_owned();
    for at in 1..STEPS {
        p.two.keeps("Short", "Main", Choice::Ours).unwrap();
        let sams = format!("Sam's {at}");
        p.one.sets("c", &sams);
        p.one.push();
        let undoes = move |hand: &Hand| names(&hand.project())["c"] == was && {
            hand.undoes();
            true
        };
        let ran = run(&mut p.two, What::Edit, at, None, undoes, |shared| shared.pull(Pull { answers: &Answers::default() }));
        let step = format!("at {at}, {}", ran.at());
        let done = ran.done.unwrap().unwrap();
        assert!(matches!(done, Pulled::Done(_)), "{done:?} {step}");
        if !ran.edited {
            // The pull was there first.
            assert!(at > 3, "{step}");
            return;
        }
        assert_eq!(p.two.called_now(), ["Main's", "b", &sams], "{step}");
        was = sams;
    }
    panic!("more steps than that");
}

/// Somebody who merges more of the branch meanwhile wants it there.
#[test]
fn what_another_mac_merged_since_stays_merged() {
    let p = parted();
    p.two.keeps("Short", "Main", Choice::Ours);
    p.two.push();
    p.one.catches();
    p.one.switch("Short");
    p.one.sets("c", "New");
    p.one.push();
    p.one.keeps("Short", "Main", Choice::Ours);
    p.one.push();
    p.two.undoes();
    p.two.here.mac.save().unwrap();
    assert_eq!(p.two.catches(), ["Main's", "Short's", "New"]);
    assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), None);
    p.two.push();
    assert_eq!(p.one.catches(), ["Main's", "Short's", "New"]);
}

/// Another branch that has the merge keeps it, and doesn't bring it back.
#[test]
fn an_undone_merge_is_undone_where_it_was_undone_only() {
    let p = parted();
    p.two.keeps("Short", "Main", Choice::Ours);
    let merged = p.two.history().head().unwrap();
    p.two.undoes();
    p.two.sets("c", "Main's");
    let long = p.two.shared(|shared| shared.make_branch("Long", merged)).unwrap();
    p.two.shared(|shared| shared.switch(&long)).unwrap();
    assert_eq!(p.two.called_now(), ["Main's", "Short's", "c"]);
    assert_eq!(p.two.keeps("Main", "Long", Choice::Ours), Some(0));
    assert_eq!(p.two.called_now(), ["Main's", "Short's", "Main's"], "Main takes nothing out of it");
    assert_eq!(p.two.keeps("Short", "Long", Choice::Ours), None);
    p.two.switch("Main");
    assert_eq!(p.two.keeps("Short", "Main", Choice::Ours), Some(1));
}

#[test]
fn an_undone_merge_is_known_after_the_project_is_shared_or_started_again() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.sets("b", "Short's");
    one.switch("Main");
    one.sets("a", "Main's");
    one.keeps("Short", "Main", Choice::Ours);
    one.undoes();
    one.here.mac.save().unwrap();
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.switch("Short");
    // It has what both changed settled, until Main goes on.
    let mut answers = Answers::default();
    while let Pulled::Ask(ask) = one.try_pull(&answers) {
        let Question::Conflicts(conflicts) = ask.question else { panic!("{ask:?}") };
        answers.project.extend(conflicts.project.into_iter().map(|one| (one.id, Choice::Ours)));
    }
    one.push();
    one.switch("Main");
    one.sets("a", "Main's own");
    one.push();
    for again in [false, true] {
        if again {
            // That takes the branches away, and this Mac can put them back.
            one.starts_again();
            one.shared(|shared| shared.restore_branch(&shared.removed_branches()?[0])).unwrap();
        }
        let (_mac, other) = parted::fresh(&world, &sam, &one);
        other.state();
        assert_eq!(other.called_now(), ["Main's own", "b", "c"], "started again: {again}");
        if !again {
            assert_eq!(other.keeps("Short", "Main", Choice::Theirs), Some(1));
            assert_eq!(other.called_now(), ["Short's", "Short's", "c"]);
        }
        assert_eq!(one.keeps("Short", "Main", Choice::Theirs), Some(1), "started again: {again}");
        assert_eq!(one.called_now(), ["Short's", "Short's", "c"]);
        one.undoes();
    }
    // Redone after that, everyone has it.
    one.does(HistoryCall::Redo);
    one.push();
    let (_mac, other) = parted::fresh(&world, &sam, &one);
    assert_eq!(other.called_now(), ["Short's", "Short's", "c"]);
}

/// A pull that was undone on the branch is asked about again, and stays undone
/// there.
#[test]
fn what_a_pull_undid_inside_the_branch_stays_as_it_is() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.push();
    p.one.state();
    p.one.switch("Short");
    p.one.sets("a", "Sam's");
    p.one.push();
    p.two.pull();
    p.two.does(HistoryCall::Undo);
    p.two.sets("b", "Ada's");
    for _ in 0..2 {
        assert_eq!(p.two.merges("Short", "Main").len(), 1);
        assert_eq!(p.two.called_now(), ["Sam's", "Ada's", "c"]);
        p.two.undoes();
        assert_eq!(p.two.called_now(), ["a", "b", "c"]);
        p.two.switch("Short");
        assert_eq!((p.two.called_now(), p.two.state().behind.count()), (["a", "Ada's", "c"].map(String::from), 1));
    }
    // An undone pull below an undone merge comes again, without the merge.
    p.two.switch("Main");
    p.one.switch("Main");
    p.one.sets("c", "Sam's");
    p.one.push();
    p.two.pull();
    p.two.merges("Short", "Main");
    p.two.undoes();
    p.two.does(HistoryCall::Undo);
    assert_eq!((p.two.called_now(), p.two.state().behind.count()), (["a", "b", "c"].map(String::from), 1));
    p.two.pull();
    assert_eq!(p.two.called_now(), ["a", "b", "Sam's"]);
    p.two.merges("Short", "Main");
    assert_eq!(p.two.called_now(), ["Sam's", "Ada's", "Sam's"]);
}

/// Everyone else has the project from when it was merged only, and nothing of
/// what it was before. Undone, the branch is offered again with all it has: on
/// another Mac, which can't tell what the two had in common, it is asked about.
#[test]
fn a_merge_from_before_the_project_was_shared_can_be_undone() {
    // Who merges it again, and whether something else was changed as it was
    // undone.
    for (then, sams, changed) in [(Then::Quit, true, false), (Then::Nothing, false, false), (Then::Save, false, true)] {
        let case = format!("{then:?}, Sam {sams}, changed {changed}");
        let world = World::start();
        let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
        let ada = MacAt::new(&world, &world.person("Ada", None));
        let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
        one.branch_off("Short");
        one.sets("a", "Short's");
        one.sets("b", "Short's");
        one.switch("Main");
        one.sets("a", "Main's");
        assert_eq!(one.keeps("Short", "Main", Choice::Ours), Some(1), "{case}");
        one.push_as(Some(&sam.1.workspace), |_| None);
        one.switch("Short");
        // It takes in what the cloud has of Main, its answer for "a" too.
        one.catches_up();
        one.push();
        one.switch("Main");
        one.share_with(&sam, &ada);
        let two = ada.join("film");
        assert_eq!(two.called_now(), ["Main's", "Short's", "c"], "{case}");

        one.undoes();
        let c = if changed { "Later" } else { "c" };
        if changed {
            one.sets("c", c);
        }
        let one = after(then, &sam, one);
        assert_eq!(one.called_now(), ["Main's", "b", c], "{case}");
        one.here.mac.save().unwrap();
        assert_eq!(one.state().ahead, 1, "{case}");
        one.push();
        assert_eq!((one.state().ahead, one.state().behind.count()), (0, 0), "{case}");
        assert_eq!(two.catches(), ["Main's", "b", c], "{case}");
        same(&one, &two);

        for desk in [&one, &two] {
            let history = desk.history();
            let [main, short] = ["Main", "Short"].map(|name| history.newest_on(&desk.called(name)).unwrap().unwrap());
            let from = history.parted(&history.side(main).unwrap(), &history.side(short).unwrap()).unwrap().unwrap();
            assert_ne!(history.files(from).unwrap(), history.files(short).unwrap(), "{case}: it brings something");
        }
        let (first, other) = if sams { (&one, &two) } else { (&two, &one) };
        let asked = match (sams, changed) {
            (true, _) => 0,
            (false, false) => 1,
            (false, true) => 2,
        };
        assert_eq!(first.keeps("Short", "Main", Choice::Theirs), Some(asked), "{case}");
        let short = ["Main's", "Short's", "c"];
        assert_eq!(first.called_now(), short, "{case}");
        first.push();
        assert_eq!(other.catches(), short, "{case}");
        for desk in [first, other] {
            assert_eq!(desk.keeps("Short", "Main", Choice::Ours), None, "{case}");
        }
        same(&one, &two);
    }
}
