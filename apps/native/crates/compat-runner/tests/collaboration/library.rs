//! One person's Library on their Macs, kept the same through the real server.
use super::*;
use pm_cloud_client::{
    Failed, Moved, Reply as Answer, Request, Transport,
    library::{self, Kept, Question, Standing, Synced, ThisMac, Turned},
    wire::{Sha1, sync::ExtensionTree},
};
use pm_compat_runner::library_mac::{OwnLibrary, Running, put_back};
use pm_ext_history::{Choice, History};
use std::{ops::Deref, panic::AssertUnwindSafe, sync::atomic::AtomicBool, time::Duration};

type Answers = library::Answers;

/// The app at one Mac, as its Library sees it.
#[derive(Default)]
pub struct Own {
    /// The Mac's own, beside the person's.
    key: Arc<Pretend>,
    /// The app quits at the step this many from now; 0: it doesn't.
    quits: AtomicUsize,
    /// Someone plays.
    busy: AtomicBool,
    loaded: AtomicUsize,
}
impl Own {
    fn step(&self) {
        let left = |n: usize| n.checked_sub(1);
        if self.quits.fetch_update(Ordering::Relaxed, Ordering::Relaxed, left) == Ok(1) {
            panic!("the app quits here");
        }
    }
}
/// The app's calls, which it may quit before or after.
pub struct Line(pub AccountTransport, pub Arc<Own>);
impl Transport for Line {
    fn send(&self, request: Request, watch: &mut dyn FnMut(Moved) -> bool) -> Result<Answer, Failed> {
        self.1.step();
        let answer = self.0.send(request, watch);
        self.1.step();
        answer
    }
}
struct Window(Arc<Own>);
impl Running for Window {
    fn quiet(&self) -> bool {
        self.0.step();
        !self.0.busy.load(Ordering::Relaxed)
    }
    fn removed(&self, _: &str, _: Option<&str>) {
        self.0.step();
    }
    fn changed(&self) {
        self.0.loaded.fetch_add(1, Ordering::Relaxed);
        self.0.step();
    }
}
/// Runs as long as the Library is used.
pub struct Open(OwnLibrary, Arc<App>);
impl Deref for Open {
    type Target = OwnLibrary;
    fn deref(&self) -> &OwnLibrary {
        &self.0
    }
}

impl MacAt {
    pub fn this_mac(&self) -> Arc<ThisMac> {
        Arc::new(ThisMac::new(&self.profile(), &self.1.account.id, self.5.key.clone()))
    }
    pub fn own(&self) -> Open {
        let app = self.app();
        let own = OwnLibrary {
            cloud: self.cloud(),
            account: self.1.account.clone(),
            key: self.3.clone(),
            mac: self.this_mac(),
            profile: self.profile(),
            kernel: app.actor.handle(),
            app: Arc::new(Window(self.5.clone())),
            transfer: Transfer::default(),
            still: Duration::ZERO,
        };
        Open(own, app)
    }
    /// Another Mac of the same person's, approved at this one.
    fn another(&self, world: &World) -> MacAt {
        let mac = MacAt::blank(world, &self.1);
        let asked = mac.person(&mac.cloud()).add("Laptop").unwrap();
        let approve = Action::ApproveMac {
            key: asked.id.clone(),
            fingerprint: asked.fingerprint,
        };
        let cloud = self.cloud();
        let yes = self.person(&cloud).yes(&approve, "approve it").unwrap();
        cloud.approve_mac(&asked.id, yes).unwrap();
        mac
    }
    /// Turns it on, and says what was asked.
    fn turn_on(&self) -> Question {
        let on = |answers: &Answers| self.own().with(By::Person, |library| library.turn_on(answers)).unwrap();
        let Turned::Ask(asked) = on(&Answers::default()) else { panic!("on, and nobody asked") };
        let yes = Answers { yes: [asked.id].into(), ..Answers::default() };
        assert!(matches!(on(&yes), Turned::On));
        asked.question
    }
    fn sync_with(&self, answers: &Answers) -> Synced {
        self.own().with(By::Person, |library| library.sync(answers)).unwrap()
    }
    fn sync(&self) -> Synced {
        self.sync_with(&Answers::default())
    }
    /// Syncs with nothing left to do.
    fn synced(&self) -> Synced {
        let synced = self.sync();
        assert!(synced.settled(), "{synced:?}");
        synced
    }
    fn change(&self, id: &str, text: &str) {
        fs::write(self.profile().join("extensions").join(id).join("index.js"), text).unwrap();
    }
    fn deletes(&self, id: &str) {
        fs::remove_dir_all(self.profile().join("extensions").join(id)).unwrap();
    }
    /// Every file of the Library.
    fn all(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (id, folder) in pm_ext_history::folders(&[self.profile().join("extensions")]) {
            for (name, file) in pm_ext_history::read_folder(&folder).unwrap() {
                out.insert(format!("{id}/{name}"), String::from_utf8(file.data).unwrap());
            }
        }
        out
    }
    /// Whether any version kept here of `id` has `text`.
    fn remembers(&self, id: &str, text: &str) -> bool {
        let (history, key) = (History::new(&self.profile()), format!("local~{id}"));
        history.log(&key, 1000).unwrap().into_iter().any(|version| {
            let files = history.files(&key, version.tree).unwrap();
            files.values().any(|file| String::from_utf8_lossy(&file.data).contains(text))
        })
    }
}
fn ids<'a>(of: impl IntoIterator<Item = &'a ExtensionId>) -> Vec<&'a str> {
    of.into_iter().map(ExtensionId::as_str).collect()
}
/// Sam's Mac and a second one Sam approved, neither in step yet.
fn macs() -> (World, MacAt, MacAt) {
    let world = World::start();
    let desk = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let laptop = desk.another(&world);
    (world, desk, laptop)
}
const TWO: &str = "// one\n\n\n\n// two\n";

