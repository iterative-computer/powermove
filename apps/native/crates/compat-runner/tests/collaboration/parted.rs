//! Branches that came apart and meet again: after a history that was started
//! again, after merges both ways, and after a pull that was undone. Nothing
//! that was taken back returns, and nothing that was kept goes.
use super::{
    interrupted::{What, run},
    *,
};
use pm_cloud_client::shared::{Asked, Conflicts, Mac as _};
use pm_ext_history::ObjectId;
use pm_kernel::project_merge::Choice;
use pm_project_history::BranchId;

impl Desk {
    pub(super) fn called_now(&self) -> [String; 3] {
        let names = names(&self.project());
        ["a", "b", "c"].map(|id| names[id].clone())
    }
    /// Pulls, if there is anything.
    pub(super) fn catches_up(&self) {
        let done = self.try_pull(&Answers::default());
        assert!(matches!(done, Pulled::Done(_) | Pulled::Nothing), "{done:?}");
    }
    /// Merges `from` into `into`, agreeing to what is asked first, and says
    /// what that was.
    pub(super) fn merges(&self, from: &str, into: &str) -> Vec<Question> {
        let (mut answers, mut asked) = (Answers::default(), vec![]);
        for _ in 0..4 {
            match self.merge(from, into, &answers) {
                Pulled::Ask(ask) => {
                    answers.replies.insert(ask.id, Reply::Yes);
                    asked.push(ask.question);
                }
                _ => return asked,
            }
        }
        panic!("asked again and again: {asked:?}")
    }
    /// Has everyone's history start again from what is open.
    pub(super) fn starts_again(&self) {
        self.catches_up();
        self.try_push(&Answers::default(), None);
        self.state();
        self.shared(|shared| shared.start_again(&[])).unwrap();
        self.state();
    }
}
pub(super) fn three() -> [Value; 3] {
    ["a", "b", "c"].map(|id| layer(id, None))
}

#[test]
fn work_that_was_not_sent_is_on_every_branch_made_from_it_after_a_restart() {
    let p = pair("film", &three(), |_| {});
    p.two.sets("a", "Not sent");
    p.two.branch_off("Short");
    p.two.sets("b", "Short's");
    p.two.switch("Main");
    p.one.sets("c", "Sam's");
    p.one.starts_again();
    p.two.pull();
    assert_eq!(p.two.called_now(), ["Not sent", "b", "Sam's"]);
    p.two.switch("Short");
    p.two.catches_up();
    assert_eq!(p.two.called_now(), ["Not sent", "Short's", "Sam's"]);
    // And the one goes into the other with nothing asked.
    assert!(p.two.merges("Short", "Main").is_empty());
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.called_now(), ["Not sent", "Short's", "Sam's"]);
}

#[test]
fn a_branch_from_before_two_restarts_still_has_its_place() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.sets("b", "Short's");
    p.two.switch("Main");
    p.one.sets("a", "Once");
    p.one.starts_again();
    p.two.pull();
    p.one.sets("c", "Twice");
    p.one.starts_again();
    p.two.pull();
    assert!(p.two.merges("Short", "Main").is_empty());
    assert_eq!(p.two.called_now(), ["Once", "Short's", "Twice"]);
}

#[test]
fn what_was_merged_before_the_project_was_shared_is_not_merged_again() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.switch("Main");
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.merges("Short", "Main");
    assert_eq!(one.called_now(), ["Short's", "b", "c"]);
    // Main goes back to what it had.
    one.sets("a", "a");
    one.push();
    one.switch("Short");
    one.catches_up();
    one.sets("b", "More");
    one.push();
    assert!(one.merges("Short", "Main").is_empty());
    assert_eq!(one.called_now(), ["a", "More", "c"]);
}

