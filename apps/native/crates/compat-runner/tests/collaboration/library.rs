//! Workspaces' Libraries on people's Macs, kept the same through the real
//! server.
use super::*;
use pm_cloud_client::{
    Failed, Moved, Reply as Answer, Request, Transport,
    library::{self, Brought, Kept, Question, Standing, Synced, Syncing, ThisMac, Turned},
    wire::{Sha1, library::Library, sync::ExtensionTree},
};
use pm_compat_runner::library_mac::{OwnLibrary, Running, put_back};
use pm_ext_history::{Choice, History, registry::LIBRARY};
use std::{ops::Deref, os::unix::fs::PermissionsExt as _, panic::AssertUnwindSafe, sync::atomic::AtomicBool, time::Duration};

type Answers = library::Answers;

/// The app at one Mac, as its Library sees it.
#[derive(Default)]
pub struct Own {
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

impl Open {
    fn with_in<T: Send>(
        &self,
        workspace: &Uuid,
        by: By,
        work: impl FnOnce(&Syncing<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        let all = self.workspaces()?;
        let store = self.with_store(&all).is_none_or(|id| id == workspace);
        let workspace = all.iter().find(|x| x.id == *workspace).unwrap();
        self.with(by, workspace, store, work)
    }
}

impl MacAt {
    pub fn this(&self) -> Arc<ThisMac> {
        Arc::new(ThisMac::new(&self.profile(), &self.1.account.id, self.6.clone()))
    }
    pub fn own(&self) -> Open {
        let app = self.app();
        let own = OwnLibrary {
            cloud: self.cloud(),
            account: self.1.account.clone(),
            mac: self.this(),
            profile: self.profile(),
            kernel: app.actor.handle(),
            app: Arc::new(Window(self.5.clone())),
            transfer: Transfer::default(),
            still: Duration::ZERO,
        };
        Open(own, app)
    }
    /// `work` on the Library of `workspace`, as the app does it.
    pub fn with_in<T: Send>(
        &self,
        workspace: &Uuid,
        by: By,
        work: impl FnOnce(&Syncing<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        self.own().with_in(workspace, by, work)
    }
    /// The same for the workspace made with the account.
    pub fn with<T: Send>(
        &self,
        by: By,
        work: impl FnOnce(&Syncing<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        self.with_in(&self.1.workspace, by, work)
    }
    /// That Library as the cloud has it.
    pub fn shelf(&self) -> Library {
        self.cloud().library(&self.1.workspace).unwrap()
    }
    /// Another Mac of the same person's, approved at this one.
    fn another(&self, world: &World) -> MacAt {
        let mac = MacAt::blank(world, &self.1);
        self.lets_in(&mac, "Laptop");
        mac
    }
    /// Approves `mac`, called `name`, at this one.
    fn lets_in(&self, mac: &MacAt, name: &str) {
        let asked = mac.person(&mac.cloud()).add(name).unwrap();
        let approve = Action::ApproveMac {
            key: asked.id.clone(),
            fingerprint: asked.fingerprint,
        };
        let cloud = self.cloud();
        let yes = self.person(&cloud).yes(&approve, "approve it").unwrap();
        cloud.approve_mac(&asked.id, yes).unwrap();
    }
    fn turn_off_in(&self, workspace: &Uuid) {
        self.with_in(workspace, By::Person, |library| library.turn_off()).unwrap();
    }
    /// Turns it on again, and says what was asked.
    fn turn_on(&self) -> Question {
        self.turn_on_in(&self.1.workspace)
    }
    fn turn_on_in(&self, workspace: &Uuid) -> Question {
        let on = |answers: &Answers| self.with_in(workspace, By::Person, |library| library.turn_on(answers)).unwrap();
        let Turned::Ask(asked) = on(&Answers::default()) else { panic!("on, and nobody asked") };
        let yes = Answers { yes: [asked.id].into(), ..Answers::default() };
        assert!(matches!(on(&yes), Turned::On));
        asked.question
    }
    fn sync_with(&self, answers: &Answers) -> Synced {
        self.with(By::Person, |library| library.sync(answers)).unwrap()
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
    /// Has `id` where the first launch puts what came from the shipped app,
    /// kept read-only as it does it.
    fn moved_over(&self, id: &str) {
        let shared = self.profile().join("extensions-shared");
        let open = |folder: &Path, mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        fs::create_dir_all(&shared).unwrap();
        open(&shared, 0o700);
        fs::rename(self.profile().join("extensions").join(id), shared.join(id)).unwrap();
        for file in fs::read_dir(shared.join(id)).unwrap() {
            open(&file.unwrap().path(), 0o400);
        }
        open(&shared.join(id), 0o500);
        open(&shared, 0o500);
    }
    /// Every file of the Library.
    fn all(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (id, folder) in pm_ext_history::folders(&LIBRARY.map(|root| self.profile().join(root))) {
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
/// Sam's Mac and a second one Sam approved, on a plan that has it.
fn macs() -> (World, MacAt, MacAt) {
    let world = World::start();
    let desk = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let laptop = desk.another(&world);
    (world, desk, laptop)
}
const TWO: &str = "// one\n\n\n\n// two\n";

#[test]
fn those_from_the_shipped_app_change_and_go_as_all_others_do() {
    let (_world, desk, laptop) = macs();
    for id in ["beam", "glow"] {
        laptop.extension(id, &[("index.js", TWO)]);
        laptop.moved_over(id);
    }
    laptop.synced();
    assert_eq!(ids(&desk.synced().arrived), ["beam", "glow"]);
    for id in ["beam", "glow"] {
        desk.change(id, "// better\n");
    }
    desk.synced();
    laptop.synced();
    assert_eq!(laptop.all(), desk.all());

    desk.deletes("glow");
    desk.synced();
    let there = laptop.synced();
    assert_eq!((ids(&there.removed), ids(&there.sent)), (vec!["glow"], vec![]));
    assert_eq!(ids(there.gone.keys()), ["glow"]);
    assert!(desk.synced().arrived.is_empty());
    assert_eq!(laptop.all(), desk.all());
    assert!(!laptop.all().contains_key("glow/index.js"));

    // One that is still there needs no putting back.
    for id in ["beam", "glow"] {
        put_back(&laptop.profile(), id).unwrap();
    }
    assert_eq!((laptop.has("beam"), laptop.library("glow", "index.js")), (false, "// better\n".into()));
    laptop.synced();
    assert_eq!(ids(&desk.synced().arrived), ["glow"]);
    assert_eq!(laptop.all(), desk.all());

    // Changed here, it is a copy beside the one that came: both go.
    laptop.extension("beam", &[("index.js", "// mine\n")]);
    laptop.synced();
    desk.synced();
    desk.deletes("beam");
    desk.synced();
    assert_eq!(ids(&laptop.synced().removed), ["beam"]);
    assert!(desk.synced().arrived.is_empty());
    assert_eq!(laptop.all(), desk.all());
}

#[test]
fn two_libraries_become_one_and_neither_loses_anything() {
    let (world, desk, laptop) = macs();
    for id in ["beam", "glow", "rig"] {
        desk.extension(id, &[("index.js", "// the desk's")]);
    }
    laptop.extension("beam", &[("index.js", "// the laptop's")]);
    laptop.extension("rig", &[("index.js", "// the desk's")]);
    laptop.extension("diary", &[("index.js", "// notes")]);
    // The plan has it, so nobody turns it on.
    assert_eq!(ids(&desk.synced().sent), ["beam", "glow", "rig"]);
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
    let agent = |args: &Value| laptop.with(By::Agent, |library| Ok(pm_compat_runner::shared_tools::library(library, args))).unwrap().unwrap();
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
    let synced = library.with_in(&laptop.1.workspace, By::Person, |library| library.sync(&Answers::default())).unwrap();
    assert!(synced.later && synced.sent.is_empty(), "{synced:?}");
}

#[test]
fn one_removed_goes_everywhere_unless_it_was_changed_meanwhile() {
    let (_world, desk, laptop) = macs();
    for id in ["beam", "glow", "rig"] {
        desk.extension(id, &[("index.js", TWO)]);
    }
    for mac in [&desk, &laptop] {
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
    assert!(desk.with(By::Person, |library| library.sync(&Answers::default())).is_err());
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
    let before = desk.shelf().extensions;
    for mac in [&desk, &laptop] {
        let (had, synced) = (mac.all(), mac.sync());
        assert_eq!(synced.standing, Standing::Paused);
        assert!(synced.sent.is_empty() && synced.arrived.is_empty() && synced.removed.is_empty());
        assert_eq!(mac.all(), had);
    }
    assert_eq!(desk.shelf().extensions, before);
    plan(Some("aero"));
    for mac in [&desk, &laptop, &desk] {
        mac.synced();
    }
    assert_eq!(desk.library("glow", "index.js"), "// one, better\n\n\n\n// two, better\n");
    assert!(!desk.profile().join("extensions/beam").exists());
    assert_eq!(desk.all(), laptop.all());

    // Stopped by the person, it is on nowhere until they turn it on: not on a
    // new Mac, and not with a new plan.
    desk.turn_off_in(&desk.1.workspace);
    let new = desk.another(&world);
    desk.deletes("glow");
    desk.extension("diary", &[("index.js", "// mine")]);
    plan(None);
    for paid in [false, true] {
        if paid {
            plan(Some("aero"));
        }
        for mac in [&desk, &laptop, &new] {
            let (had, synced) = (mac.all(), mac.sync());
            assert_eq!((synced.standing, synced.approve, mac.all()), (Standing::Off, false, had));
        }
        assert!(desk.shelf().extensions.iter().all(|line| line.extension_id.as_str() != "diary"));
    }
    // Each Mac keeps what it has, and removes nothing when it is on again.
    let asked = laptop.turn_on();
    assert!(matches!(asked, Question::TurnOn { ref macs, extensions: 1, .. } if macs.len() == 3), "{asked:?}");
    for mac in [&desk, &laptop, &new] {
        mac.synced();
    }
    laptop.synced();
    assert_eq!(new.all(), desk.all());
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
    let line = desk.shelf().extensions.into_iter().find(|line| line.extension_id.as_str() == "glow");
    let past = desk.cloud().library_history(&desk.1.workspace, &line.unwrap().id, None).unwrap().commits;
    assert_eq!(past.len(), 1, "{past:?}");
}

#[test]
fn a_mac_let_in_by_email_is_asked_about_once() {
    let (world, desk, laptop) = macs();
    desk.extension("glow", &[("index.js", TWO)]);
    for mac in [&desk, &laptop] {
        mac.synced();
    }
    // Someone with the mailbox and none of the Macs.
    let new = MacAt::new(&world, &desk.1);
    world.does("week", json!({ "person": desk.1.account.id }));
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
        let agent = mac.with(By::Agent, |library| library.sync(&yes)).unwrap();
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
    desk.synced();
    let there = laptop.sync();
    let [item] = &there.install[..] else { panic!("{there:?}") };
    assert_eq!((item.repo_id.as_str(), item.release.as_str()), (&*id(1), &*id(2)));
    assert!(laptop.all().is_empty() && desk.shelf().extensions.is_empty());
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
    let links = desk.shelf().links;
    laptop.with(By::Person, |library| library.keep_separate(&pm_cloud_client::person::Pair::from(&links[0]))).unwrap();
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
        mac.synced();
    }
    let blocked = |mac: &MacAt| {
        let registry = Registry::read(&mac.profile()).unwrap();
        registry.is_blocked(&mac.profile().join("extensions/glow"))
    };
    let line = desk.shelf().extensions.remove(0);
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
    desk.with(By::Person, |library| library.allow(repaired)).unwrap();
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
    desk.turn_off_in(&desk.1.workspace);
    let Question::TurnOn { reaches, .. } = desk.turn_on() else { panic!() };
    let readers = reaches.readers;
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
    // And not from one that isn't approved.
    let laptop = MacAt::blank(&world, &desk.1);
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
    desk.turn_off_in(&desk.1.workspace);
    for at in 1.. {
        laptop.5.quits.store(at, Ordering::Relaxed);
        let on = std::panic::catch_unwind(AssertUnwindSafe(|| laptop.turn_on()));
        laptop.5.quits.store(0, Ordering::Relaxed);
        if on.is_ok() || laptop.sync().standing == Standing::On {
            break;
        }
    }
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
        world.does("spoil", json!({ "path": format!("/v2/workspaces/{}/library/push", desk.1.workspace), "times": 1, "how": how }));
        let _ = laptop.with(By::Person, |library| library.sync(&Answers::default()));
        laptop.synced();
        desk.synced();
        assert_eq!(desk.library("glow", "index.js"), format!("// {how}\n"));
    }
}

// ── Several people in one workspace ─────────────────────────────────────────

impl MacAt {
    fn sync_in(&self, workspace: &Uuid, answers: &Answers) -> Synced {
        self.with_in(workspace, By::Person, |library| library.sync(answers)).unwrap()
    }
    /// Gives `workspace` the extension `id` of this Mac, and says what was
    /// asked on the way.
    fn bring(&self, id: &str, workspace: &Uuid, together: bool) -> Vec<Question> {
        let own = library::homes(&self.profile()).unwrap()[&ExtensionId::new(id).unwrap()].0.clone();
        let (mut answers, mut asked) = (Answers::default(), vec![]);
        loop {
            match self.with_in(workspace, By::Person, |library| library.bring(&own, together, &answers)).unwrap() {
                Brought::Done => return asked,
                Brought::Ask(one) => {
                    assert!(answers.yes.insert(one.id), "asked twice");
                    asked.push(one.question);
                }
            }
        }
    }
    /// The newest version of `id` in `workspace`, as an answer that takes it.
    fn taking(&self, workspace: &Uuid, id: &str) -> Answers {
        let lines = self.cloud().library(workspace).unwrap().extensions;
        let line = lines.into_iter().find(|line| line.extension_id.as_str() == id).unwrap();
        Answers { take: [(line.id, line.commit)].into(), ..Answers::default() }
    }
    fn has(&self, id: &str) -> bool {
        self.profile().join("extensions").join(id).exists()
    }
}
/// Sam's and Bo's Macs, and the workspace both are in.
fn studio() -> (World, MacAt, MacAt, Uuid) {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    (world, sam, bo, studio)
}

#[test]
fn what_others_change_waits_until_the_person_takes_it() {
    let (world, sam, bo, studio) = studio();
    sam.extension("glow", &[("index.js", TWO)]);
    sam.turn_off_in(&sam.1.workspace);
    sam.sync();
    // On this Mac only, it goes there itself, once Sam saw who can use it.
    let asked = sam.bring("glow", &studio, true);
    let [Question::Share { extensions, people }] = &asked[..] else { panic!("{asked:?}") };
    assert_eq!((extensions[0].id.as_str(), &*people.people[0].name), ("glow", "Bo"));
    assert_eq!(library::homes(&sam.profile()).unwrap()[&extensions[0].id].1.as_ref(), Some(&studio));

    let (none, take) = (Answers::default(), bo.taking(&studio, "glow"));
    let there = bo.sync_in(&studio, &none);
    assert_eq!((there.elsewhere.len(), there.standing, bo.has("glow")), (1, Standing::On, false));
    // Not an agent's to take.
    bo.with_in(&studio, By::Agent, |library| library.sync(&take)).unwrap();
    assert!(!bo.has("glow"));
    assert_eq!(ids(&bo.sync_in(&studio, &take).arrived), ["glow"]);
    assert_eq!(bo.library("glow", "index.js"), TWO);

    // In step on both, and still nobody's change starts to run at the other.
    for mac in [&sam, &bo] {
        mac.turn_off_in(&studio);
        let Question::TurnOn { workspace, reaches, .. } = mac.turn_on_in(&studio) else { panic!() };
        assert_eq!((&*workspace, reaches.people[0].people.len()), ("Studio", 1));
        assert!(mac.sync_in(&studio, &none).settled());
    }
    bo.change("glow", "// one, better\n\n\n\n// two\n");
    assert_eq!(ids(&bo.sync_in(&studio, &none).sent), ["glow"]);
    let waits = sam.sync_in(&studio, &none);
    assert_eq!((waits.changed.len(), waits.settled()), (1, false));
    assert_eq!(sam.library("glow", "index.js"), TWO);
    // What Sam changes meanwhile isn't sent over it, and is kept.
    sam.change("glow", "// one\n\n\n\n// two, too\n");
    assert!(sam.sync_in(&studio, &none).sent.is_empty());
    let took = sam.sync_in(&studio, &sam.taking(&studio, "glow"));
    assert_eq!((ids(&took.arrived), ids(&took.sent)), (vec!["glow"], vec!["glow"]));
    assert_eq!(sam.library("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");

    // Sam's own Macs take what Sam did by themselves, and no more.
    let laptop = sam.another(&world);
    laptop.sync_in(&studio, &none);
    assert_eq!(laptop.library("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");
    bo.sync_in(&studio, &bo.taking(&studio, "glow"));
    bo.change("glow", "// Bo's\n");
    bo.sync_in(&studio, &none);
    assert_eq!(laptop.sync_in(&studio, &none).changed.len(), 1);
    assert_ne!(laptop.library("glow", "index.js"), "// Bo's\n");
}

#[test]
fn an_extension_has_one_home_and_copies_that_go_together_or_apart() {
    let (_world, sam, bo, studio) = studio();
    for id in ["glow", "rig"] {
        sam.extension(id, &[("index.js", TWO)]);
    }
    sam.synced();
    let asked = sam.bring("glow", &studio, true);
    let [Question::Share { .. }, Question::Together { reaches, .. }] = &asked[..] else { panic!("{asked:?}") };
    let reached: Vec<_> = reaches.people.iter().flat_map(|x| x.people.iter().map(|who| (&*x.name, &*who.name))).collect();
    assert_eq!(reached, [("Studio", "Bo")]);
    let asked = sam.bring("rig", &studio, false);
    assert!(matches!(&asked[..], [Question::Share { .. }]), "{asked:?}");
    // Once more changes nothing.
    assert!(sam.bring("glow", &studio, true).is_empty());

    let homes = library::homes(&sam.profile()).unwrap();
    assert!(homes.values().all(|(_, home)| home.as_ref() == Some(&sam.1.workspace)), "{homes:?}");
    let there = sam.cloud().library(&studio).unwrap();
    assert_eq!((there.extensions.len(), there.links.len()), (2, 1));
    let own: BTreeSet<_> = sam.shelf().extensions.into_iter().map(|line| line.id).collect();
    assert!(there.extensions.iter().all(|line| !own.contains(&line.id)));

    // A change goes from the one to the other, where they are kept together.
    let none = Answers::default();
    sam.sync_in(&studio, &none);
    for id in ["glow", "rig"] {
        bo.sync_in(&studio, &bo.taking(&studio, id));
        sam.change(id, "// better\n");
    }
    sam.synced();
    assert_eq!(ids(&sam.sync_in(&studio, &none).sent), ["glow"]);
    for id in ["glow", "rig"] {
        bo.sync_in(&studio, &bo.taking(&studio, id));
    }
    assert_eq!((bo.library("glow", "index.js"), bo.library("rig", "index.js")), ("// better\n".into(), TWO.into()));

    // Another one of a name the workspace has can't go there.
    bo.extension("beam", &[("index.js", "// Bo's")]);
    bo.sync();
    bo.bring("beam", &studio, false);
    sam.extension("beam", &[("index.js", "// Sam's")]);
    sam.synced();
    let beam = library::homes(&sam.profile()).unwrap()[&ExtensionId::new("beam").unwrap()].0.clone();
    let refused = sam.with_in(&studio, By::Person, |library| library.bring(&beam, false, &none));
    assert!(refused.unwrap_err().to_string().contains("already has"));
}

#[test]
fn someone_alone_is_asked_nothing_and_a_second_mac_once() {
    let world = World::start();
    let who = world.person("Sam", Some("aero"));
    let (desk, laptop) = (MacAt::blank(&world, &who), MacAt::blank(&world, &who));
    desk.extension("glow", &[("index.js", TWO)]);
    assert_eq!(ids(&desk.synced().sent), ["glow"]);
    desk.change("glow", "// better\n");
    assert_eq!(ids(&desk.synced().sent), ["glow"]);
    assert!(desk.shelf().macs.is_empty());

    // Signed in on another: what is there waits for the one approval, and
    // that names it.
    laptop.extension("rig", &[("index.js", TWO)]);
    let waits = laptop.sync();
    assert_eq!((ids(&waits.waits), waits.approve, waits.asks.len()), (vec!["glow"], true, 0));
    assert!(!laptop.has("glow") && laptop.sync().approve);
    laptop.lets_itself_in(&world);
    let [asked] = &laptop.sync().asks[..] else { panic!() };
    assert!(matches!(&asked.question, Question::FromMac { mac: None, extensions, .. } if ids(extensions) == ["glow"]), "{asked:?}");
    let yes = Answers { yes: [asked.id.clone()].into(), ..Answers::default() };
    laptop.with(By::Agent, |library| library.sync(&yes)).unwrap();
    assert!(!laptop.has("glow"));
    assert_eq!(ids(&laptop.sync_with(&yes).arrived), ["glow"]);
    laptop.synced();
    assert_eq!(laptop.library("glow", "index.js"), "// better\n");

    // The first is one of two now: nothing goes from it before it is approved.
    desk.change("glow", "// best\n");
    let waits = desk.sync();
    assert_eq!((waits.standing, waits.approve, waits.sent.len()), (Standing::Elsewhere, true, 0));
    let agent = desk.with(By::Agent, |library| Ok(pm_compat_runner::shared_tools::library(library, &json!({})))).unwrap().unwrap();
    assert_eq!((&agent["status"], &agent["questions"][0]["kind"]), (&json!("needsPerson"), &json!("approveThisMac")));
    laptop.lets_in(&desk, "Mac");
    let went = desk.synced();
    assert_eq!((ids(&went.arrived), ids(&went.sent)), (vec!["rig"], vec!["glow"]));
    laptop.synced();
    assert_eq!((laptop.all(), desk.library("glow", "index.js")), (desk.all(), "// best\n".into()));
}

#[test]
fn it_begins_with_the_plan_wherever_it_is_paid_for() {
    let world = World::start();
    let sam = MacAt::blank(&world, &world.person("Sam", None));
    sam.extension("glow", &[("index.js", TWO)]);
    let before = sam.sync();
    assert_eq!((before.standing, before.approve), (Standing::Off, false));
    assert!(sam.shelf().extensions.is_empty());
    let plan = |plan: Option<&str>| {
        world.does("plan", json!({ "workspaceId": sam.1.workspace, "person": sam.1.account.id, "plan": plan }));
    };
    plan(Some("aero"));
    assert_eq!(ids(&sam.synced().sent), ["glow"]);
    plan(None);
    sam.change("glow", "// later\n");
    assert_eq!(sam.sync().standing, Standing::Paused);
    plan(Some("aero"));
    assert_eq!(ids(&sam.synced().sent), ["glow"]);
    // Alone and with one Mac, they turn it off and on without a word.
    sam.turn_off_in(&sam.1.workspace);
    assert_eq!(sam.sync().standing, Standing::Off);
    let on = sam.with(By::Person, |library| library.turn_on(&Answers::default())).unwrap();
    assert!(matches!(on, Turned::On), "{on:?}");
    sam.synced();
}

#[test]
fn copies_kept_together_move_together_where_sync_is_off() {
    let (world, sam, bo, harbour) = studio();
    let (night, none) = (team(&world, &sam, &[&bo]), Answers::default());
    sam.extension("glow", &[("index.js", TWO)]);
    sam.turn_off_in(&sam.1.workspace);
    sam.sync();
    sam.bring("glow", &harbour, false);
    sam.bring("glow", &night, true);
    for workspace in [&harbour, &night] {
        sam.turn_off_in(workspace);
    }
    let tree = |workspace: &Uuid| {
        let lines = sam.cloud().library(workspace).unwrap().extensions;
        let [line] = &lines[..] else { panic!("{lines:?}") };
        line.tree
    };
    let look = |mac: &MacAt| [&harbour, &night].map(|workspace| mac.sync_in(workspace, &none));
    let one = sam.open(&sam.file("show.pmv", &project("show", &[layer("a", Some("glow.look"))])));
    join_team(&one, &harbour, &[]);
    let first = tree(&harbour);

    // Only done on this Mac, it is in neither.
    sam.change("glow", "// one, better\n\n\n\n// two\n");
    assert!(look(&sam).iter().all(|synced| synced.standing == Standing::Off && synced.sent.is_empty()));
    assert_eq!((tree(&harbour), tree(&night)), (first, first));
    // Pushed to the one, it goes to the other.
    one.push();
    assert_eq!(tree(&night), first);
    look(&sam);
    assert_ne!(tree(&harbour), first);
    assert_eq!(tree(&night), tree(&harbour));

    // So does what someone else did, once Sam has it.
    let two = bo.receive(&harbour, "show");
    two.change_extension("glow", "index.js", "// one, better\n\n\n\n// two, too\n");
    two.push();
    look(&sam);
    assert_ne!(tree(&night), tree(&harbour));
    one.pull();
    look(&sam);
    assert_eq!(tree(&night), tree(&harbour));

    // And from the copy to the one it was made from.
    bo.sync_in(&night, &bo.taking(&night, "glow"));
    bo.sync_in(&night, &none);
    bo.change("glow", "// Bo's\n");
    bo.sync_in(&night, &none);
    assert_eq!(look(&sam)[1].changed.len(), 1);
    assert_ne!(tree(&night), tree(&harbour));
    sam.sync_in(&night, &sam.taking(&night, "glow"));
    look(&sam);
    assert_eq!(sam.library("glow", "index.js"), "// Bo's\n");
    assert_eq!(tree(&night), tree(&harbour));
}

#[test]
fn one_person_deletes_it_from_their_macs_and_the_workspace_keeps_it() {
    let (world, sam, bo, studio) = studio();
    let none = Answers::default();
    for id in ["glow", "rig"] {
        sam.extension(id, &[("index.js", TWO)]);
    }
    sam.turn_off_in(&sam.1.workspace);
    sam.sync();
    for id in ["glow", "rig"] {
        sam.bring(id, &studio, false);
        bo.sync_in(&studio, &bo.taking(&studio, id));
    }
    for mac in [&sam, &bo] {
        mac.sync_in(&studio, &none);
    }
    let left = |mac: &MacAt| {
        let lines = mac.cloud().library(&studio).unwrap().extensions;
        let lines = lines.into_iter().filter(|line| line.removed.is_none());
        lines.map(|line| line.extension_id.to_string()).collect::<Vec<_>>()
    };
    // Deleted here, others go on using it, and it can come back.
    bo.deletes("glow");
    for _ in 0..2 {
        let away = bo.sync_in(&studio, &none);
        assert_eq!((away.elsewhere.len(), bo.has("glow")), (1, false));
    }
    assert_eq!(left(&sam).len(), 2);
    bo.sync_in(&studio, &bo.taking(&studio, "glow"));
    assert!(bo.has("glow"));

    // Taken out of the workspace: who has it keeps it.
    let laptop = sam.another(&world);
    laptop.sync_in(&studio, &none);
    let id = |id: &str| library::homes(&sam.profile()).unwrap()[&ExtensionId::new(id).unwrap()].0.clone();
    for (name, keep) in [("glow", true), ("rig", false)] {
        let id = id(name);
        sam.with_in(&studio, By::Person, |library| library.take_out(&id, keep)).unwrap();
    }
    assert!(left(&sam).is_empty());
    for mac in [&sam, &laptop, &bo] {
        mac.sync_in(&studio, &none);
    }
    assert_eq!((sam.has("glow"), sam.has("rig")), (true, false));
    assert_eq!((laptop.has("glow"), laptop.has("rig")), (false, false));
    assert!(bo.has("glow") && bo.has("rig"));
    let kept = bo.sync_in(&studio, &none).kept;
    assert!(kept.values().all(|why| *why == Kept::TakenOut) && kept.len() == 2, "{kept:?}");
    // Kept on this Mac, it is nobody else's from here on.
    assert_eq!(library::homes(&sam.profile()).unwrap()[&ExtensionId::new("glow").unwrap()].1, None);
    assert!(sam.sync_in(&studio, &none).sent.is_empty() && left(&sam).is_empty());
}

#[test]
fn one_of_that_name_from_the_shipped_app_stays_the_one_that_runs() {
    let (_world, sam, bo, studio) = studio();
    sam.extension("glow", &[("index.js", TWO)]);
    sam.turn_off_in(&sam.1.workspace);
    sam.sync();
    sam.bring("glow", &studio, true);
    bo.extension("glow", &[("index.js", "// Bo's")]);
    bo.moved_over("glow");
    let there = bo.sync_in(&studio, &bo.taking(&studio, "glow"));
    assert_eq!((ids(there.kept.keys()), there.elsewhere.len(), bo.has("glow")), (vec!["glow"], 1, false));
}

#[test]
fn a_new_one_goes_to_the_workspace_that_is_selected() {
    let (_world, sam, bo, studio) = studio();
    let none = Answers::default();
    sam.extension("old", &[("index.js", TWO)]);
    sam.sync();
    let history = History::new(&sam.profile());
    {
        let held = history.lock().unwrap();
        Registry::change(&sam.profile(), &held, |registry| registry.select(studio.as_str())).unwrap();
    }
    sam.extension("new", &[("index.js", TWO)]);
    sam.synced();
    let asks = sam.sync_in(&studio, &none).asks;
    let [asked] = &asks[..] else { panic!("{asks:?}") };
    assert!(matches!(&asked.question, Question::Share { extensions, .. } if extensions.len() == 1), "{asked:?}");
    // Nobody can use it before Sam said so.
    assert!(bo.sync_in(&studio, &none).elsewhere.is_empty());
    let yes = Answers { yes: [asked.id.clone()].into(), ..Answers::default() };
    assert_eq!(ids(&sam.sync_in(&studio, &yes).sent), ["new"]);
    assert_eq!(sam.shelf().extensions.iter().map(|x| x.extension_id.as_str()).collect::<Vec<_>>(), ["old"]);
    assert_eq!(bo.sync_in(&studio, &none).elsewhere.len(), 1);
}

#[test]
fn one_made_in_the_projects_workspace_goes_there_as_itself() {
    let (_world, sam, bo, studio) = studio();
    sam.sync();
    let history = History::new(&sam.profile());
    {
        let held = history.lock().unwrap();
        Registry::change(&sam.profile(), &held, |registry| registry.select(studio.as_str())).unwrap();
    }
    sam.extension("new", &[("index.js", TWO)]);
    let one = sam.open(&sam.file("show.pmv", &project("show", &[layer("a", Some("new.look"))])));
    let mut answers = crate::Answers::default();
    let mut asked = vec![];
    loop {
        match one.try_push(&answers, Some(&studio)) {
            Pushed::Done(_) => break,
            Pushed::Ask(question) => {
                // Once, and nothing to choose: there is only this one.
                let crate::Question::Joins { extensions, .. } = &question.question else { panic!("{question:?}") };
                assert!(extensions.iter().all(|x| x.itself && !x.can_keep_together), "{extensions:?}");
                asked.push(question.id.clone());
                assert!(asked.len() < 4, "asked again and again");
                answers.replies.insert(question.id, Reply::Yes);
            }
            other => panic!("{other:?}"),
        }
    }
    asked.dedup();
    assert_eq!(asked.len(), 1);
    // Sam's change to it is the project's too, with nothing linked.
    let registry = Registry::read(&sam.profile()).unwrap();
    assert_eq!(registry.together(studio.as_str()).count(), 0);
    let two = bo.receive(&studio, "show");
    sam.extension("new", &[("index.js", "// better\n")]);
    one.push();
    two.pull();
    assert_eq!(two.extension("new", "index.js"), "// better\n");
}