#[test]
fn two_libraries_become_one_and_neither_loses_anything() {
    let (world, desk, laptop) = macs();
    for id in ["beam", "glow", "rig"] {
        desk.extension(id, &[("index.js", "// the desk's")]);
    }
    laptop.extension("beam", &[("index.js", "// the laptop's")]);
    laptop.extension("rig", &[("index.js", "// the desk's")]);
    laptop.extension("diary", &[("index.js", "// notes")]);
    // Nothing goes by itself before someone said so.
    assert_eq!(desk.sync().standing, Standing::Off);
    assert!(desk.cloud().library().unwrap().extensions.is_empty());

    let asked = desk.turn_on();
    assert!(matches!(asked, Question::TurnOn { ref macs, extensions: 0, .. } if macs.is_empty()), "{asked:?}");
    assert_eq!(ids(&desk.synced().sent), ["beam", "glow", "rig"]);
    assert_eq!(laptop.sync().standing, Standing::Elsewhere);
    let asked = laptop.turn_on();
    assert!(matches!(asked, Question::TurnOn { ref macs, extensions: 3, .. } if macs == &["Mac"]), "{asked:?}");

    let first = laptop.sync();
    assert_eq!((ids(&first.arrived), ids(&first.sent)), (vec!["glow"], vec!["diary"]));
    let [asked] = &first.asks[..] else { panic!("{first:?}") };
    let Question::Conflicts(clashed) = &asked.question else { panic!("{asked:?}") };
    let [(extension, files)] = &clashed[..] else { panic!("{clashed:?}") };
    assert_eq!((extension.id.as_str(), &*files[0].path), ("beam", "index.js"));
    assert_eq!(laptop.library("beam", "index.js"), "// the laptop's");
    // The person takes the desk's: their own stays in its history.
    let mut answers = Answers::default();
    answers.extensions.insert(files[0].id.clone(), Choice::Theirs);
    let settled = laptop.sync_with(&answers);
    assert!(settled.settled(), "{settled:?}");
    assert!(laptop.remembers("beam", "the laptop's"));
    assert_eq!(ids(&desk.synced().arrived), ["diary"]);
    assert_eq!(desk.all(), laptop.all());

    // A new Mac has nothing, and gets all of it.
    let new = laptop.another(&world);
    new.turn_on();
    new.synced();
    assert_eq!(new.all(), desk.all());
    // Nothing goes round and round.
    for mac in [&desk, &laptop, &new] {
        let again = mac.synced();
        assert!(again.sent.is_empty() && again.arrived.is_empty(), "{again:?}");
    }
}