/// Each merges the other's branch at once, and one then takes back what it
/// brought or had.
#[test]
fn what_was_taken_back_after_merges_both_ways_stays_so() {
    for (layer, main) in [("a", true), ("b", true), ("a", false), ("b", false)] {
        let p = pair("film", &three(), |_| {});
        p.two.branch_off("Short");
        p.two.push();
        p.one.sets("a", "Main's");
        p.one.push();
        p.two.sets("b", "Short's");
        p.two.push();
        p.two.switch("Main");
        p.two.pull();
        p.one.state();
        // Neither has the other's merge.
        p.one.merges("Short", "Main");
        p.two.merges("Main", "Short");
        let back = if main { &p.one } else { &p.two };
        back.sets(layer, layer);
        p.one.push();
        p.two.push();
        p.one.state();
        p.two.state();
        if main {
            assert!(p.one.merges("Short", "Main").is_empty());
        } else {
            p.two.switch("Main");
            p.two.pull();
            assert!(p.two.merges("Main", "Short").is_empty());
        }
        let mut wanted = ["Main's", "Short's", "c"];
        wanted[usize::from(layer == "b")] = layer;
        assert_eq!(back.called_now(), wanted, "{layer} taken back on Main: {main}");
    }
}

#[test]
fn merging_a_branch_with_an_undone_pull_takes_nothing_of_the_others() {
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
    p.two.switch("Main");
    p.one.merges("Short", "Main");
    p.one.push();
    p.two.pull();
    p.two.merges("Short", "Main");
    assert_eq!(p.two.called_now(), ["Sam's", "Ada's", "c"]);
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.called_now(), ["Sam's", "Ada's", "c"]);
}

/// A version somebody brought back on a branch says before a merge what of
/// the others' it takes along.
#[test]
fn merging_a_restored_version_asks_before_it_takes_out_others_work() {
    let p = pair("film", &three(), |_| {});
    p.one.sets("a", "Sam's");
    p.one.push();
    let before = p.two.history().head().unwrap().unwrap();
    p.two.pull();
    p.two.branch_off("Short");
    undone::restore(&p.two, before);
    p.two.sets("b", "Ada's");
    let asked = p.two.merges("Short", "Main");
    let [Question::MergeTakesOut { branch, into, out }] = &asked[..] else { panic!("{asked:?}") };
    assert_eq!((&**branch, &**into, &out.names[..], &out.by[..]), ("Short", "Main", &["Sam's".to_owned()][..], &["Sam".to_owned()][..]));
    assert_eq!(p.two.called_now(), ["a", "Ada's", "c"]);
    // It was said once, and is what they wanted.
    p.two.switch("Short");
    p.two.sets("c", "More");
    assert!(p.two.merges("Short", "Main").is_empty());
}

/// What is undone where a branch is made is undone there too: it takes
/// nothing out of what it is merged into.
#[test]
fn a_branch_made_with_a_pull_undone_brings_it_along_when_merged() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Long");
    p.two.switch("Main");
    p.one.sets("a", "Sam's");
    p.one.push();
    p.two.pull();
    p.two.does(HistoryCall::Undo);
    p.two.branch_off("Short");
    p.two.sets("b", "Ada's");
    assert_eq!(p.two.called_now(), ["a", "Ada's", "c"]);
    // One that never had it is told.
    let asked = p.two.merges("Short", "Long");
    let [Question::Undone { branch, into, changes: 1, by }] = &asked[..] else { panic!("{asked:?}") };
    assert_eq!((&**branch, &**into, &by[..]), ("Short", "Long", &["Sam".to_owned()][..]));
    assert_eq!(p.two.called_now(), ["Sam's", "Ada's", "c"]);
    // Taken back for good there, it stays so.
    p.two.sets("a", "a");
    p.two.switch("Short");
    p.two.sets("c", "More");
    assert!(p.two.merges("Short", "Long").is_empty());
    assert_eq!(p.two.called_now(), ["a", "Ada's", "More"]);
}