#[test]
fn what_two_macs_change_while_offline_merges_or_is_asked_about() {
    let (_world, desk, laptop) = macs();
    desk.extension("glow", &[("index.js", TWO)]);
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    desk.change("glow", "// one, better\n\n\n\n// two\n");
    laptop.change("glow", "// one\n\n\n\n// two, better\n");
    desk.synced();
    laptop.synced();
    desk.synced();
    for mac in [&desk, &laptop] {
        assert_eq!(mac.library("glow", "index.js"), "// one, better\n\n\n\n// two, better\n");
    }

    // The same line on both: nothing moves until someone chose.
    desk.change("glow", "// the desk's\n");
    laptop.change("glow", "// the laptop's\n");
    desk.synced();
    let waiting = laptop.sync();
    let [asked] = &waiting.asks[..] else { panic!("{waiting:?}") };
    let Question::Conflicts(clashed) = &asked.question else { panic!("{asked:?}") };
    assert_eq!(laptop.library("glow", "index.js"), "// the laptop's\n");
    assert!(desk.synced().arrived.is_empty());
    // An agent may choose.
    let args = json!({ "extensions": { &clashed[0].1[0].id: "ours" } });
    let agent = |args: &Value| laptop.own().with(By::Agent, |library| Ok(pm_compat_runner::shared_tools::library(library, args))).unwrap().unwrap();
    assert_eq!(agent(&json!({}))["status"], "conflicts");
    assert_eq!(agent(&args)["status"], "synced");
    desk.synced();
    assert_eq!(desk.library("glow", "index.js"), "// the laptop's\n");
    assert!(desk.remembers("glow", "the desk's"));

    // Not while someone plays.
    desk.change("glow", "// later\n");
    desk.synced();
    laptop.5.busy.store(true, Ordering::Relaxed);
    assert!(laptop.sync().later);
    assert_eq!(laptop.library("glow", "index.js"), "// the laptop's\n");
    laptop.5.busy.store(false, Ordering::Relaxed);
    laptop.synced();
    assert_eq!(laptop.library("glow", "index.js"), "// later\n");
    // Nor what is still being written.
    laptop.change("glow", "// half a li");
    let mut library = laptop.own();
    library.0.still = Duration::from_secs(60);
    let synced = library.with(By::Person, |library| library.sync(&Answers::default())).unwrap();
    assert!(synced.later && synced.sent.is_empty(), "{synced:?}");
}

#[test]
fn one_removed_goes_everywhere_unless_it_was_changed_meanwhile() {
    let (_world, desk, laptop) = macs();
    for id in ["beam", "glow", "rig"] {
        desk.extension(id, &[("index.js", TWO)]);
    }
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    desk.deletes("glow");
    desk.deletes("rig");
    laptop.change("rig", "// still needed\n");
    desk.synced();
    let there = laptop.sync();
    assert_eq!((ids(&there.removed), ids(&there.sent)), (vec!["glow"], vec!["rig"]));
    assert!(!laptop.profile().join("extensions/glow").exists());
    // In the archive, as when it is deleted by hand.
    let archive = fs::read_dir(laptop.profile().join("extensions/.archive")).unwrap();
    let kept: Vec<_> = archive.map(|found| found.unwrap().path().join("index.js")).filter(|file| file.exists()).collect();
    assert!(kept.iter().any(|file| fs::read_to_string(file).unwrap() == TWO), "{kept:?}");
    desk.synced();
    assert_eq!(desk.library("rig", "index.js"), "// still needed\n");

    // Told of until it is back, and putting it back is for every Mac.
    let told = laptop.synced();
    assert_eq!((ids(told.gone.keys()), told.gone.values().next().unwrap().store), (vec!["glow"], false));
    assert!(desk.synced().gone.is_empty());
    put_back(&laptop.profile(), "glow").unwrap();
    assert!(laptop.synced().gone.is_empty());
    desk.synced();
    assert_eq!((desk.library("glow", "index.js"), laptop.library("glow", "index.js")), (TWO.into(), TWO.into()));
    desk.deletes("glow");
    desk.synced();
    laptop.synced();

    // One made anew under the name of one removed.
    laptop.extension("glow", &[("index.js", "// another\n")]);
    laptop.synced();
    desk.synced();
    assert_eq!(desk.library("glow", "index.js"), "// another\n");

    // Called something else from now on.
    let extensions = desk.profile().join("extensions");
    fs::rename(extensions.join("beam"), extensions.join("ray")).unwrap();
    desk.extension("ray", &[]);
    desk.synced();
    laptop.synced();
    assert!(!laptop.profile().join("extensions/beam").exists());
    assert_eq!(laptop.library("ray", "index.js"), TWO);
    assert_eq!(desk.all(), laptop.all());

    // A Library that can't be read is no removal of all of it.
    fs::rename(&extensions, desk.profile().join("away")).unwrap();
    assert!(desk.own().with(By::Person, |library| library.sync(&Answers::default())).is_err());
    fs::rename(desk.profile().join("away"), &extensions).unwrap();
    desk.synced();
    laptop.synced();
    assert_eq!(desk.all(), laptop.all());
}