/// A branch can start at any version in the history: what was undone in that
/// one is undone on the branch, whatever is open.
#[test]
fn a_branch_made_from_an_old_version_starts_with_what_was_undone_in_it() {
    let p = pair("film", &three(), |_| {});
    let two = &p.two;
    two.branch_off("Short");
    two.push();
    p.one.state();
    p.one.switch("Short");
    p.one.sets("a", "Sam's");
    p.one.push();
    two.pull();
    let whole = two.history().head().unwrap().unwrap();
    two.does(HistoryCall::Undo);
    two.sets("b", "Ada's");
    two.here.mac.save().unwrap();
    let undone = two.history().head().unwrap().unwrap();
    two.does(HistoryCall::Undo);
    two.does(HistoryCall::Redo);
    two.pull();
    two.switch("Main");
    p.one.merges("Short", "Main");
    p.one.push();
    two.pull();
    for (name, from, now) in [("From the undo", undone, ["a", "Ada's", "c"]), ("From the pull", whole, ["Sam's", "b", "c"])] {
        let id = two.shared(|shared| shared.make_branch(name, Some(from))).unwrap();
        two.shared(|shared| shared.switch(&id)).unwrap();
        assert_eq!(two.called_now(), now, "{name}");
        two.merges(name, "Main");
        if two.branch() != "Main" {
            // It had nothing for Main.
            two.switch("Main");
        }
        assert_eq!(two.called_now(), ["Sam's", "Ada's", "c"], "{name}");
    }
    two.push();
    p.one.pull();
    assert_eq!(p.one.called_now(), ["Sam's", "Ada's", "c"]);
}

/// The same of a version somebody brought back.
#[test]
fn a_branch_made_from_a_restored_version_asks_before_it_takes_out_others_work() {
    let p = pair("film", &three(), |_| {});
    let two = &p.two;
    p.one.sets("a", "Sam's");
    p.one.push();
    let before = two.history().head().unwrap().unwrap();
    two.pull();
    two.branch_off("Short");
    undone::restore(two, before);
    two.here.mac.save().unwrap();
    let restored = two.history().head().unwrap().unwrap();
    two.does(HistoryCall::Undo);
    two.sets("b", "Ada's");
    two.switch("Main");
    let id = two.shared(|shared| shared.make_branch("Old", Some(restored))).unwrap();
    two.shared(|shared| shared.switch(&id)).unwrap();
    assert_eq!(two.called_now(), ["a", "b", "c"]);
    let asked = two.merges("Old", "Main");
    let [Question::MergeTakesOut { branch, out, .. }] = &asked[..] else { panic!("{asked:?}") };
    assert_eq!((&**branch, &out.names[..]), ("Old", &["Sam's".to_owned()][..]));
}

/// A branch only one Mac has that took in all of Main can go to the others.
#[test]
fn a_branch_from_before_the_project_was_shared_can_be_pushed_after_a_merge() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.switch("Main");
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.sets("b", "Main's");
    one.push();
    one.merges("Main", "Short");
    one.catches_up();
    one.push();
    assert_eq!((one.called_now(), one.state().ahead, one.state().behind.count()), (["Short's", "Main's", "c"].map(str::to_owned), 0, 0));
}

/// Ada takes back what Sam merged from Ada's branch, and hears of it only
/// after the history was started again, once or twice.
#[test]
fn what_was_taken_back_on_a_branch_stays_so_when_main_with_it_was_started_again() {
    for times in 1..=2 {
        let p = pair("film", &three(), |_| {});
        p.two.branch_off("Short");
        p.two.sets("a", "Short's");
        p.two.push();
        p.two.sets("a", "a");
        p.one.state();
        p.one.merges("Short", "Main");
        for _ in 0..times {
            p.one.sets("b", &format!("Main's {times}"));
            p.one.starts_again();
        }
        p.two.catches_up();
        assert_eq!(p.two.called_now(), ["a", &format!("Main's {times}"), "c"], "started again {times} times");
        p.two.push();
        p.two.merges("Short", "Main");
        assert_eq!(p.two.called_now()[0], "a");
    }
}

/// A branch that is sent anew after a restart says what it had before to
/// whoever still has it from then.
#[test]
fn a_branch_sent_again_after_a_restart_keeps_what_was_taken_back_on_it() {
    let p = pair("film", &three(), |_| {});
    p.two.branch_off("Short");
    p.two.sets("a", "Short's");
    p.two.push();
    p.one.state();
    p.one.switch("Short");
    p.one.sets("b", "Sam's");
    p.one.switch("Main");
    p.one.starts_again();
    p.two.sets("a", "a");
    p.two.catches_up();
    p.two.push();
    p.one.state();
    p.one.switch("Short");
    p.one.catches_up();
    assert_eq!(p.one.called_now(), ["a", "Sam's", "c"]);
}

/// Another Mac of Sam's, which has only what is shared.
pub(super) fn fresh(world: &World, sam: &MacAt, one: &Desk) -> (MacAt, Desk) {
    let other = MacAt::new(world, &sam.1);
    let desk = other.fill(other.cloud().project(&one.link()).unwrap());
    desk.state();
    (other, desk)
}