#[test]
fn a_plan_that_ends_stops_it_and_loses_nothing() {
    let (world, desk, laptop) = macs();
    for id in ["beam", "glow"] {
        desk.extension(id, &[("index.js", TWO)]);
    }
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    let plan = |plan: Option<&str>| {
        let person = &desk.1;
        world.does("plan", json!({ "workspaceId": person.workspace, "person": person.account.id, "plan": plan }));
    };
    plan(None);
    desk.change("glow", "// one, better\n\n\n\n// two\n");
    laptop.change("glow", "// one\n\n\n\n// two, better\n");
    laptop.deletes("beam");
    let before = desk.cloud().library().unwrap().extensions;
    for mac in [&desk, &laptop] {
        let (had, synced) = (mac.all(), mac.sync());
        assert_eq!(synced.standing, Standing::Paused);
        assert!(synced.sent.is_empty() && synced.arrived.is_empty() && synced.removed.is_empty());
        assert_eq!(mac.all(), had);
    }
    assert_eq!(desk.cloud().library().unwrap().extensions, before);
    plan(Some("aero"));
    for mac in [&desk, &laptop, &desk] {
        mac.synced();
    }
    assert_eq!(desk.library("glow", "index.js"), "// one, better\n\n\n\n// two, better\n");
    assert!(!desk.profile().join("extensions/beam").exists());
    assert_eq!(desk.all(), laptop.all());

    // Stopped by the person: each Mac keeps what it has, and removes nothing
    // when it is turned on again.
    desk.own().with(By::Person, |library| library.turn_off()).unwrap();
    assert_eq!(laptop.sync().standing, Standing::Off);
    desk.deletes("glow");
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    assert_eq!(desk.all(), laptop.all());
    assert!(desk.all().contains_key("glow/index.js"));
}

#[test]
fn a_secret_stays_on_its_mac() {
    let (_world, desk, laptop) = macs();
    let secret = format!("const key = 'sk_live_{}';\n", "a1B2".repeat(6));
    desk.extension("glow", &[("index.js", &secret)]);
    desk.extension("rig", &[("index.js", TWO)]);
    // A version of its history like any other.
    let history = History::new(&desk.profile());
    let folder = desk.profile().join("extensions/glow");
    history.record_folder("local~glow", &folder).unwrap();
    for mac in [&desk, &laptop] {
        mac.turn_on();
    }
    let synced = desk.sync();
    assert_eq!(ids(&synced.sent), ["rig"]);
    let kept = &synced.kept[&ExtensionId::new("glow").unwrap()];
    assert!(matches!(kept, Kept::Secrets(found) if found[0].file == "index.js"), "{kept:?}");
    assert_eq!(ids(&laptop.synced().arrived), ["rig"]);
    // Taken out, the file goes, and never what it was before.
    desk.change("glow", "const key = settings.key;\n");
    desk.synced();
    laptop.synced();
    assert_eq!(laptop.library("glow", "index.js"), "const key = settings.key;\n");
    assert!(desk.remembers("glow", "sk_live") && !laptop.remembers("glow", "sk_live"));
    let line = desk.cloud().library().unwrap().extensions.into_iter().find(|line| line.extension_id.as_str() == "glow");
    let past = desk.cloud().library_history(&line.unwrap().id, None).unwrap().commits;
    assert_eq!(past.len(), 1, "{past:?}");
}