/// Main and a branch both went on from work that was never shared: a Mac
/// without it still doesn't bring back what Main took back of it.
#[test]
fn another_mac_knows_that_two_branches_have_the_same_unshared_work() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.switch("Main");
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.sets("c", "Main's");
    one.merges("Short", "Main");
    one.sets("a", "a");
    // It joins the others before Main says what it took in.
    one.switch("Short");
    one.catches_up();
    one.sets("b", "More");
    one.push();
    one.switch("Main");
    one.push();
    let (_mac, other) = fresh(&world, &sam, &one);
    for desk in [&other, &one] {
        assert!(desk.merges("Short", "Main").is_empty());
        assert_eq!(desk.called_now(), ["a", "More", "Main's"]);
    }
}

/// Where it can't tell what the two had in common, it asks.
#[test]
fn another_mac_asks_about_what_only_the_unshared_work_would_tell() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let one = sam.open(&sam.file("film.pmv", &project("film", &three())));
    one.branch_off("Short");
    one.sets("a", "Short's");
    one.sets("b", "Short's");
    one.here.mac.save().unwrap();
    one.branch_off("Third");
    one.sets("c", "Third's");
    one.switch("Main");
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.merges("Third", "Main");
    one.sets("a", "a");
    one.push();
    one.switch("Short");
    one.sets("b", "More");
    one.catches_up();
    one.push();
    one.switch("Main");
    let (_mac, other) = fresh(&world, &sam, &one);
    let Pulled::Ask(asked) = other.merge("Short", "Main", &Answers::default()) else { panic!("it picked") };
    let Question::Conflicts(conflicts) = asked.question else { panic!("{asked:?}") };
    let mut answers = Answers::default();
    let about = |id: &str| conflicts.project.iter().find(|conflict| conflict.file.ends_with(&format!("/{id}.json")));
    assert_eq!((conflicts.project.len(), about("a")), (2, None), "both had it, and Main took it back");
    answers.project.insert(about("b").unwrap().id.clone(), Choice::Theirs);
    answers.project.insert(about("c").unwrap().id.clone(), Choice::Ours);
    assert!(matches!(other.merge("Short", "Main", &answers), Pulled::Done(_)));
    // The one that has it all knows.
    assert!(one.merges("Short", "Main").is_empty());
    for desk in [&other, &one] {
        assert_eq!(desk.called_now(), ["a", "More", "Third's"]);
    }
}

// ── Whatever people do ──────────────────────────────────────────────────────

const LAYERS: usize = 24;
/// What became of each layer's name: as it was, changed, or taken back. Each
/// is changed once and taken back once at most, so whoever has both sides of
/// anything has the greater.
type Facts = [u8; LAYERS];

/// A branch on a Mac.
#[derive(Clone, Debug)]
struct Place {
    now: Facts,
    /// With the pull that was undone there.
    pulled: Option<Facts>,
}
impl Place {
    fn at(now: Facts) -> Self {
        Self { now, pulled: None }
    }
    fn all(&self) -> Facts {
        self.pulled.map_or(self.now, |pulled| both(self.now, pulled))
    }
}
fn both(one: Facts, other: Facts) -> Facts {
    std::array::from_fn(|n| one[n].max(other[n]))
}
struct Dice(u64);
impl Dice {
    fn below(&mut self, most: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % most
    }
    fn of<T: Clone>(&mut self, all: &[T]) -> Option<T> {
        (!all.is_empty()).then(|| all[self.below(all.len())].clone())
    }
}