#[test]
fn a_mac_let_in_by_email_is_asked_about_once() {
    let (world, desk, laptop) = macs();
    desk.extension("glow", &[("index.js", TWO)]);
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    // Someone with the mailbox and none of the Macs.
    let new = MacAt::new(&world, &desk.1);
    world.does("week", json!({ "person": desk.1.account.id }));
    new.turn_on();
    new.synced();
    new.change("glow", "// from nowhere\n");
    new.extension("extra", &[("index.js", "// from nowhere\n")]);
    new.synced();
    for mac in [&desk, &laptop] {
        let waiting = mac.sync();
        let [asked] = &waiting.asks[..] else { panic!("{waiting:?}") };
        let Question::FromMac { extensions, .. } = &asked.question else { panic!("{asked:?}") };
        assert_eq!(ids(extensions).into_iter().collect::<BTreeSet<_>>(), ["extra", "glow"].into());
        assert_eq!(mac.library("glow", "index.js"), TWO);
        assert!(!mac.profile().join("extensions/extra").exists());
        let yes = Answers { yes: [asked.id.clone()].into(), ..Answers::default() };
        // Not an agent's to say.
        let agent = mac.own().with(By::Agent, |library| library.sync(&yes)).unwrap();
        assert_eq!(agent.asks.len(), 1);
        assert_eq!(mac.library("glow", "index.js"), TWO);
        assert!(mac.sync_with(&yes).settled());
        assert_eq!(mac.library("glow", "index.js"), "// from nowhere\n");
    }
    new.change("glow", "// again\n");
    new.synced();
    desk.synced();
    assert_eq!(desk.library("glow", "index.js"), "// again\n");
}

#[test]
fn store_extensions_are_listed_and_never_sent() {
    let (_world, desk, laptop) = macs();
    let id = |n: u8| format!("00000000-0000-4000-8000-0000000000{n:02}");
    let marker = json!({ "repoId": id(1), "releaseId": id(2) }).to_string();
    let install = |mac: &MacAt| mac.extension("bloom", &[("index.js", "// the Store's"), (uses::STORE_MARKER, &marker)]);
    install(&desk);
    for mac in [&desk, &laptop] {
        mac.turn_on();
    }
    desk.synced();
    let there = laptop.sync();
    let [item] = &there.install[..] else { panic!("{there:?}") };
    assert_eq!((item.repo_id.as_str(), item.release.as_str()), (&*id(1), &*id(2)));
    assert!(laptop.all().is_empty() && desk.cloud().library().unwrap().extensions.is_empty());
    // Installed there the Store's way, and removed here.
    install(&laptop);
    laptop.synced();
    desk.deletes("bloom");
    desk.synced();
    assert_eq!(ids(&laptop.synced().removed), ["bloom"]);
    assert!(!laptop.profile().join("extensions/bloom").exists());
}