/// What everyone should have, beside what they do.
struct Told {
    macs: Vec<(Desk, BTreeMap<BranchId, Place>)>,
    /// Where each of them opens.
    homes: Vec<MacAt>,
    /// Versions there were since everyone started, on each Mac.
    versions: Vec<BTreeMap<ObjectId, Place>>,
    cloud: BTreeMap<BranchId, Facts>,
    /// What everyone started from, last.
    root: Facts,
    /// How often a Mac couldn't tell.
    asked: usize,
    done: Vec<String>,
}
impl Drop for Told {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("It was after\n{}", self.done.join("\n"));
        }
    }
}
impl Told {
    fn on(&self, mac: usize) -> BranchId {
        self.macs[mac].0.history().branch().unwrap()
    }
    fn place(&mut self, mac: usize) -> &mut Place {
        let on = self.on(mac);
        self.macs[mac].1.get_mut(&on).unwrap()
    }
    /// What a branch comes to as this Mac knows it.
    fn newest(&self, mac: usize, branch: &BranchId) -> Place {
        self.macs[mac].1.get(branch).cloned().unwrap_or_else(|| Place::at(self.cloud[branch]))
    }
    fn look(&mut self, mac: usize) -> Vec<BranchId> {
        let (desk, places) = &mut self.macs[mac];
        desk.state();
        let there: Vec<_> = desk.history().branches().unwrap().into_iter().map(|b| b.id).collect();
        places.retain(|id, _| there.contains(id));
        there
    }
    fn check(&mut self, mac: usize) {
        let (now, wanted) = (names(&self.macs[mac].0.project()), self.place(mac).now);
        for (n, fact) in wanted.iter().enumerate() {
            let name = if *fact == 1 { format!("Changed {n}") } else { format!("l{n}") };
            assert_eq!(now[&format!("l{n}")], name, "layer {n} is {fact}, on Mac {mac}");
        }
    }
    fn says(&mut self, mac: usize, what: impl std::fmt::Display) {
        let on = self.on(mac).to_string();
        self.done.push(format!("Mac {mac} on {}: {what}", &on[..4]));
    }
    /// Saved, for it to be a version whatever comes next.
    fn sets(&self, mac: usize, layer: usize, to: String) {
        let desk = &self.macs[mac].0;
        desk.sets(&format!("l{layer}"), &to);
        desk.here.mac.save().unwrap();
    }
    /// Notes what the newest version has.
    fn notes(&mut self, mac: usize) {
        self.macs[mac].0.here.mac.save().unwrap();
        let (head, place) = (self.macs[mac].0.history().head().unwrap().unwrap(), self.place(mac).clone());
        self.versions[mac].insert(head, place);
    }
    /// Makes a branch and goes there.
    fn branches(&mut self, mac: usize, name: &str, from: Option<ObjectId>) -> BranchId {
        let place = match from {
            Some(from) => self.versions[mac][&from].clone(),
            None => self.place(mac).clone(),
        };
        self.says(mac, format!("makes a branch from {from:?}"));
        let desk = &self.macs[mac].0;
        let id = desk.shared(|shared| shared.make_branch(name, from)).unwrap();
        desk.shared(|shared| shared.switch(&id)).unwrap();
        self.macs[mac].1.insert(id.clone(), place);
        self.check(mac);
        id
    }
    /// Takes `branch` away for everyone and puts it back. The app quits at
    /// one step of each, if it has as many.
    fn removes(&mut self, mac: usize, branch: &BranchId, steps: [usize; 2]) {
        self.macs[mac].0.here.mac.save().unwrap();
        let history = self.macs[mac].0.history();
        let was = history.branches().unwrap().into_iter().find(|b| b.id == *branch).unwrap();
        let own = was.cloud.is_none_or(|cloud| !history.holds(cloud, was.newest.id).unwrap());
        for (at, putting_back) in steps.into_iter().zip([false, true]) {
            let (desk, places) = &mut self.macs[mac];
            let gone = |desk: &Desk| desk.shared(|shared| shared.removed_branches()).unwrap().into_iter().find(|b| b.id == *branch);
            let (file, removed) = (desk.file(), gone(desk));
            if putting_back && removed.is_none() {
                break;
            }
            if putting_back && !own {
                // It is back as the others have it.
                places.remove(branch);
            }
            let ran = run(desk, What::Quit, at, None, |_| false, |shared| match &removed {
                Some(removed) if putting_back => shared.restore_branch(removed),
                _ => shared.remove_branch(branch),
            });
            let (quit, step) = (ran.happened, ran.at().to_owned());
            if quit {
                let (desk, places) = self.macs.remove(mac);
                drop(desk);
                self.macs.insert(mac, (self.homes[mac].open(&file), places));
            } else {
                ran.done.unwrap().unwrap();
            }
            self.macs[mac].0.state();
            let what = if putting_back { "puts back" } else { "takes away" };
            self.says(mac, format!("{what} {}, quits: {quit} at {step}", &branch.to_string()[..4]));
        }
        let desk = &self.macs[mac].0;
        if !desk.history().branches().unwrap().iter().any(|b| b.id == *branch) {
            desk.shared(|shared| {
                let removed = shared.removed_branches()?;
                shared.restore_branch(removed.iter().find(|b| b.id == *branch).unwrap())
            })
            .unwrap();
        }
        self.check(mac);
    }
    fn pull(&mut self, mac: usize) -> bool {
        let on = self.on(mac);
        let from = self.cloud.get(&on).copied().unwrap_or(self.root);
        let (mut answers, ours) = (Answers::default(), self.place(mac).all());
        let done = loop {
            match self.macs[mac].0.try_pull(&answers) {
                Pulled::Ask(Asked { question: Question::Conflicts(conflicts), .. }) => {
                    self.answers(mac, &conflicts, [ours, from], &mut answers);
                }
                done => break done,
            }
        };
        self.says(mac, format!("pulls {}", if matches!(done, Pulled::Nothing) { "nothing" } else { "" }));
        assert!(matches!(done, Pulled::Done(_) | Pulled::Nothing), "{done:?}");
        let place = self.place(mac);
        *place = Place::at(both(place.all(), from));
        self.check(mac);
        matches!(done, Pulled::Done(_))
    }
    /// As whoever knows what became of each would.
    fn answers(&mut self, mac: usize, asked: &Conflicts, [ours, theirs]: [Facts; 2], answers: &mut Answers) {
        assert!(!asked.project.is_empty());
        for conflict in &asked.project {
            let layer = conflict.file.rsplit_once("/l").and_then(|(_, layer)| layer.strip_suffix(".json")?.parse::<usize>().ok());
            let layer = layer.unwrap_or_else(|| panic!("{conflict:?}"));
            let choice = if ours[layer] < theirs[layer] { Choice::Theirs } else { Choice::Ours };
            assert!(answers.project.insert(conflict.id.clone(), choice).is_none(), "asked twice");
        }
        self.asked += 1;
        self.says(mac, format!("is asked about {} layers", asked.project.len()));
    }
    fn push(&mut self, mac: usize) {
        for _ in 0..2 {
            let done = self.macs[mac].0.try_push(&Answers::default(), None);
            self.says(mac, format!("pushes: {}", match &done {
                Pushed::PullFirst => "has to pull first",
                Pushed::Nothing => "nothing",
                _ => "done",
            }));
            if matches!(done, Pushed::PullFirst) {
                self.pull(mac);
                continue;
            }
            assert!(matches!(done, Pushed::Done(_) | Pushed::Nothing), "{done:?}");
            let (on, place) = (self.on(mac), self.place(mac).clone());
            assert!(place.pulled.is_none());
            self.cloud.insert(on, place.now);
            return;
        }
        panic!("it can't be pushed");
    }
    fn go(&mut self, mac: usize, to: &BranchId) {
        if self.on(mac) == *to {
            return;
        }
        let there = self.newest(mac, to);
        self.says(mac, format!("goes to {}", &to.to_string()[..4]));
        let done = self.macs[mac].0.shared(|shared| shared.switch(to)).unwrap();
        assert!(matches!(done, Pulled::Done(_)), "{done:?}");
        self.macs[mac].1.insert(to.clone(), there);
        self.check(mac);
    }
    /// Whether there was anything to merge.
    fn merge(&mut self, mac: usize, from: &BranchId, into: &BranchId) -> bool {
        let (source, target) = (self.newest(mac, from), self.newest(mac, into));
        self.says(mac, format!("merges {} into {}", &from.to_string()[..4], &into.to_string()[..4]));
        let mut answers = Answers::default();
        let done = loop {
            match self.macs[mac].0.shared(|shared| shared.merge(from, into, &answers)).unwrap() {
                Pulled::Ask(Asked { id, question: Question::Undone { .. } }) => {
                    assert!(source.pulled.is_some() && answers.replies.insert(id, Reply::Yes).is_none());
                }
                Pulled::Ask(Asked { question: Question::Conflicts(conflicts), .. }) => {
                    self.answers(mac, &conflicts, [target.now, source.all()], &mut answers);
                }
                done => break done,
            }
        };
        let now = both(target.now, source.all());
        let merged = matches!(done, Pulled::Done(_));
        match done {
            Pulled::Done(_) => _ = self.macs[mac].1.insert(into.clone(), Place { now, ..target }),
            Pulled::Nothing => assert_eq!(now, target.now),
            other => panic!("{other:?}"),
        }
        self.check(mac);
        merged
    }
    /// Undoes the merge just made there, which was `before` it: at once, or
    /// once others could have it, and maybe redoes it.
    fn unmerges(&mut self, mac: usize, before: Place, [pushed, sends, redoes]: [bool; 3]) {
        if pushed {
            self.push(mac);
        }
        let label = self.macs[mac].0.undo_label();
        if !label.is_some_and(|label| label.starts_with("Merged ")) {
            // It had to pull first.
            return;
        }
        self.says(mac, format!("undoes the merge, pushed: {pushed}"));
        self.macs[mac].0.does(HistoryCall::Undo);
        let merged = std::mem::replace(self.place(mac), before);
        self.check(mac);
        if pushed || sends {
            self.push(mac);
        }
        let label = self.macs[mac].0.undo_label();
        if redoes && !label.is_some_and(|label| label.starts_with("Pulled ")) {
            self.says(mac, "redoes it");
            self.macs[mac].0.does(HistoryCall::Redo);
            *self.place(mac) = merged;
            self.check(mac);
        }
    }
}

/// Three Macs of two people change names, take changes back, make branches,
/// merge them either way, push, pull, undo pulls, undo and redo merges, and
/// start the history again.
/// Branches are taken away and put back, begin at old versions, and are at one
/// version with others. After each step the project is what it should be, and
/// in the end a Mac that has only what was sent brings all of it together:
/// everything that was kept and nothing that was taken back.
fn whatever_people_do(seed: u64) {
    let layers: Vec<_> = (0..LAYERS).map(|n| layer(&format!("l{n}"), None)).collect();
    let Pair { world, sam, ada, one, two, .. } = pair("film", &layers, |_| {});
    let sams = MacAt::new(&world, &sam.1);
    let three = sams.fill(sams.cloud().project(&one.link()).unwrap());
    let main = BranchId::default();
    let macs = [one, two, three].map(|desk| (desk, BTreeMap::from([(main.clone(), Place::at([0; LAYERS]))])));
    let mut told = Told { macs: macs.into(), homes: vec![sam, ada, sams], versions: vec![BTreeMap::new(); 3], cloud: BTreeMap::from([(main.clone(), [0; LAYERS])]), root: [0; LAYERS], asked: 0, done: vec![format!("seed {seed}")] };
    let (mut dice, mut unused, mut made) = (Dice(seed), 0, 0);
    for step in 0..44 {
        // Only the project's owner can start it again.
        let what = match step {
            26 => 20,
            _ => [dice.below(20), 21 + dice.below(3)][usize::from(dice.below(5) == 0)],
        };
        let mac = if what == 20 { 0 } else { dice.below(3) };
        let there = told.look(mac);
        match what {
            // Early, for the rest to have something to merge.
            _ if made < 3 && step == 3 + made * 6 => {
                made += 1;
                told.branches(mac, &format!("Branch {made}"), None);
            }
            0..5 if unused < LAYERS => {
                told.says(mac, format!("changes {unused}"));
                told.sets(mac, unused, format!("Changed {unused}"));
                told.place(mac).now[unused] = 1;
                unused += 1;
            }
            5..8 => {
                let place = told.place(mac).clone();
                let changed: Vec<_> = (0..LAYERS).filter(|n| place.now[*n] == 1 && place.all()[*n] == 1).collect();
                let Some(n) = dice.of(&changed) else { continue };
                told.says(mac, format!("takes {n} back"));
                told.sets(mac, n, format!("l{n}"));
                told.place(mac).now[n] = 2;
            }
            8..10 => told.push(mac),
            10 => _ = told.pull(mac),
            11..13 => {
                let before = told.place(mac).clone();
                let was = names(&told.macs[mac].0.project());
                if told.pull(mac) && names(&told.macs[mac].0.project()) != was {
                    told.says(mac, "undoes it");
                    told.macs[mac].0.does(HistoryCall::Undo);
                    let place = told.place(mac);
                    *place = Place { now: before.now, pulled: Some(place.now) };
                }
            }
            13..15 => {
                let to = dice.of(&there).unwrap();
                told.go(mac, &to);
            }
            15..20 => {
                let (from, into) = (dice.of(&there).unwrap(), dice.of(&there).unwrap());
                let before = told.newest(mac, &into);
                if from != into && before.pulled.is_none() && told.merge(mac, &from, &into) && dice.below(2) == 0 {
                    told.unmerges(mac, before, [0; 3].map(|_| dice.below(2) == 0));
                }
            }
            20 => {
                told.go(mac, &main);
                told.push(mac);
                told.look(mac);
                told.says(mac, "starts it again");
                told.macs[mac].0.shared(|shared| shared.start_again(&[])).unwrap();
                told.root = told.place(mac).now;
                told.cloud = BTreeMap::from([(main.clone(), told.root)]);
                told.versions.iter_mut().for_each(BTreeMap::clear);
            }
            // What is undone where a branch is made can be redone there after
            // a look at the branch.
            21 if unused < LAYERS && made < 6 => {
                made += 1;
                told.says(mac, format!("changes {unused} and undoes it"));
                told.macs[mac].0.sets(&format!("l{unused}"), &format!("Changed {unused}"));
                told.macs[mac].0.does(HistoryCall::Undo);
                let on = told.on(mac);
                let other = told.branches(mac, &format!("Branch {made}"), None);
                for _ in 0..dice.below(3) {
                    told.go(mac, &on);
                    told.go(mac, &other);
                }
                told.go(mac, &on);
                told.says(mac, "redoes it");
                told.macs[mac].0.does(HistoryCall::Redo);
                told.macs[mac].0.here.mac.save().unwrap();
                told.place(mac).now[unused] = 1;
                unused += 1;
            }
            22 if made < 6 => {
                let old: Vec<_> = told.versions[mac].keys().copied().collect();
                let Some(from) = dice.of(&old) else { continue };
                made += 1;
                told.branches(mac, &format!("Branch {made}"), Some(from));
            }
            23 => {
                let on = told.on(mac);
                let mut others = told.macs[mac].0.history().branches().unwrap();
                // A guest takes away only what they made.
                others.retain(|b| b.id != on && !b.id.is_main() && (mac != 1 || b.made_by.as_deref() == Some("Ada")));
                let others: Vec<_> = others.into_iter().map(|b| b.id).collect();
                let Some(branch) = dice.of(&others) else { continue };
                told.removes(mac, &branch, [1 + dice.below(9), 1 + dice.below(9)]);
            }
            _ => continue,
        }
        told.check(mac);
        if dice.below(2) == 0 {
            told.notes(mac);
        }
    }
    // Everyone sends all they have.
    for mac in 0..3 {
        for branch in told.look(mac) {
            told.go(mac, &branch);
            told.pull(mac);
            told.push(mac);
        }
        told.go(mac, &main);
    }
    let all = told.cloud.values().fold([0; LAYERS], |all, facts| both(all, *facts));
    let new = MacAt::new(&world, &told.homes[0].1);
    let desk = new.fill(new.cloud().project(&told.macs[0].0.link()).unwrap());
    told.macs.push((desk, BTreeMap::from([(main.clone(), Place::at(told.cloud[&main]))])));
    for branch in told.look(3).into_iter().filter(|branch| *branch != main) {
        told.merge(3, &branch, &main);
    }
    told.push(3);
    for mac in 0..4 {
        told.look(mac);
        told.pull(mac);
        assert_eq!(told.place(mac).now, all);
        same(&told.macs[0].0, &told.macs[mac].0);
    }
    println!("seed {seed}: {} times a Mac couldn't tell", told.asked);
}
#[test]
fn nothing_taken_back_returns_and_nothing_kept_goes_whatever_people_do() {
    let seeds = std::env::var("PM_COLLAB_SEEDS").ok();
    let seeds = seeds.map(|seeds| seeds.split_once("..").map(|(from, to)| from.parse().unwrap()..to.parse().unwrap()).unwrap());
    seeds.unwrap_or(1..3).for_each(whatever_people_do);
}