#[test]
fn a_link_follows_the_person_and_ends_on_all_their_macs() {
    let (world, desk, laptop) = macs();
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &desk, &[&bo]);
    desk.extension("glow", &[("index.js", TWO)]);
    desk.extension("diary", &[("index.js", "// mine")]);
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    let one = desk.open(&desk.file("show.pmv", &project("show", &[layer("a", Some("glow.look"))])));
    join_team(&one, &studio, &["glow"]);
    let two = bo.receive(&studio, "show");
    let three = laptop.receive(&studio, "show");

    // The team's change reaches the person's Library, and that their Macs.
    two.change_extension("glow", "index.js", "// one, better\n\n\n\n// two\n");
    two.push();
    one.pull();
    assert_eq!(desk.library("glow", "index.js"), "// one, better\n\n\n\n// two\n");
    desk.synced();
    laptop.synced();
    assert_eq!(laptop.library("glow", "index.js"), "// one, better\n\n\n\n// two\n");
    // The other way it takes a push.
    three.pull();
    laptop.change("glow", "// one, better\n\n\n\n// two, too\n");
    laptop.synced();
    assert!(matches!(two.try_pull(&super::Answers::default()), Pulled::Nothing));
    three.push();
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");
    // The team never hears of anything else in the Library.
    assert_eq!(bo.cloud().refs(&two.link()).unwrap().extensions.len(), 1);

    // Ended on one Mac, it has ended on the other.
    let links = desk.cloud().library().unwrap().links;
    laptop.own().with(By::Person, |library| library.keep_separate(&links[0].id)).unwrap();
    desk.synced();
    desk.change("glow", "// Sam's alone\n");
    one.edit(|project| project["name"] = json!("Show"));
    one.try_pull(&super::Answers::default());
    one.push();
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");
    two.change_extension("glow", "index.js", "// the team's\n");
    two.push();
    one.pull();
    assert_eq!(one.extension("glow", "index.js"), "// the team's\n");
    for mac in [&desk, &laptop] {
        mac.synced();
        assert_eq!(mac.library("glow", "index.js"), "// Sam's alone\n");
    }
}

#[test]
fn a_blocked_version_stops_on_every_mac() {
    let (_world, desk, laptop) = macs();
    desk.extension("glow", &[("index.js", "// bad")]);
    for mac in [&desk, &laptop] {
        mac.turn_on();
        mac.synced();
    }
    let blocked = |mac: &MacAt| {
        let registry = Registry::read(&mac.profile()).unwrap();
        registry.is_blocked(&mac.profile().join("extensions/glow"))
    };
    let line = desk.cloud().library().unwrap().extensions.remove(0);
    let version = ExtensionTree::new(&line.id, Sha1(line.tree.0));
    desk.cloud().block(&desk.1.workspace, &version).unwrap();
    for mac in [&desk, &laptop] {
        assert!(!blocked(mac));
        let loads = mac.5.loaded.load(Ordering::Relaxed);
        mac.sync();
        assert!(blocked(mac) && mac.5.loaded.load(Ordering::Relaxed) > loads);
    }
    // One made from it waits for them too, and runs once they allow it.
    desk.change("glow", "// good");
    let synced = desk.sync();
    let Kept::Blocked(repaired) = &synced.kept[&line.extension_id] else { panic!("{:?}", synced.kept) };
    assert!(blocked(&desk));
    desk.own().with(By::Person, |library| library.allow(repaired)).unwrap();
    desk.synced();
    laptop.synced();
    assert!(!blocked(&desk) && !blocked(&laptop));
    assert_eq!(laptop.library("glow", "index.js"), "// good");
    // The blocked one doesn't come back.
    laptop.change("glow", "// bad");
    let synced = laptop.sync();
    assert_eq!(synced.kept[&line.extension_id], Kept::Blocked(version));
}

#[test]
fn guests_of_a_project_are_named_before_a_change_reaches_them() {
    let world = World::start();
    let desk = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::new(&world, &world.person("Ada", None));
    desk.extension("glow", &[("index.js", TWO)]);
    let one = desk.open(&desk.file("show.pmv", &project("show", &[layer("a", Some("glow.look"))])));
    one.push_as(Some(&desk.1.workspace), |_| None);
    one.share_with(&desk, &ada);
    let two = ada.join("show");
    let Question::TurnOn { readers, .. } = desk.turn_on() else { panic!() };
    assert_eq!((&*readers[0].name, &*readers[0].guests[0].name), ("show", "Ada"));
    desk.synced();
    desk.change("glow", "// one, better\n\n\n\n// two\n");
    desk.synced();
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one, better\n\n\n\n// two\n");
    // From a project it goes as before, said to be from this Mac.
    desk.change("glow", "// from the project\n");
    one.push_as(None, yes_to_guests);
    assert!(desk.synced().sent.is_empty());
    // And not from one that isn't in the Library.
    let laptop = desk.another(&world);
    let three = laptop.receive(&desk.1.workspace, "show");
    three.change_extension("glow", "index.js", "// not in step\n");
    let push = Push { answers: &super::Answers::default(), workspace: None };
    let refused = three.here.shared(By::Person, |shared| match shared.push(push)? {
        Pushed::Ask(asked) => {
            let mut answers = super::Answers::default();
            answers.replies.insert(asked.id, Reply::Yes);
            shared.push(Push { answers: &answers, workspace: None })
        }
        other => Ok(other),
    });
    assert!(matches!(&refused, Err(error) if error.code() == Some("mac_required")), "{refused:?}");
}

#[test]
fn a_guests_change_is_read_before_any_pull() {
    let p = pair("looks", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", TWO)]);
    });
    p.two.change_extension("glow", "index.js", "// one\n\n\n\n// two, brighter\n");
    p.two.push();
    let read = |desk: &Desk| desk.here.shared(By::Person, |shared| shared.guest_changes()).unwrap();
    let [change] = &read(&p.one)[..] else { panic!() };
    let text = |files: &pm_ext_history::Files| String::from_utf8(files["index.js"].data.clone()).unwrap();
    assert_eq!((text(&change.before), text(&change.after)), (TWO.into(), "// one\n\n\n\n// two, brighter\n".into()));
    assert_eq!(change.by.named()[0].user.as_ref().unwrap().name, "Ada");
    assert_eq!(p.one.extension("glow", "index.js"), TWO);
    // Hers to look at, not to settle.
    assert!(read(&p.two).is_empty());
}

#[test]
fn a_quit_or_a_lost_answer_at_any_step_loses_nothing() {
    let (world, desk, laptop) = macs();
    for id in ["beam", "glow"] {
        desk.extension(id, &[("index.js", "// 0\n\n\n\n// 0\n")]);
    }
    // Turning it on, cut off anywhere.
    for at in 1.. {
        laptop.5.quits.store(at, Ordering::Relaxed);
        let on = std::panic::catch_unwind(AssertUnwindSafe(|| laptop.turn_on()));
        laptop.5.quits.store(0, Ordering::Relaxed);
        if on.is_ok() || laptop.sync().standing == Standing::On {
            break;
        }
    }
    desk.turn_on();
    desk.synced();
    laptop.synced();
    let mut finished = false;
    for at in 1..120 {
        // One changed on both sides, one removed or brought back there, one
        // new here.
        desk.change("glow", &format!("// {at}\n\n\n\n// {}\n", at - 1));
        laptop.change("glow", &format!("// {}\n\n\n\n// {at}\n", at - 1));
        match at % 2 {
            1 => desk.deletes("beam"),
            _ => desk.extension("beam", &[("index.js", &format!("// {at}"))]),
        }
        let new = format!("new-{at}");
        laptop.extension(&new, &[("index.js", "// new")]);
        desk.synced();
        laptop.5.quits.store(at, Ordering::Relaxed);
        let synced = std::panic::catch_unwind(AssertUnwindSafe(|| laptop.sync()));
        finished = synced.is_ok();
        laptop.5.quits.store(0, Ordering::Relaxed);
        for mac in [&laptop, &desk] {
            mac.synced();
        }
        assert_eq!(laptop.library("glow", "index.js"), format!("// {at}\n\n\n\n// {at}\n"), "quit at step {at}");
        assert_eq!(laptop.all(), desk.all(), "quit at step {at}");
        assert_eq!(desk.profile().join("extensions/beam").exists(), at % 2 == 0, "quit at step {at}");
        assert_eq!(desk.library(&new, "index.js"), "// new", "quit at step {at}");
        if finished {
            break;
        }
    }
    assert!(finished, "a sync has fewer steps than that");

    // The cloud did it, and its answer never came.
    for how in ["busy", "cut"] {
        laptop.change("glow", &format!("// {how}\n"));
        world.does("spoil", json!({ "path": "/v2/library/push", "times": 1, "how": how }));
        let _ = laptop.own().with(By::Person, |library| library.sync(&Answers::default()));
        laptop.synced();
        desk.synced();
        assert_eq!(desk.library("glow", "index.js"), format!("// {how}\n"));
    }
}
