//! Two people on two Macs share projects through the real server, which runs
//! here on a database and buckets of its own (`apps/cloud/test/
//! collab-server.ts`). Each Mac is a profile, a kernel and a project file;
//! everything between them goes over HTTP as in the app. Needs `bun` on the
//! PATH and `bun install` done once:
//!
//!     cargo test -p pm-compat-runner --test collaboration
//!
//! `PM_COLLAB_PROJECT`: also share a copy of this `.pmv`, back and forth.
#[path = "collaboration/branches.rs"]
mod branches;
#[path = "collaboration/comments.rs"]
mod comments;
#[path = "collaboration/copies.rs"]
mod copies;
#[path = "collaboration/elsewhere.rs"]
mod elsewhere;
#[path = "collaboration/from_here.rs"]
mod from_here;
#[path = "collaboration/interrupted.rs"]
mod interrupted;
#[path = "collaboration/let_go.rs"]
mod let_go;
#[path = "collaboration/library.rs"]
mod library;
#[path = "collaboration/live.rs"]
mod live;
#[path = "collaboration/parted.rs"]
mod parted;
#[path = "collaboration/small_only.rs"]
mod small_only;
#[path = "collaboration/steps.rs"]
mod steps;
#[path = "collaboration/undone.rs"]
mod undone;
#[path = "collaboration/unmerged.rs"]
mod unmerged;

use pm_agents::inference::{PowermoveAccount, Session};
use pm_cloud_client::{
    Cloud,
    person::{Action, Keys, Person, Pretend},
    shared::{
        Account, Answers, Arrived, Pull, Pulled, Push, Pushed, Question, Reply, Sent, Shared,
        State, receive,
    },
    transfer::{Fetched, Transfer},
    wire::{ExtensionCloudId, ExtensionId, Sha256, Uuid, people::Project, sync::Download},
};
use pm_compat_runner::{
    cloud_transport::AccountTransport,
    shared_mac::{By, Here, OpenProject, Window, roomy},
};
use pm_ext_history::registry::{Registry, project_roots};
use pm_kernel::{
    Call, Caller, HistoryCall, KernelActor, KernelConfig, Request, Snapshot,
    persistence::DiskFormat,
    project_files::{SharedProjectFiles, Sources},
    project_fonts::{Axis, CarriedFonts, FontReport, ProjectFonts, SharedProjectFonts},
    session::{SessionHandle, SessionSource, ShellCall, ShellReply},
};
use pm_model::Document;
use pm_mcp::{extension_lock::ExtensionLock, project_extensions as uses};
use pm_project_history::{Keeper, ProjectHistory};
use pm_text::project_fonts::FontsLock;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
use steps::{Line, Steps, Watched};

/// The server, for as long as this lives.
struct World {
    server: Child,
    origin: &'static str,
}
impl World {
    fn start() -> Self {
        let cloud = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../cloud");
        let mut server = Command::new("bun")
            .args(["run", "test/collab-server.ts"])
            .current_dir(cloud)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("bun runs the server");
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let said: Value = serde_json::from_str(&line).expect("the server said where it is");
        let origin = said["origin"].as_str().unwrap().to_owned();
        Self {
            server,
            origin: Box::leak(origin.into_boxed_str()),
        }
    }
    /// Something a person would do elsewhere.
    fn does(&self, what: &str, body: Value) -> Value {
        let (at, body) = (self.origin.trim_start_matches("http://"), body.to_string());
        let mut stream = TcpStream::connect(at).unwrap();
        write!(
            stream,
            "POST /test/{what} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{what}: {answer}");
        serde_json::from_str(body).unwrap()
    }
    fn person(&self, name: &str, plan: Option<&str>) -> Who {
        let made = self.does("people", json!({ "name": name, "plan": plan }));
        let said = |field: &str| made[field].as_str().unwrap().to_owned();
        Who {
            account: Account {
                id: said("id"),
                name: said("name"),
            },
            email: said("email"),
            workspace: Uuid::new(said("workspaceId")).unwrap(),
            token: said("token"),
        }
    }
}
impl Drop for World {
    fn drop(&mut self) {
        drop(self.server.stdin.take());
        let _ = self.server.wait();
    }
}

#[derive(Clone)]
struct Who {
    account: Account,
    email: String,
    workspace: Uuid,
    token: String,
}
#[derive(Debug)]
struct SignedIn(&'static str, String);
impl PowermoveAccount for SignedIn {
    fn session(&self) -> Option<Session> {
        Some(Session {
            origin: self.0.into(),
            token: self.1.clone(),
        })
    }
}

/// The app's window, without one: an extension provides the effect
/// `<id>.look`.
struct Folders {
    profile: PathBuf,
    project: String,
    /// The small copies that came, by asset.
    small: Arc<Mutex<BTreeMap<String, PathBuf>>>,
    fonts: Arc<Fonts>,
}
/// The fonts of the one project that has any.
#[derive(Default)]
struct Fonts(Mutex<Option<FontsLock>>);
impl ProjectFonts for Fonts {
    fn opened(&self, _: u64, member: Option<&pm_model::Value>, _: &dyn Fn(&str) -> Option<Vec<u8>>) {
        if let Some(member) = member {
            let member = serde_json::from_str(&pm_model::json::to_canonical_string(member)).unwrap();
            *self.0.lock().unwrap() = Some(FontsLock::from_value(&member).0);
        }
    }
    fn carried(&self, doc_id: u64, _: &Arc<Document>, _: bool) -> Option<CarriedFonts> {
        let member = self.now(doc_id);
        member.is_some().then(|| CarriedFonts { member, ..Default::default() })
    }
    fn now(&self, _: u64) -> Option<pm_model::Value> {
        let lock = self.0.lock().unwrap();
        let text = lock.as_ref().map(|lock| lock.to_value().to_string());
        text.map(|text| pm_model::json::parse_bytes(text.as_bytes()).unwrap())
    }
    fn file(&self, _: &str) -> Option<Vec<u8>> {
        None
    }
    fn closed(&self, _: u64) {}
    fn look(&self, _: u64, _: &Document) -> Result<FontReport, String> {
        Ok(FontReport::default())
    }
    fn report(&self, _: u64) -> FontReport {
        FontReport::default()
    }
    fn families(&self, _: u64) -> Vec<String> {
        vec![]
    }
    fn accept(&self, _: u64, _: &str) {}
    fn axes(&self, _: u64, _: &str) -> Option<Vec<Axis>> {
        None
    }
}
fn lock(
    profile: &Path,
    project: &str,
    document: &Document,
    before: &Value,
) -> Result<ExtensionLock, String> {
    let mut roots = uses::library_roots(profile);
    roots.extend(project_roots(profile, project));
    let library = uses::installed(&roots);
    let owners = (library.keys())
        .map(|id| (("effect".to_owned(), format!("{id}.look")), id.clone()))
        .collect();
    let found = uses::Found {
        refs: document.root().map(uses::references).unwrap_or_default(),
        library,
        owners,
        builtins: Default::default(),
        unavailable: Default::default(),
    };
    found.lock(profile, project, before).map_err(|e| e.to_string())
}
/// The list a version was saved with.
fn list(history: &ProjectHistory, version: pm_ext_history::ObjectId) -> Value {
    let list = history.file(version, "extensions.lock").unwrap();
    list.map(|list| serde_json::from_slice(&list).unwrap()).unwrap_or_default()
}
impl Window for Folders {
    fn extensions(&self, project: &Snapshot, before: &Value) -> Result<ExtensionLock, String> {
        lock(&self.profile, &self.project, &project.document, before)
    }
    fn fonts(&self, _: u64, _: &Document) -> Option<FontsLock> {
        self.fonts.0.lock().unwrap().clone()
    }
    fn extensions_changed(&self) {}
    /// The start of a film stands in for its small copy, and a word for a
    /// sequence's. A sound gets the one the app makes, and nothing else any.
    fn small_copy(
        &self,
        source: &Path,
        going: &dyn Fn(f64) -> bool,
    ) -> Result<Option<PathBuf>, String> {
        let bytes = std::fs::read(source).map_err(|e| e.to_string())?;
        if !going(0.5) {
            return Err("It was stopped.".into());
        }
        let small = match &bytes[..] {
            [b'R', b'I', b'F', b'F', ..] => return small_only::small_sound(&self.profile, source),
            [b'f', b'i', b'l', b'm', ..] => &bytes[..6],
            _ if pm_model::shared_tree::Sequence::from_local(&bytes).is_some() => b"frames",
            _ => return Ok(None),
        };
        let copy = self.profile.join(format!("small-{}.mov", hash(&bytes)));
        fs::write(&copy, small).map_err(|e| e.to_string())?;
        Ok(Some(copy))
    }
    fn take_small(&self, copies: Vec<(String, PathBuf)>) {
        self.small.lock().unwrap().extend(copies);
    }
    fn files_arrived(&self) {}
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes))
}

/// One of someone's Macs, with a project open.
struct Desk {
    profile: PathBuf,
    here: Here,
    key: Arc<Pretend>,
    steps: Arc<Steps>,
    small: Arc<Mutex<BTreeMap<String, PathBuf>>>,
    _app: Arc<App>,
    _dir: Arc<tempfile::TempDir>,
}
/// The app on a Mac: one for all its windows, quit with the last of them.
struct App {
    actor: KernelActor,
    keeper: Arc<Keeper>,
    fonts: Arc<Fonts>,
}
/// A Mac: its profile outlives the projects opened on it.
#[derive(Clone)]
struct MacAt(
    Arc<tempfile::TempDir>,
    Who,
    &'static str,
    Arc<Pretend>,
    Arc<Mutex<Weak<App>>>,
    Arc<library::Own>,
    Keys,
);
impl MacAt {
    /// One that nobody approved yet.
    fn blank(world: &World, who: &Who) -> Self {
        Self::blank_on(world, who, tempfile::tempdir().unwrap())
    }
    fn blank_on(world: &World, who: &Who, disk: tempfile::TempDir) -> Self {
        let person = Arc::<Pretend>::default();
        let mac = Self(
            Arc::new(disk),
            who.clone(),
            world.origin,
            person.clone(),
            Arc::default(),
            Arc::default(),
            Keys { person, sync: Arc::new(Pretend::default()) },
        );
        mac.signed_in()
    }
    fn new(world: &World, who: &Who) -> Self {
        Self::on(world, who, tempfile::tempdir().unwrap())
    }
    /// With all it keeps in `disk`.
    fn on(world: &World, who: &Who, disk: tempfile::TempDir) -> Self {
        let mac = Self::blank_on(world, who, disk);
        mac.lets_itself_in(world);
        mac
    }
    /// With the code mailed to its person, typed here.
    fn lets_itself_in(&self, world: &World) {
        let cloud = self.cloud();
        let asked = self.person(&cloud).add("Mac").unwrap();
        cloud.send_mac_code(&asked.id).unwrap();
        let mail = world.does("code", json!({ "email": self.1.email }));
        cloud.confirm_mac(&asked.id, mail["code"].as_str().unwrap()).unwrap();
    }
    /// The same Mac with nothing of the app's on it but in `disk`.
    fn again(&self, disk: tempfile::TempDir) -> Self {
        let (app, keys) = (Arc::default(), self.6.clone());
        let mac = Self(Arc::new(disk), self.1.clone(), self.2, self.3.clone(), app, self.5.clone(), keys);
        mac.signed_in()
    }
    fn signed_in(self) -> Self {
        fs::create_dir_all(self.profile()).unwrap();
        let history = pm_ext_history::History::new(&self.profile());
        let held = history.lock().unwrap();
        Registry::change(&self.profile(), &held, |registry| {
            registry.sign_in(&self.1.account.id);
            Ok(())
        })
        .unwrap();
        self
    }
    fn profile(&self) -> PathBuf {
        self.0.path().join("profile")
    }
    fn cloud(&self) -> Cloud {
        self.watched(&Arc::default())
    }
    fn watched(&self, steps: &Arc<Steps>) -> Cloud {
        let account = Arc::new(SignedIn(self.2, self.1.token.clone()));
        let calls = AccountTransport::new(self.2, account, "99.0.0");
        let line = Line(library::Line(calls, self.5.clone()), steps.clone());
        Cloud::new(Arc::new(line)).from_mac(self.this())
    }
    fn person<'a>(&'a self, cloud: &'a Cloud) -> Person<'a> {
        Person {
            cloud,
            account: &self.1.account.id,
            keys: &self.6,
        }
    }
    fn file(&self, name: &str, project: &Value) -> PathBuf {
        let path = self.0.path().join(name);
        fs::write(&path, project.to_string()).unwrap();
        path
    }
    fn app(&self) -> Arc<App> {
        let mut running = self.4.lock().unwrap();
        if let Some(app) = running.upgrade() {
            return app;
        }
        let profile = self.profile();
        let (keeper, fonts) = (Keeper::start(&profile), Arc::<Fonts>::default());
        let home = profile.clone();
        keeper.ask_extensions(Box::new(move |project, _, document| {
            let history = ProjectHistory::open(&home, project).unwrap();
            let head = history.head().unwrap();
            let before = head.map(|head| list(&history, head)).unwrap_or_default();
            let lock = lock(&home, project, document, &before).unwrap();
            Some(pm_model::json::parse(&lock.json.to_string()).unwrap())
        }));
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(profile.join("journals")),
            project_files: Some(SharedProjectFiles(keeper.clone())),
            fonts: Some(SharedProjectFonts(fonts.clone())),
            ..Default::default()
        });
        let library = ShellCall::AttachLibrary {
            profile,
            format: DiskFormat::V1_2,
            electron_profile: None,
        };
        actor.handle().shell(library).wait().unwrap().unwrap();
        let app = Arc::new(App { actor, keeper, fonts });
        *running = Arc::downgrade(&app);
        app
    }
    fn open(&self, file: &Path) -> Desk {
        let (profile, app) = (self.profile(), self.app());
        let (kernel, keeper) = (app.actor.handle(), app.keeper.clone());
        let open = ShellCall::Open {
            id: pm_kernel::new_id("p"),
            source: SessionSource::File(file.to_owned()),
            electron_profile: None,
        };
        let session: SessionHandle = match kernel.shell(open).wait().unwrap().unwrap() {
            ShellReply::Opened { session, .. } => session,
            other => panic!("{other:?}"),
        };
        let published = kernel.published(&session.project).unwrap();
        let project = published.file_project.clone().unwrap();
        let steps = Arc::<Steps>::default();
        let small = Arc::<Mutex<BTreeMap<String, PathBuf>>>::default();
        let window = Arc::new(Folders {
            profile: profile.clone(),
            project: project.clone(),
            small: small.clone(),
            fonts: app.fonts.clone(),
        });
        Desk {
            here: Here {
                cloud: self.watched(&steps),
                account: self.1.account.clone(),
                keys: self.6.clone(),
                on: None,
                mac: OpenProject {
                    kernel,
                    session,
                    profile: profile.clone(),
                    project,
                    keeper,
                    window,
                },
                transfer: Transfer::default(),
            },
            key: self.3.clone(),
            steps,
            small,
            profile,
            _app: app,
            _dir: self.0.clone(),
        }
    }
    /// Opens a project of "Shared with You".
    fn join(&self, name: &str) -> Desk {
        let shared = self.cloud().shared_projects().unwrap();
        let found = shared.into_iter().find(|found| found.project.name == name).unwrap();
        self.fill(found.project)
    }
    /// Opens the file of a project that isn't on this Mac, and fills it.
    fn fill(&self, project: Project) -> Desk {
        let folder = self.0.path().join("Projects");
        let file = receive(&self.cloud(), &self.profile(), &project, &folder).unwrap().0;
        let desk = self.open(&file);
        assert!(desk.state().arriving);
        let pull = Pull { answers: &Answers::default() };
        let pulled = desk.here.shared(By::Person, |shared| shared.receive(&project, pull)).unwrap();
        assert!(matches!(pulled, Pulled::Done(_)), "{pulled:?}");
        assert!(!desk.state().arriving);
        // Asked for again, it is the file that is here.
        assert_eq!(receive(&self.cloud(), &self.profile(), &project, &folder).unwrap().0, file);
        desk
    }
    fn extension(&self, id: &str, files: &[(&str, &str)]) {
        let folder = self.profile().join("extensions").join(id);
        fs::create_dir_all(&folder).unwrap();
        let manifest = json!({ "id": id, "name": id, "version": "1.0.0", "entry": "index.js", "api": 3 });
        fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
        for (name, text) in files {
            fs::write(folder.join(name), text).unwrap();
        }
    }
}

impl Desk {
    fn project(&self) -> Value {
        let published = self.here.mac.kernel.published(&self.here.mac.session.project).unwrap();
        let value = published.snapshot.root().unwrap().to_value();
        serde_json::from_str(&pm_model::json::to_canonical_string(&value)).unwrap()
    }
    /// What the app does for the person, each request and each call of the
    /// project's window a step of [`Steps`].
    fn shared<T: Send>(
        &self,
        work: impl FnOnce(&Shared<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        let Here { cloud, account, keys, on, mac, transfer } = &self.here;
        roomy(|| {
            work(&Shared {
                cloud,
                profile: &self.profile,
                account,
                person: Some(Person { cloud, account: &account.id, keys }),
                history: ProjectHistory::open(&self.profile, &mac.project)?,
                on: on.clone(),
                mac: &Watched(mac, &self.steps),
                transfer,
            })
        })
        .unwrap()
    }
    /// One undo step of the person's.
    fn edit(&self, change: impl FnOnce(&mut Value)) {
        let mac = &self.here.mac;
        let mut project = self.project();
        change(&mut project);
        let at = mac.kernel.published(&mac.session.project).unwrap();
        let call = Call::TakeShared {
            file_project: None,
            project: pm_model::json::parse_bytes(project.to_string().as_bytes()).unwrap(),
            label: "Edit".into(),
            fonts: None,
            expected_revision: at.snapshot.revision,
            expected_document: at.snapshot.doc_id,
        };
        let request = Request::new(Caller::native(), call);
        let done = mac.kernel.call_blocking(&mac.session.project, request).unwrap();
        assert!(matches!(done.reply, pm_kernel::Reply::Applied { .. }), "{:?}", done.reply);
    }
    fn does(&self, history: HistoryCall) {
        let mac = &self.here.mac;
        let request = Request::new(Caller::native(), Call::History(history));
        mac.kernel.call_blocking(&mac.session.project, request).unwrap();
    }
    /// What importing files of the person's into it says of them: those it
    /// links to, and those it keeps.
    fn brings(&self, links: &[&Path], kept: &[&[u8]]) {
        let sequence = |bytes: &&&[u8]| bytes.starts_with(pm_model::shared_tree::Sequence::LOCAL);
        let sources = Sources {
            links: links.iter().map(|path| path.to_path_buf()).collect(),
            originals: kept.iter().map(|bytes| hash(bytes)).collect(),
            sequences: kept.iter().filter(sequence).map(|bytes| hash(bytes)).collect(),
        };
        let mac = &self.here.mac;
        mac.kernel.brought(&mac.session.project, &sources);
    }
    fn undo_label(&self) -> Option<String> {
        let mac = &self.here.mac;
        mac.kernel.published(&mac.session.project).unwrap().history.undo_label.clone()
    }
    fn history(&self) -> ProjectHistory {
        ProjectHistory::open(&self.profile, &self.here.mac.project).unwrap()
    }
    fn try_push(&self, answers: &Answers, workspace: Option<&Uuid>) -> Pushed {
        let push = Push { answers, workspace };
        // From a dispatch worker, as in the app.
        std::thread::scope(|scope| {
            let worker = std::thread::Builder::new().stack_size(512 << 10);
            let push = || self.shared(|shared| shared.push(push));
            worker.spawn_scoped(scope, push).unwrap().join().unwrap().unwrap()
        })
    }
    /// Pushes, answering yes to whatever `yes` says is fine to agree to.
    fn push_as(&self, workspace: Option<&Uuid>, mut yes: impl FnMut(&Question) -> Option<Reply>) -> Sent {
        let mut answers = Answers::default();
        for _ in 0..8 {
            match self.try_push(&answers, workspace) {
                Pushed::Done(sent) => return sent,
                Pushed::Ask(asked) => {
                    let reply = yes(&asked.question)
                        .unwrap_or_else(|| panic!("asked {:?}", asked.question));
                    answers.replies.insert(asked.id, reply);
                }
                other => panic!("{other:?}"),
            }
        }
        panic!("asked again and again")
    }
    fn push(&self) -> Sent {
        self.push_as(None, |_| None)
    }
    fn try_pull(&self, answers: &Answers) -> Pulled {
        self.shared(|shared| shared.pull(Pull { answers })).unwrap()
    }
    fn pull(&self) -> Arrived {
        match self.try_pull(&Answers::default()) {
            Pulled::Done(arrived) => arrived,
            other => panic!("{other:?}"),
        }
    }
    fn state(&self) -> State {
        self.here.shared(By::Person, |shared| shared.check()).unwrap().unwrap()
    }
    fn extension(&self, id: &str, file: &str) -> String {
        let mut roots = uses::library_roots(&self.profile);
        roots.extend(project_roots(&self.profile, &self.here.mac.project));
        let found = &uses::installed(&roots)[id];
        fs::read_to_string(found.directory.join(file)).unwrap()
    }
    fn change_extension(&self, id: &str, file: &str, text: &str) {
        let mut roots = uses::library_roots(&self.profile);
        roots.extend(project_roots(&self.profile, &self.here.mac.project));
        fs::write(uses::installed(&roots)[id].directory.join(file), text).unwrap();
    }
    /// Records what was edited, as the app does by itself within seconds.
    fn keep_edits(&self) {
        let history = pm_ext_history::History::new(&self.profile);
        let _lock = history.lock().unwrap();
        for (id, folder) in pm_ext_history::registry::outside_folders(&self.profile) {
            history.record_folder(&pm_ext_history::key(&folder, &id), &folder).unwrap();
        }
    }
    /// It runs with nothing of this Mac's in reach.
    fn confined(&self, id: &str) -> bool {
        let registry = Registry::read(&self.profile).unwrap();
        registry.outside(&self.here.mac.project).iter().any(|x| x.id == id && x.sandboxed)
    }
    fn link(&self) -> Uuid {
        self.here.shared(By::Person, |shared| shared.link()).unwrap().unwrap().project
    }
    fn file(&self) -> PathBuf {
        self.history().sidecar().unwrap().file.unwrap().path
    }
    fn share_with(&self, mac: &MacAt, guest: &MacAt) {
        let project = self.link();
        let cloud = mac.cloud();
        let shown = cloud.exposure(&project).unwrap();
        let extensions: Vec<_> = shown.open.iter().map(|x| x.id.clone()).collect();
        let invite = Action::InviteToProject {
            project: project.clone(),
            to: guest.1.email.clone(),
            extensions: extensions.clone(),
        };
        let yes = mac.person(&cloud).yes(&invite, "invite them").unwrap();
        cloud.invite_to_project(&project, &guest.1.email, &extensions, yes).unwrap();
        let theirs = guest.cloud();
        for invite in theirs.invites().unwrap() {
            let accept = Action::AcceptInvite {
                invite: invite.id.clone(),
            };
            let yes = guest.person(&theirs).yes(&accept, "join").unwrap();
            theirs.accept_invite(&invite.id, yes).unwrap();
        }
        // What the project uses is theirs to read once a member says so.
        let shown = cloud.exposure(&project).unwrap();
        if !shown.extensions.is_empty() {
            self.here.shared(By::Person, |shared| shared.expose(&shown)).unwrap();
        }
    }
}

fn layer(id: &str, effect: Option<&str>) -> Value {
    let fx: Vec<Value> =
        effect.iter().map(|id| json!({ "id": format!("fx-{id}"), "type": id, "on": true, "p": {} })).collect();
    json!({
        "id": id, "name": id, "type": "solid", "from": 0, "dur": 5, "parent": null, "p": {}, "fx": fx,
        "masks": [], "d": { "color": "#336699" },
    })
}
fn project(id: &str, layers: &[Value]) -> Value {
    json!({
        "id": id, "name": id, "compId": "main", "compName": "Main", "w": 320, "h": 180, "fps": 30,
        "dur": 5, "bg": "#000000", "layers": layers, "assets": {}, "comps": {},
    })
}
/// Those of the one composition, as an open project keeps them.
fn layers(project: &mut Value) -> &mut Value {
    &mut project["comps"]["main"]["layers"]
}
fn names(project: &Value) -> BTreeMap<String, String> {
    let said = |v: &Value| v.as_str().unwrap().to_owned();
    (project["comps"]["main"]["layers"].as_array().unwrap().iter()).map(|l| (said(&l["id"]), said(&l["name"]))).collect()
}
/// What the two would draw from: the edit without what is each Mac's own.
fn drawn(desk: &Desk) -> Value {
    let mut project = desk.project();
    // Whose files they are is where they are; what is in them is the same.
    // Only the other's messages say whose they are.
    for thread in project["comments"].as_array_mut().into_iter().flatten() {
        for file in thread["files"].as_array_mut().into_iter().flatten() {
            file.as_object_mut().unwrap().retain(|name, _| name != "sha256" && name != "length");
        }
        for message in thread["messages"].as_array_mut().into_iter().flatten() {
            message.as_object_mut().unwrap().remove("name");
        }
    }
    let project = pm_model::json::parse_bytes(project.to_string().as_bytes()).unwrap();
    let facts = pm_model::shared_tree::Facts { id: Some("shared".into()), ..Default::default() };
    let files = pm_model::shared_tree::split_with(&project, &facts).unwrap().files;
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    files.into_iter().map(|(name, bytes)| (name, json!(text(bytes)))).collect()
}
/// The two would draw the same; says where they wouldn't.
fn same(one: &Desk, two: &Desk) {
    let (one, two) = (drawn(one), drawn(two));
    let (one, two) = (one.as_object().unwrap(), two.as_object().unwrap());
    let all: BTreeSet<_> = one.keys().chain(two.keys()).collect();
    let apart = all.into_iter().filter(|name| one.get(*name) != two.get(*name));
    let shown = |side: &serde_json::Map<String, Value>, name: &str, at: usize| match side.get(name) {
        Some(text) => text.as_str().unwrap().chars().skip(at.saturating_sub(80)).take(240).collect(),
        None => "isn't there".to_owned(),
    };
    let apart: Vec<_> = apart
        .map(|name| {
            let text = |side: &serde_json::Map<String, Value>| {
                side.get(name).and_then(Value::as_str).unwrap_or_default().to_owned()
            };
            let at = text(one).chars().zip(text(two).chars()).take_while(|(a, b)| a == b).count();
            format!("{name}:\n  {}\n  {}", shown(one, name, at), shown(two, name, at))
        })
        .collect();
    assert!(apart.is_empty(), "{} files differ\n{}", apart.len(), apart[..apart.len().min(6)].join("\n"));
}
/// Someone's own first push: their extensions join nobody's library.
fn yes_to_guests(question: &Question) -> Option<Reply> {
    matches!(question, Question::GuestsRead(_)).then_some(Reply::Yes)
}

/// Two people on one project of the first's, who has pushed it.
struct Pair {
    world: World,
    sam: MacAt,
    ada: MacAt,
    one: Desk,
    two: Desk,
}
fn pair(name: &str, layers: &[Value], prepare: impl FnOnce(&MacAt)) -> Pair {
    pair_on(tempfile::tempdir().unwrap(), name, layers, prepare)
}
/// With all of the second's in `disk`.
fn pair_on(
    disk: tempfile::TempDir,
    name: &str,
    layers: &[Value],
    prepare: impl FnOnce(&MacAt),
) -> Pair {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::on(&world, &world.person("Ada", None), disk);
    prepare(&sam);
    let one = sam.open(&sam.file(&format!("{name}.pmv"), &project(name, layers)));
    one.push_as(Some(&sam.1.workspace), |_| None);
    one.share_with(&sam, &ada);
    let two = ada.join(name);
    assert!(matches!(two.try_pull(&Answers::default()), Pulled::Nothing));
    Pair { world, sam, ada, one, two }
}

#[test]
fn edits_on_both_sides_merge() {
    let p = pair("film", &[layer("a", None), layer("b", None)], |_| {});
    same(&p.one, &p.two);

    p.one.edit(|project| layers(project)[0]["name"] = json!("Sam's"));
    p.two.edit(|project| layers(project)[1]["name"] = json!("Ada's"));
    p.one.push();
    // Ada is told, and has to pull before pushing.
    let state = p.two.state();
    assert_eq!((state.behind.count(), state.behind.by.iter().map(|who| who.name.as_str()).collect::<Vec<_>>()), (1, vec!["Sam"]));
    assert!(matches!(p.two.try_push(&Answers::default(), None), Pushed::PullFirst));
    let arrived = p.two.pull();
    assert_eq!(arrived.label, "Pulled changes from Sam");
    assert_eq!(p.two.undo_label().as_deref(), Some("Pulled changes from Sam"));
    p.two.push();
    p.one.pull();
    for desk in [&p.one, &p.two] {
        let names = names(&desk.project());
        assert_eq!((&*names["a"], &*names["b"]), ("Sam's", "Ada's"));
        assert_eq!((desk.state().ahead, desk.state().behind.count()), (0, 0));
    }
    same(&p.one, &p.two);
    assert_eq!(p.one.history().head().unwrap(), p.two.history().head().unwrap());

    // Back and forth with nothing new makes nothing new.
    let head = p.one.history().head().unwrap();
    for _ in 0..10 {
        for desk in [&p.one, &p.two] {
            assert!(matches!(desk.try_pull(&Answers::default()), Pulled::Nothing));
            assert!(matches!(desk.try_push(&Answers::default(), None), Pushed::Nothing));
            assert_eq!(desk.history().head().unwrap(), head);
        }
    }
}

#[test]
fn the_same_thing_changed_twice_waits_for_an_answer() {
    let p = pair("clash", &[layer("a", None)], |_| {});
    p.one.edit(|project| layers(project)[0]["name"] = json!("Sam's"));
    p.two.edit(|project| layers(project)[0]["name"] = json!("Ada's"));
    p.one.push();
    let before = (p.two.project(), p.two.undo_label());
    let Pulled::Ask(asked) = p.two.try_pull(&Answers::default()) else {
        panic!("no question")
    };
    assert_eq!((p.two.project(), p.two.undo_label()), before);
    let Question::Conflicts(conflicts) = asked.question else {
        panic!("{asked:?}")
    };
    let [conflict] = &conflicts.project[..] else {
        panic!("{conflicts:?}")
    };
    // An agent is shown both, and settles it as a person would.
    let tool = |name: &str, args: Value| {
        p.two.here
            .shared(By::Agent, |shared| {
                Ok(pm_compat_runner::shared_tools::call(shared, name, &args).unwrap())
            })
            .unwrap()
    };
    let shown = tool("pull_project", json!({}));
    assert_eq!(shown["status"], "conflicts");
    assert_eq!(shown["conflicts"]["project"][0]["theirs"], "Sam's");
    let done = tool("pull_project", json!({ "project": { &conflict.id: "theirs" } }));
    assert_eq!(done["status"], "pulled", "{done}");
    assert_eq!(names(&p.two.project())["a"], "Sam's");
    assert_eq!(tool("project_history", json!({ "op": "status" }))["behind"]["changes"], 0);
    // Sam has all of that already, so there is nothing to pull.
    p.two.push();
    let state = p.one.state();
    assert_eq!((state.ahead, state.behind.count()), (0, 0));
    assert_eq!(p.one.history().head().unwrap(), p.two.history().head().unwrap());
    assert!(matches!(p.one.try_pull(&Answers::default()), Pulled::Nothing));
    p.one.edit(|project| layers(project)[0]["name"] = json!("Sam's again"));
    p.one.push();
    p.two.pull();
    same(&p.one, &p.two);

    // It can tell whose the name is, and what there was before the pull.
    let history = p.two.history();
    let versions = |args: Value| pm_compat_runner::shared_tools::versions(&history, &args).unwrap();
    let of_layer = versions(json!({ "layer": "a", "limit": 1 }));
    let [last] = &of_layer["versions"].as_array().unwrap()[..] else { panic!("{of_layer}") };
    assert_eq!((&last["author"], &last["changed"], &of_layer["more"]), (&json!("Sam"), &json!(["Name"]), &json!(true)));
    let all = versions(json!({}));
    let before = all["versions"].as_array().unwrap().iter().find(|version| version["id"] == done["before"]);
    assert_eq!(before.unwrap()["author"], "Ada", "{all}");
    let id = pm_ext_history::ObjectId::from_hex(done["before"].as_str().unwrap().as_bytes()).unwrap();
    let was = history.files(id).unwrap();
    assert!(was.iter().any(|(path, file)| path.ends_with("/a.json") && String::from_utf8_lossy(file).contains("Ada's")));
}

#[test]
fn an_extension_travels_and_a_guests_change_waits_for_a_member() {
    let glow = |mac: &MacAt| {
        mac.extension("glow", &[("index.js", "// one\n\n\n\n// two\n"), ("notes.txt", "Sam")]);
        // Used by nothing: nobody else's business.
        mac.extension("diary", &[("index.js", "// mine")]);
    };
    let p = pair("looks", &[layer("a", Some("glow.look"))], glow);
    assert_eq!(p.two.extension("glow", "index.js"), "// one\n\n\n\n// two\n");
    assert!(!p.ada.profile().join("extensions/diary").exists());
    assert!(!p.two.confined("glow"));

    // Sam goes on; Ada gets it without being asked to trust anything.
    p.sam.extension("glow", &[("index.js", "// one, better\n\n\n\n// two\n")]);
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    assert_eq!(p.two.extension("glow", "index.js"), "// one, better\n\n\n\n// two\n");
    assert!(!p.two.confined("glow"));

    // Ada changes it: hers is the project's, not Sam's Library's.
    p.two.change_extension("glow", "index.js", "// one, better\n\n\n\n// two, brighter\n");
    p.two.keep_edits();
    use pm_cloud_client::shared::Sends;
    let going = |desk: &Desk| -> Vec<_> { desk.state().going.into_iter().map(|one| (one.id.to_string(), one.what)).collect() };
    assert_eq!((p.two.state().ahead, going(&p.two)), (1, vec![("glow".to_owned(), Sends::Edited)]));
    p.two.push();
    assert_eq!((p.two.state().ahead, going(&p.two)), (0, vec![]));
    p.one.pull();
    assert_eq!((p.one.state().ahead, p.one.state().behind.count()), (0, 0));
    let library = p.sam.profile().join("extensions/glow/index.js");
    assert_eq!(fs::read_to_string(&library).unwrap(), "// one, better\n\n\n\n// two\n");
    assert_eq!(p.one.extension("glow", "index.js"), "// one, better\n\n\n\n// two, brighter\n");
    // Until someone here has read it, it reaches nothing of Sam's.
    assert!(p.one.confined("glow") && !p.two.confined("glow"));
    let waiting = p.one.state().guests_changes;
    let [(id, ..)] = &waiting[..] else {
        panic!("{waiting:?}")
    };
    // Sam's agent can read it and no more.
    let agent = |name: &str, args: Value| {
        p.one.here.shared(By::Agent, |shared| Ok(pm_compat_runner::shared_tools::call(shared, name, &args).unwrap()))
    };
    let read = agent("project_history", json!({ "op": "guestChanges" })).unwrap();
    let change = &read["changes"][0];
    assert_eq!((&change["extension"], &change["by"]), (&json!("glow"), &json!(["Ada"])));
    assert_eq!(change["files"].as_array().unwrap().len(), 1, "{read}");
    let diff = change["files"][0]["diff"].as_str().unwrap();
    assert!(diff.contains("- // two\n+ // two, brighter\n"), "{diff}");
    assert!(p.one.confined("glow"));
    // Sam reads it and adds it.
    let settle = |answers: &Answers| {
        p.one.here.shared(By::Person, |shared| shared.add_guest_change(id, answers)).unwrap()
    };
    use pm_cloud_client::shared::Settled;
    let mut answers = Answers::default();
    while let Settled::Ask(asked) = settle(&answers) {
        assert!(answers.replies.insert(asked.id, Reply::Yes).is_none());
    }
    assert_eq!(fs::read_to_string(&library).unwrap(), "// one, better\n\n\n\n// two, brighter\n");
    assert!(!p.one.confined("glow"));
    // The others get it from Sam's library with a push, which the count says.
    assert_eq!((p.one.state().ahead, going(&p.one)), (1, vec![("glow".to_owned(), Sends::LetGo)]));
    p.one.push();
    p.two.pull();
    assert_eq!((p.one.state().ahead, p.two.state().ahead), (0, 0));
    // Ada edits what the project holds of hers once more.
    p.two.change_extension("glow", "index.js", "// three");
    p.two.push();
    p.two.change_extension("glow", "index.js", "// four");
    p.two.keep_edits();
    assert_eq!(p.two.state().ahead, 1);
}

/// Their picture is everyone's again; what they made of it stays in the
/// extension's history.
#[test]
fn a_guests_change_a_member_undid_leaves_the_guests_mac_too() {
    let p = pair("undone", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    });
    let waiting = || p.one.state().guests_changes[0].0.clone();
    let undo = || {
        p.one.pull();
        let id = waiting();
        p.one.here.shared(By::Person, |shared| shared.use_newest(&id)).unwrap();
    };
    let holds = || !p.sam.cloud().refs(&p.one.link()).unwrap().held.is_empty();
    let versions = |text: &str| {
        let registry = Registry::read(&p.two.profile).unwrap();
        let outside = registry.outside(&p.two.here.mac.project);
        let folder = outside.into_iter().find(|x| x.id == "glow").unwrap().folder;
        let key = pm_ext_history::key(&folder, "glow");
        let history = pm_ext_history::History::new(&p.two.profile);
        let had = |tree| history.files(&key, tree).unwrap()["index.js"].data == text.as_bytes();
        history.log(&key, 50).unwrap().iter().filter(|version| had(version.tree)).count()
    };
    let hers = "// one\n\n\n\n// two, Ada's\n";
    p.two.change_extension("glow", "index.js", hers);
    p.two.push();
    undo();
    p.one.push();
    assert!(!holds());
    let arrived = p.two.pull();
    assert_eq!(arrived.extensions.iter().map(|(x, _)| x.id.as_str()).collect::<Vec<_>>(), ["glow"]);
    assert_eq!(p.two.extension("glow", "index.js"), "// one\n\n\n\n// two\n");
    assert!(!p.two.confined("glow"));
    assert!(versions(hers) > 0);
    assert!(matches!(p.two.try_push(&Answers::default(), None), Pushed::Nothing));

    // The library went on meanwhile: what it has now, without hers.
    p.two.change_extension("glow", "index.js", hers);
    p.two.push();
    undo();
    p.sam.extension("glow", &[("index.js", "// one, Sam's\n\n\n\n// two\n")]);
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    assert_eq!(p.two.extension("glow", "index.js"), "// one, Sam's\n\n\n\n// two\n");

    // She went on from it before she knew: that is hers to push or not.
    p.two.change_extension("glow", "index.js", "// one, Sam's\n\n\n\n// two, Ada's\n");
    p.two.push();
    undo();
    p.one.push();
    let more = "// one, Sam's\n\n\n\n// two, Ada's, better\n";
    p.two.change_extension("glow", "index.js", more);
    p.two.pull();
    assert_eq!(p.two.extension("glow", "index.js"), more);
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.extension("glow", "index.js"), more);
    assert!(holds() && p.one.confined("glow"));
}

/// What a guest brings from their own Library is the project's copy of it,
/// whatever else they do with theirs.
#[test]
fn an_extension_a_guest_brings_is_the_projects_and_waits_for_a_member() {
    let p = pair("brought", &[layer("a", None)], |_| {});
    p.ada.extension("rig", &[("index.js", "// Ada's")]);
    p.two.edit(|project| layers(project)[0] = layer("a", Some("rig.look")));
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.extension("rig", "index.js"), "// Ada's");
    assert!(p.one.confined("rig") && !p.two.confined("rig"));
    let held = p.sam.cloud().refs(&p.one.link()).unwrap().held;
    let registry = Registry::read(&p.ada.profile()).unwrap();
    let own = registry.find(&p.ada.profile().join("extensions/rig")).unwrap().cloud_id;
    assert!(matches!(&held[..], [rig] if rig.guests.named().len() == 1 && rig.id.as_str() != own), "{held:?}");
    // Changed there, it goes on from the project's.
    p.two.change_extension("rig", "index.js", "// Ada's, better");
    p.two.push();
    p.one.pull();
    assert_eq!(p.one.extension("rig", "index.js"), "// Ada's, better");
    assert!(p.one.confined("rig"));
    assert_eq!(fs::read_to_string(p.ada.profile().join("extensions/rig/index.js")).unwrap(), "// Ada's");
}

/// Kit's version has Ada's change in it: Kit's own Macs trust Kit, not Ada.
#[test]
fn a_version_with_another_guests_change_in_it_is_confined_on_its_authors_macs_too() {
    let p = pair("both", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    });
    let who = p.world.person("Kit", None);
    let kit = MacAt::new(&p.world, &who);
    p.one.share_with(&p.sam, &kit);
    p.two.change_extension("glow", "index.js", "// one, Ada's\n\n\n\n// two\n");
    p.two.push();
    let three = kit.join("both");
    assert!(three.confined("glow"));
    three.change_extension("glow", "index.js", "// one, Ada's\n\n\n\n// two, Kit's\n");
    three.push();
    assert!(three.confined("glow"));

    let refs = kit.cloud().refs(&three.link()).unwrap();
    let mut names: Vec<_> = refs.held[0].guests.named().iter()
        .map(|by| by.user.as_ref().unwrap().name.clone())
        .collect();
    names.sort();
    assert_eq!(names, ["Ada", "Kit"]);
    let desk = MacAt::new(&p.world, &who).join("both");
    assert_eq!(desk.extension("glow", "index.js"), "// one, Ada's\n\n\n\n// two, Kit's\n");
    assert!(desk.confined("glow"));
}

#[test]
fn what_an_extension_needs_comes_with_it_and_nothing_else_can_be_reached() {
    let needs = json!({
        "id": "glow", "name": "glow", "version": "1.0.0", "entry": "index.js", "api": 3, "dependsOn": ["rig"],
    });
    let needs = needs.to_string();
    let p = pair("show", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// glow"), ("manifest.json", &needs)]);
        mac.extension("rig", &[("index.js", "// rig")]);
        mac.extension("diary", &[("index.js", "// mine")]);
    });
    // The project names only Glow.
    assert_eq!(p.two.extension("rig", "index.js"), "// rig");

    // Sam's other project is in the same workspace, with an extension of its
    // own and a clip.
    let clip = p.sam.0.path().join("clip.bin");
    fs::write(&clip, b"Sam's own clip").unwrap();
    let mut made = project("private", &[layer("a", Some("diary.look"))]);
    made["assets"]["clip"] = json!({ "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": 14 });
    let private = p.sam.open(&p.sam.file("private.pmv", &made));
    private.push_as(Some(&p.sam.1.workspace), |question| {
        matches!(question, Question::FromHere(_)).then_some(Reply::Yes)
    });
    let (private, show) = (private.link(), p.one.link());
    let refs = p.sam.cloud().refs(&private).unwrap();
    let diary = refs.extensions.iter().find(|line| line.extension_id.as_str() == "diary").unwrap();
    let theirs = p.ada.cloud();
    assert!(theirs.refs(&private).is_err());
    assert!(theirs.refs(&show).unwrap().extensions.iter().all(|line| line.id != diary.id));
    // Knowing the names gives nothing, by either project.
    let wanted = [diary.commit, refs.project.as_ref().unwrap().commit];
    let clip = [Sha256::new(hash(b"Sam's own clip")).unwrap()];
    let sent = p.sam.cloud().downloads(&private, &clip).unwrap();
    assert!(matches!(sent[..], [Download::Stored { .. }]), "{sent:?}");
    for project in [&private, &show] {
        for object in wanted {
            assert!(theirs.list_objects(project.into(), &[object], &[]).is_err());
            assert!(theirs.fetch_objects(project.into(), &[object], 1 << 20, &mut |_| true).is_err());
        }
        let history = theirs.extension_history(project, &diary.id, None);
        assert!(history.is_ok_and(|page| page.commits.is_empty()) || *project == private);
        assert!(theirs.extension_history(&private, &diary.id, None).is_err());
        let found = theirs.downloads(project, &clip);
        assert!(!matches!(found.as_deref(), Ok([Download::Stored { .. }])), "{found:?}");
    }
}

#[test]
fn an_edited_store_extension_is_said_to_be_and_never_sent() {
    let p = pair("bought", &[layer("a", Some("glow.look"))], |mac| {
        let marker = r#"{"repoId":"r1","releaseId":"rel1"}"#;
        mac.extension("glow", &[("index.js", "// the Store's"), (uses::STORE_MARKER, marker)]);
    });
    assert!(p.one.here.cloud.refs(&p.one.link()).unwrap().extensions.is_empty());
    let history = pm_ext_history::History::new(&p.sam.profile());
    let release = history.head("store-r1~glow").unwrap().unwrap().id;
    history.set_tag("store-r1~glow", "1.0.0", release).unwrap();
    p.one.change_extension("glow", "index.js", "// edited by Sam");
    p.one.edit(|project| project["name"] = json!("Bought"));
    p.one.push();
    let arrived = p.two.pull();
    let [glow] = &arrived.store[..] else { panic!("{arrived:?}") };
    assert_eq!((&*glow.repo, &*glow.id, glow.edited), ("r1", "glow", true));
    assert!(p.one.here.cloud.refs(&p.one.link()).unwrap().extensions.is_empty());
}

#[test]
fn nothing_secret_leaves() {
    let secret = format!("const key = 'sk_live_{}';\n", "a1B2".repeat(6));
    let p = pair("quiet", &[layer("a", None)], |_| {});
    // Nor in what the project is made of.
    let clip = p.sam.0.path().join("clip.bin");
    fs::write(&clip, [b"\0\x01clip", secret.as_bytes()].concat()).unwrap();
    let was = p.one.project();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| {
        let size = fs::metadata(&clip).unwrap().len();
        project["assets"]["clip"] =
            json!({ "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": size });
    });
    let Pushed::Ask(asked) = p.one.try_push(&Answers::default(), None) else {
        panic!("sent")
    };
    let Question::Secrets(found) = asked.question else { panic!("{:?}", asked.question) };
    assert_eq!((&*found[0].file, found[0].latest), ("clip.bin", true));
    p.one.edit(|project| *project = was);
    p.one.push_as(None, |question| {
        matches!(question, Question::Secrets(_)).then_some(Reply::LatestOnly)
    });

    p.sam.extension("glow", &[("index.js", &secret)]);
    p.one.edit(|project| layers(project)[0] = layer("a", Some("glow.look")));
    let Pushed::Ask(asked) = p.one.try_push(&Answers::default(), None) else {
        panic!("sent")
    };
    assert!(matches!(asked.question, Question::Secrets(ref found) if found[0].latest));
    // Yes is no answer to it.
    let mut answers = Answers::default();
    answers.replies.insert(asked.id, Reply::Yes);
    assert!(matches!(p.one.try_push(&answers, None), Pushed::Ask(_)));

    // Taken out, the old version still has it: only the newest is sent.
    p.sam.extension("glow", &[("index.js", "const key = settings.key;\n")]);
    p.one.edit(|project| project["name"] = json!("Quieter"));
    p.one.push_as(None, |question| match question {
        Question::Secrets(found) => {
            assert!(found.iter().all(|secret| !secret.latest));
            Some(Reply::LatestOnly)
        }
        other => yes_to_guests(other),
    });
    p.two.pull();
    let history = pm_ext_history::History::new(&p.ada.profile());
    for key in history.keys() {
        for version in history.log(&key, 100).unwrap() {
            for (name, file) in history.files(&key, version.tree).unwrap() {
                assert!(!String::from_utf8_lossy(&file.data).contains("sk_live"), "{name}");
            }
        }
    }
}

#[test]
fn a_file_goes_whole_or_not_at_all() {
    let p = pair("footage", &[layer("a", None)], |_| {});
    // Larger than one part of an upload.
    let bytes: Vec<u8> = (0..20_000_000_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let clip = p.sam.0.path().join("clip.bin");
    fs::write(&clip, &bytes).unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| {
        project["assets"]["clip"] = json!({
            "id": "clip", "name": "clip.bin", "kind": "video", "path": clip, "size": bytes.len(),
        });
    });
    // The network drops a part, then a push; each is tried again.
    p.world.does("spoil", json!({ "path": "/uploads/", "times": 1, "how": "busy" }));
    p.one.push();
    // A download arrives changed, another half: neither is ever kept.
    p.world.does("spoil", json!({ "path": "/media/", "times": 1, "how": "bytes" }));
    p.world.does("spoil", json!({ "path": "/media/", "times": 1, "how": "cut" }));
    let mut arrived = p.two.pull();
    if !arrived.files.is_empty() {
        p.two.try_pull(&Answers::default());
        arrived.files.clear();
    }
    let asset = p.two.project()["assets"]["clip"].clone();
    let path = asset["sourcePath"].as_str().unwrap_or_else(|| panic!("{asset}"));
    assert!(fs::read(path).unwrap() == bytes);

    // Sam's own file stays the one Sam's project uses, also while its disk is
    // away, and never comes back down.
    let away = clip.with_extension("away");
    for gone in [false, true] {
        if gone {
            fs::rename(&clip, &away).unwrap();
        }
        p.two.edit(|project| project["name"] = json!(format!("Ada's, {gone}")));
        p.two.push();
        assert!(p.one.pull().files.is_empty());
        assert_eq!(p.one.project()["assets"]["clip"]["path"], json!(clip));
        assert!(p.one.project()["assets"]["clip"]["sourcePath"].is_null());
        assert!(!p.sam.profile().join("media-cache").exists());
    }
}

/// Footage plays from a small copy until all of it is here, or for good where
/// the originals stay with whoever has them.
#[test]
fn small_copies_come_first() {
    use pm_model::shared_tree;
    let p = pair("rushes", &[layer("a", None)], |_| {});
    let shot = |id: &str, bytes: &str| {
        let path = p.sam.0.path().join(format!("{id}.mov"));
        fs::write(&path, bytes).unwrap();
        p.one.brings(&[&path], &[]);
        json!({ "id": id, "name": format!("{id}.mov"), "kind": "video", "sourcePath": path, "size": bytes.len() })
    };
    // One the app retained, as its importer does, and one linked to.
    let retained = p.sam.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    let kept = "film two, kept by the app";
    fs::write(retained.join(hash(kept.as_bytes())), kept).unwrap();
    p.one.brings(&[], &[kept.as_bytes()]);
    p.one.edit(|project| {
        project["assets"]["linked"] = shot("linked", "film one, all of it");
        project["assets"]["kept"] =
            json!({ "id": "kept", "name": "kept.mov", "kind": "video", "originalVersion": "v1" });
        project["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash(kept.as_bytes()), "length": kept.len(), "mime": "video/quicktime" } },
        });
    });
    assert_eq!(p.one.push().versions, 1);
    assert_eq!(p.two.pull().files, []);
    let linked = || {
        let path = p.two.project()["assets"]["linked"]["sourcePath"].as_str().unwrap().to_owned();
        assert!(Path::new(&path).starts_with(p.ada.profile()), "{path}");
        fs::read_to_string(path).ok()
    };
    let retained = || {
        let mac = &p.two.here.mac;
        let known = mac.kernel.published(&mac.session.project).unwrap().media.get("v1").is_some();
        assert_eq!(known, p.ada.profile().join("media/retained").join(hash(kept.as_bytes())).is_file());
        known
    };
    assert_eq!((linked(), retained()), (None, false));
    let rest = || p.two.here.shared(By::Person, |shared| shared.fetch_rest(&BTreeSet::new())).unwrap();
    assert_eq!(rest(), []);
    assert_eq!((linked().as_deref(), retained()), (Some("film one, all of it"), true));
    let small = |id: &str| fs::read_to_string(&p.two.small.lock().unwrap()[id]).unwrap();
    assert_eq!((small("linked"), small("kept")), ("film o".into(), "film t".into()));
    // Ada's version still says so.
    p.two.edit(|project| project["name"] = json!("Ada's"));
    p.two.push();
    p.one.pull();
    let history = p.one.history();
    let files = history.files(history.head().unwrap().unwrap()).unwrap();
    assert_eq!(shared_tree::proxies(&files).unwrap().len(), 2);

    // From now on the originals stay where they are.
    let (sam, workspace) = (p.sam.cloud(), &p.sam.1.workspace);
    assert!(sam.set_proxies_only(workspace, true).unwrap().proxies_only);
    p.one.edit(|project| {
        project["assets"]["third"] = shot("third", "film three");
        project["assets"]["odd"] = shot("odd", "nothing plays this");
    });
    let mut asked = 0;
    p.one.push_as(None, |question| match question {
        Question::NoSmallCopy(files) => {
            assert_eq!(files.iter().map(|file| &*file.name).collect::<Vec<_>>(), ["odd.mov"]);
            asked += 1;
            Some(Reply::Yes)
        }
        _ => None,
    });
    assert_eq!(asked, 1);
    let missing = p.two.pull().files;
    assert_eq!(missing.iter().map(|file| &*file.name).collect::<Vec<_>>(), ["odd.mov"]);
    let missing = rest();
    assert!(missing.iter().all(|file| matches!(file.why, Fetched::Drive(_))), "{missing:?}");
    let missing: BTreeSet<_> = missing.iter().map(|file| &*file.name).collect();
    assert_eq!(missing, BTreeSet::from(["odd.mov", "third.mov"]));
    assert_eq!(small("third"), "film t");

    // Until the workspace takes them again: then the next push sends them,
    // whether it has anything else to send or not.
    sam.set_proxies_only(workspace, false).unwrap();
    p.one.push();
    assert_eq!(rest(), []);
    for (id, whole) in [("third", "film three"), ("odd", "nothing plays this")] {
        let path = p.two.project()["assets"][id]["sourcePath"].as_str().unwrap().to_owned();
        assert_eq!(fs::read_to_string(path).unwrap(), whole);
    }
    let again = p.one.try_push(&Answers::default(), None);
    assert!(matches!(again, Pushed::Nothing), "{again:?}");
}

/// Someone else's Mac draws exactly what was on the asker's screen, and
/// nothing of its owner's own is touched by it.
#[test]
fn a_render_asked_for_is_drawn_from_what_was_asked() {
    use pm_cloud_client::{shared::render::{Asking, Renderer, fetch_video}, wire::renders::{RenderState, Running}};
    let glow = |mac: &MacAt| mac.extension("glow", &[("index.js", "// Sam's")]);
    let p = pair("reel", &[layer("a", Some("glow.look"))], glow);
    let clip = p.sam.0.path().join("clip.mov");
    fs::write(&clip, "a clip").unwrap();
    p.one.brings(&[&clip], &[]);
    p.one.edit(|project| {
        project["assets"]["clip"] =
            json!({ "id": "clip", "name": "clip.mov", "kind": "video", "sourcePath": clip, "size": 6 });
    });
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    p.two.change_extension("glow", "index.js", "// Ada's");

    let settings = serde_json::from_value(json!({
        "format": { "kind": "hevc", "tenBit": true, "container": "mp4" }, "alpha": "none", "quality": "high",
        "size": { "width": 320, "height": 180 }, "frameRate": { "num": 30, "den": 1 },
        "range": { "start": 0, "end": 705_600_000 }, "audio": true, "motionBlur": true,
        "color": { "kind": "rec709Broadcast" }, "precision": "float16", "dither": true,
        "draftFromProxies": false, "delivery": { "hideCaptions": false, "withoutDolbyVision": false },
    }))
    .unwrap();
    let ask = |desk: &Desk, id: &Uuid, to: &MacAt| {
        let to = &to.1.account.id;
        desk.here.shared(By::Person, |shared| shared.ask_render(id, to, "main", &settings)).unwrap()
    };
    let id = |n: u8| Uuid::new(format!("00000000-0000-4000-8000-00000000000{n}")).unwrap();
    // Sam doesn't have what is on Ada's screen yet.
    assert!(matches!(ask(&p.two, &id(1), &p.sam), Asking::PushFirst));
    p.two.push();
    let Asking::Asked(asked) = ask(&p.two, &id(1), &p.sam) else { panic!() };
    // The answer got lost: the same request.
    let Asking::Asked(again) = ask(&p.two, &id(1), &p.sam) else { panic!() };
    assert_eq!((again.id, asked.state), (asked.id, RenderState::Asked));
    // Each of their agents can say how far it is.
    let told = |desk: &Desk| {
        let status = |shared: &Shared<'_>| {
            Ok(pm_compat_runner::shared_tools::call(shared, "project_history", &json!({ "op": "status" })).unwrap())
        };
        desk.here.shared(By::Agent, status).unwrap()["renders"].clone()
    };
    for desk in [&p.one, &p.two] {
        let renders = told(desk);
        assert_eq!((&renders[0]["to"], &renders[0]["state"]), (&json!(p.sam.1.account.name), &json!("asked")));
    }

    let (cloud, link, transfer) = (p.sam.cloud(), p.one.link(), Transfer::default());
    let project = cloud.project(&link).unwrap();
    let profile = p.sam.profile();
    let renderer = Renderer { cloud: &cloud, profile: &profile, transfer: &transfer, project: &project };
    let shown = renderer.read(&id(1)).unwrap();
    assert!(matches!(&shown.request.extensions[..], [Running::Version { guests, .. }] if !guests.named().is_empty()), "{shown:?}");
    let folder = p.sam.0.path().join("render");
    assert!(renderer.set_out(&shown.request, &folder).is_err(), "nobody said yes");
    let accepted = renderer.accept(&p.sam.person(&cloud), &shown).unwrap();
    let out = renderer.set_out(&accepted, &folder).unwrap();
    assert!(out.missing.is_empty() && out.store.is_empty(), "{out:?}");
    let split = |project: &str| {
        let project = pm_model::json::parse_bytes(project.as_bytes()).unwrap();
        pm_model::shared_tree::split(&project).unwrap().files
    };
    let drawn: Value = serde_json::from_slice(&fs::read(&out.file).unwrap()).unwrap();
    let drawn = &drawn["proj"];
    assert_eq!(split(&drawn.to_string()), split(&p.two.project().to_string()));
    let from = Path::new(drawn["assets"]["clip"]["sourcePath"].as_str().unwrap());
    assert!(from.starts_with(&folder) && fs::read_to_string(from).unwrap() == "a clip", "{from:?}");
    // Ada's change draws it, with nothing of Sam's in reach; Sam's own stays.
    let document = project.document_id.as_str();
    let glow = &uses::installed(&project_roots(&folder, document))["glow"];
    assert_eq!(fs::read_to_string(glow.directory.join("index.js")).unwrap(), "// Ada's");
    let held = Registry::read(&folder).unwrap();
    assert!(held.outside(document).iter().any(|x| x.id == "glow" && x.sandboxed));
    assert_eq!(p.one.extension("glow", "index.js"), "// Sam's");

    let video = folder.join("Reel.mp4");
    fs::write(&video, "the finished video").unwrap();
    renderer.finish(&accepted, &video).unwrap();
    let theirs = p.ada.cloud();
    let done = theirs.render(&link, &id(1)).unwrap().request;
    assert_eq!(done.state, RenderState::Done);
    let found = theirs.downloads(&link, &[done.video.clone().unwrap().sha256]).unwrap();
    assert!(matches!(found[..], [Download::Stored { size: 18, .. }]), "{found:?}");
    // Ada saves it over an older one.
    let saved = folder.join("Saved.mp4");
    fs::write(&saved, "an older video").unwrap();
    fetch_video(&theirs, &p.ada.profile(), &done, &saved, &Transfer::default()).unwrap();
    assert_eq!(fs::read_to_string(&saved).unwrap(), "the finished video");

    // Sam asks Ada, who would rather not.
    p.one.pull();
    assert!(matches!(ask(&p.one, &id(2), &p.ada), Asking::Asked(_)));
    theirs.decline_render(&link, &id(2)).unwrap();
    assert_eq!(cloud.render(&link, &id(2)).unwrap().request.state, RenderState::Declined);
    let renders = told(&p.one);
    assert_eq!((&renders[0]["state"], &renders[1]["state"]), (&json!("declined"), &json!("done")));
}

/// Frames in a folder, read from there: the folder stays, the frames travel.
#[test]
fn an_image_sequence_travels_frame_by_frame() {
    use pm_model::shared_tree::{SEQUENCE_MIME, Sequence};
    let p = pair("shots", &[layer("a", None)], |_| {});
    let shots = p.sam.0.path().join("shots");
    fs::create_dir_all(&shots).unwrap();
    let write = |n: i64, text: &str| fs::write(shots.join(format!("shot_{n:03}.png")), text).unwrap();
    // The third is missing.
    for n in [1, 2, 4] {
        write(n, &format!("frame {n}"));
    }
    fs::write(shots.join("shot_9.png"), "another numbering").unwrap();
    let (prefix, suffix) = ("shot_".into(), ".png".into());
    let shot = Sequence { prefix, suffix, padding: 3, first: 1, last: 4, rate: [24, 1], frames: vec![] };
    let local = shot.to_local(shots.to_str().unwrap());
    // One the app retained, as its importer does, and one linked to.
    let hash = hash(&local);
    let retained = p.sam.profile().join("media/retained");
    fs::create_dir_all(&retained).unwrap();
    fs::write(retained.join(&hash), &local).unwrap();
    let linked = p.sam.0.path().join("sequence.json");
    fs::write(&linked, &local).unwrap();
    p.one.brings(&[&linked], &[&local]);
    let asset = |id: &str| json!({
        "id": id, "name": "shot_[001-004].png", "kind": "video",
        "imageSequence": { "fps": 24, "frames": 4, "first": 1, "last": 4 },
    });
    p.one.edit(|project| {
        project["assets"]["linked"] = asset("linked");
        project["assets"]["linked"]["sourcePath"] = json!(linked);
        project["assets"]["kept"] = asset("kept");
        project["assets"]["kept"]["originalVersion"] = json!("v1");
        project["nativeMediaVersions"] = json!({
            "version": 1, "baselines": {}, "owners": {},
            "originals": { "v1": { "sha256": hash, "length": local.len(), "mime": SEQUENCE_MIME } },
        });
    });
    p.one.push();
    p.two.pull();
    let folder = |desk: &Desk, id: &str| {
        let project = desk.project();
        let file = match project["assets"][id]["sourcePath"].as_str() {
            Some(path) => PathBuf::from(path),
            None => {
                let version = project["assets"][id]["originalVersion"].as_str().unwrap();
                let record = &project["nativeMediaVersions"]["originals"][version];
                desk.profile.join("media/retained").join(record["sha256"].as_str().unwrap())
            }
        };
        let bytes = fs::read(&file).unwrap();
        let (folder, read) = Sequence::from_local(&bytes)
            .unwrap_or_else(|| panic!("{id} at {file:?}: {}", String::from_utf8_lossy(&bytes)));
        assert_eq!(read, shot);
        PathBuf::from(folder)
    };
    let frame = |folder: &Path, n: i64| fs::read_to_string(folder.join(shot.file_name(n))).ok();
    for id in ["linked", "kept"] {
        let theirs = folder(&p.two, id);
        assert!(theirs.starts_with(p.ada.profile()), "{theirs:?}");
        for n in 1..=4 {
            assert_eq!(frame(&theirs, n), (n != 3).then(|| format!("frame {n}")), "{id} {n}");
        }
        assert_eq!(folder(&p.one, id), shots);
    }
    // Sam renders two again.
    write(2, "better 2");
    write(3, "at last 3");
    p.one.edit(|project| project["name"] = json!("Rendered"));
    p.one.push();
    let before = ["linked", "kept"].map(|id| folder(&p.two, id));
    p.two.pull();
    for (id, before) in ["linked", "kept"].into_iter().zip(&before) {
        let theirs = folder(&p.two, id);
        assert_eq!(frame(&theirs, 2).as_deref(), Some("better 2"));
        assert_eq!(frame(&theirs, 3).as_deref(), Some("at last 3"));
        assert_eq!(frame(&theirs, 4).as_deref(), Some("frame 4"));
        // Undo has the frames that were there.
        assert_eq!(frame(before, 2).as_deref(), Some("frame 2"), "{id}");
        assert_eq!(frame(before, 3), None, "{id}");
    }
    let undo = Request::new(Caller::native(), Call::History(HistoryCall::Undo));
    let mac = &p.two.here.mac;
    mac.kernel.call_blocking(&mac.session.project, undo).unwrap();
    let undone = ["linked", "kept"].map(|id| folder(&p.two, id));
    assert_eq!(undone, before);
    let redo = Request::new(Caller::native(), Call::History(HistoryCall::Redo));
    mac.kernel.call_blocking(&mac.session.project, redo).unwrap();
    // Ada's edit brings nothing back, and Sam's folder stays Sam's.
    p.two.edit(|project| project["name"] = json!("Ada's"));
    p.two.push();
    p.one.pull();
    assert_eq!(folder(&p.one, "kept"), shots);
    assert!(!p.sam.profile().join("media/sequences").exists());
}

#[test]
fn only_a_person_signs() {
    let p = pair("signed", &[layer("a", None)], |mac| {
        mac.extension("glow", &[("index.js", "// one")]);
    });
    p.one.edit(|project| layers(project)[0] = layer("a", Some("glow.look")));
    // An agent's push stops where Ada would read something new.
    let tool = p.one.here.shared(By::Agent, |shared| {
        Ok(pm_compat_runner::shared_tools::call(shared, "push_project", &json!({})).unwrap())
    });
    let said = tool.unwrap();
    assert_eq!((&said["status"], &said["question"]["kind"]), (&json!("needsPerson"), &json!("guestsRead")));
    // So does Sam's, when Sam says no at the Mac.
    let mut answers = Answers::default();
    let Pushed::Ask(asked) = p.one.try_push(&answers, None) else {
        panic!("sent")
    };
    answers.replies.insert(asked.id, Reply::Yes);
    p.one.key.refuses.store(true, Ordering::Relaxed);
    let push = Push {
        answers: &answers,
        workspace: None,
    };
    let sent = p.one.here.shared(By::Person, |shared| shared.push(push)).unwrap();
    assert!(matches!(&sent, Pushed::Done(sent) if sent.withheld.len() == 1), "{sent:?}");
    assert!(p.two.state().waiting);
    assert_eq!(p.two.state().behind.count(), 0);
    // The next push asks again, though it has nothing else to send.
    let Pushed::Ask(asked) = p.one.try_push(&Answers::default(), None) else {
        panic!("not asked")
    };
    answers.replies.insert(asked.id, Reply::Yes);
    p.one.key.refuses.store(false, Ordering::Relaxed);
    assert!(matches!(p.one.try_push(&answers, None), Pushed::Done(_)));
    assert!(matches!(p.one.try_push(&answers, None), Pushed::Nothing));
    p.two.pull();
    assert_eq!(p.two.extension("glow", "index.js"), "// one");
}

/// Has `member` in the workspace too, and opens the project there.
fn team(world: &World, owner: &MacAt, members: &[&MacAt]) -> Uuid {
    let members: Vec<_> = members.iter().map(|mac| &mac.1.account.id).collect();
    let made = json!({ "name": "Studio", "owner": owner.1.account.id, "members": members });
    Uuid::new(world.does("team", made)["id"].as_str().unwrap()).unwrap()
}
impl MacAt {
    /// Opens a project of a workspace's this Mac hasn't.
    fn receive(&self, workspace: &Uuid, name: &str) -> Desk {
        let all = self.cloud().workspace_projects(workspace, false).unwrap();
        let project = all.into_iter().find(|project| project.name == name).unwrap();
        self.fill(project)
    }
    fn library(&self, id: &str, file: &str) -> String {
        fs::read_to_string(self.profile().join("extensions").join(id).join(file)).unwrap()
    }
}
fn yes_to_all(question: &Question) -> Option<Reply> {
    Some(match question {
        Question::Joins { .. } | Question::GuestsRead(_) | Question::KeepTogether { .. } | Question::Lacks(_) => Reply::Yes,
        _ => return None,
    })
}
/// Pushes the first time to a team, keeping `together` with the person's own.
fn join_team(desk: &Desk, team: &Uuid, together: &[&str]) -> Sent {
    let mut answers = Answers::default();
    answers.together = together.iter().map(|id| ExtensionId::new(*id).unwrap()).collect();
    for _ in 0..8 {
        match desk.try_push(&answers, Some(team)) {
            Pushed::Done(sent) => return sent,
            Pushed::Ask(asked) => {
                if let Question::Joins { workspace, extensions } = &asked.question {
                    assert_eq!(workspace, "Studio");
                    assert!(extensions.iter().all(|x| x.can_keep_together), "{extensions:?}");
                }
                let reply = yes_to_all(&asked.question).unwrap_or_else(|| panic!("{asked:?}"));
                answers.replies.insert(asked.id, reply);
            }
            other => panic!("{other:?}"),
        }
    }
    panic!("asked again and again")
}

#[test]
fn a_teams_copy_moves_with_the_persons_own_only_when_they_say_so() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    for id in ["glow", "rig"] {
        sam.extension(id, &[("index.js", "// one\n\n\n\n// two\n")]);
    }
    let layers = [layer("a", Some("glow.look")), layer("b", Some("rig.look"))];
    let one = sam.open(&sam.file("show.pmv", &project("show", &layers)));
    let sent = join_team(&one, &studio, &["glow"]);
    assert!(sent.apart.is_empty(), "{sent:?}");
    let two = bo.receive(&studio, "show");
    assert_eq!(two.extension("glow", "index.js"), "// one\n\n\n\n// two\n");

    // Bo improves both; Sam's own is the team's only where the two are one.
    for id in ["glow", "rig"] {
        two.change_extension(id, "index.js", "// one, better\n\n\n\n// two\n");
    }
    two.push();
    one.pull();
    assert_eq!(sam.library("glow", "index.js"), "// one, better\n\n\n\n// two\n");
    assert_eq!(sam.library("rig", "index.js"), "// one\n\n\n\n// two\n");
    for id in ["glow", "rig"] {
        assert_eq!(one.extension(id, "index.js"), "// one, better\n\n\n\n// two\n");
    }
    // The other way.
    sam.extension("glow", &[("index.js", "// one, better\n\n\n\n// two, too\n")]);
    sam.extension("rig", &[("index.js", "// Sam's alone\n")]);
    one.push();
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");
    assert_eq!(two.extension("rig", "index.js"), "// one, better\n\n\n\n// two\n");

    // Apart again, each stays as it is and goes on alone.
    let links = sam.shelf().links;
    let [link] = &links[..] else { panic!("{links:?}") };
    let alone = "// one, better\n\n\n\n// two, not sent\n";
    sam.extension("glow", &[("index.js", alone)]);
    sam.with(By::Person, |library| library.keep_separate(&pm_cloud_client::person::Pair::from(link))).unwrap();
    assert_eq!(one.extension("glow", "index.js"), "// one, better\n\n\n\n// two, too\n");
    let state = one.state();
    assert_eq!((state.ahead, state.behind.count()), (0, 0));
    two.change_extension("glow", "index.js", "// the team's\n");
    two.push();
    one.pull();
    assert_eq!(one.extension("glow", "index.js"), "// the team's\n");
    assert_eq!(sam.library("glow", "index.js"), alone);
}

#[test]
fn a_version_held_here_is_let_go_before_any_push() {
    let p = pair("hold", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one")]);
    });
    let id = p.one.hold("glow", "// zero");
    assert_eq!(p.one.extension("glow", "index.js"), "// zero");
    p.one.here.shared(By::Person, |shared| shared.use_newest(&id)).unwrap();
    assert_eq!(p.one.extension("glow", "index.js"), "// one");
    assert!(matches!(p.one.try_push(&Answers::default(), None), Pushed::Nothing));
}

#[test]
fn two_projects_move_one_extension_at_once() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    sam.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    let make = |name: &str| {
        let made = project(name, &[layer("a", Some("glow.look"))]);
        sam.open(&sam.file(&format!("{name}.pmv"), &made))
    };
    let (film, trailer) = (make("film"), make("trailer"));
    join_team(&film, &studio, &[]);
    // The same extension, not another of its name.
    trailer.push_as(Some(&studio), |question| match question {
        Question::Exists { .. } => Some(Reply::Theirs),
        other => yes_to_all(other),
    });
    let (film2, trailer2) = (bo.receive(&studio, "film"), bo.receive(&studio, "trailer"));

    // Each on a project of their own, both change it and push.
    film.change_extension("glow", "index.js", "// one, Sam's\n\n\n\n// two\n");
    trailer2.change_extension("glow", "index.js", "// one\n\n\n\n// two, Bo's\n");
    std::thread::scope(|scope| {
        scope.spawn(|| film.push());
        scope.spawn(|| trailer2.push());
    });
    // Two windows of one Mac take it at once.
    std::thread::scope(|scope| {
        for desk in [&film, &trailer] {
            scope.spawn(|| desk.try_pull(&Answers::default()));
        }
        for desk in [&film2, &trailer2] {
            scope.spawn(|| desk.try_pull(&Answers::default()));
        }
    });
    for desk in [&film, &trailer, &film2, &trailer2] {
        assert_eq!(desk.extension("glow", "index.js"), "// one, Sam's\n\n\n\n// two, Bo's\n");
        assert_eq!(desk.state().behind.count(), 0);
    }
}

#[test]
fn a_lost_answer_a_long_absence_and_the_end_of_access() {
    let p = pair("guest", &[layer("a", None), layer("b", None)], |_| {});
    // The push landed, its answer never came.
    p.one.edit(|project| layers(project)[0]["name"] = json!("1"));
    p.world.does("spoil", json!({ "path": "/push", "times": 1, "how": "cut" }));
    let push = |desk: &Desk| {
        let (answers, workspace) = (&Answers::default(), None);
        desk.here.shared(By::Person, |shared| shared.push(Push { answers, workspace }))
    };
    let _ = push(&p.one);
    assert!(matches!(push(&p.one), Ok(Pushed::Nothing | Pushed::Done(_))));
    assert_eq!((p.one.state().ahead, p.one.state().behind.count()), (0, 0));

    // Ada worked on, and comes back three versions later.
    p.two.edit(|project| layers(project)[1]["name"] = json!("Ada's"));
    for name in ["2", "3", "4"] {
        p.one.edit(|project| layers(project)[0]["name"] = json!(name));
        p.one.push();
    }
    assert_eq!(p.two.state().behind.changes, 4);
    assert_eq!(p.two.pull().label, "Pulled changes from Sam");
    p.two.push();
    p.one.pull();
    same(&p.one, &p.two);
    let names = names(&p.one.project());
    assert_eq!((&*names["a"], &*names["b"]), ("4", "Ada's"));

    // Out of it, Ada reads nothing new, and keeps what is there.
    let project = p.one.link();
    p.sam.cloud().remove_guest(&project, &p.ada.1.account.id).unwrap();
    p.one.edit(|project| layers(project)[0]["name"] = json!("5"));
    p.one.push();
    let before = p.two.project();
    let pulled = p.two.here.shared(By::Person, |shared| {
        shared.pull(Pull { answers: &Answers::default() })
    });
    assert!(pulled.is_err(), "{pulled:?}");
    assert_eq!(p.two.project(), before);
    let theirs = p.ada.cloud();
    assert!(theirs.refs(&project).is_err());
    assert!(theirs.shared_projects().unwrap().is_empty());
}

#[test]
fn what_others_do_to_an_extension_a_guest_brought_stays_out_of_their_library() {
    let p = pair("brought", &[layer("a", None)], |_| {});
    let kit = MacAt::new(&p.world, &p.world.person("Kit", None));
    p.one.share_with(&p.sam, &kit);
    let three = kit.join("brought");
    p.ada.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    let own = Registry::read(&p.ada.profile()).unwrap();
    p.two.edit(|project| layers(project)[0]["fx"] = layer("a", Some("glow.look"))["fx"].clone());
    p.two.push();
    assert!(!p.two.confined("glow"));
    // Ada's own goes by an id of its own there: hers names nothing of theirs.
    let folder = p.ada.profile().join("extensions/glow");
    let mine = own.find(&folder).map(|found| found.cloud_id);
    let refs = p.ada.cloud().refs(&p.two.link()).unwrap();
    assert_eq!(refs.held.len(), 1);
    assert_ne!(Some(refs.held[0].id.to_string()), mine);

    // Kit changes it, while Ada goes on in the project too.
    three.pull();
    three.change_extension("glow", "index.js", "// one, Kit's\n\n\n\n// two\n");
    three.push();
    p.two.change_extension("glow", "index.js", "// one\n\n\n\n// two, Ada's\n");
    p.two.pull();
    assert_eq!(p.two.extension("glow", "index.js"), "// one, Kit's\n\n\n\n// two, Ada's\n");
    assert!(p.two.confined("glow"));
    assert_eq!(p.ada.library("glow", "index.js"), "// one\n\n\n\n// two\n");
}

#[test]
fn both_edits_of_a_copy_the_project_holds_are_kept() {
    let p = pair("held", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    });
    p.two.change_extension("glow", "index.js", "// one, Ada's\n\n\n\n// two\n");
    p.two.push();
    p.one.pull();
    // Both go on from there without a word to each other.
    p.one.change_extension("glow", "index.js", "// one, Ada's\n\n\n\n// two, Sam's\n");
    p.two.change_extension("glow", "notes.txt", "Ada was here");
    p.one.push_as(None, yes_to_guests);
    p.two.pull();
    p.two.push();
    p.one.pull();
    for desk in [&p.one, &p.two] {
        assert_eq!(desk.extension("glow", "index.js"), "// one, Ada's\n\n\n\n// two, Sam's\n");
        assert_eq!(desk.extension("glow", "notes.txt"), "Ada was here");
    }
    // Sam's Library never heard of any of it.
    assert_eq!(p.sam.library("glow", "index.js"), "// one\n\n\n\n// two\n");
}

impl Desk {
    /// Has the project hold a copy of the Library's `id`, with `text` in it.
    fn hold(&self, id: &str, text: &str) -> ExtensionCloudId {
        let library = self.profile.join("extensions").join(id);
        let history = pm_ext_history::History::new(&self.profile);
        let held = history.lock().unwrap();
        let (cloud, copy) = Registry::change(&self.profile, &held, |registry| {
            registry.record(&library)?;
            let cloud = registry.find(&library).unwrap().cloud_id;
            let copy = registry.put_copy(&self.here.mac.project, &cloud, id, None)?;
            Ok((cloud, copy))
        })
        .unwrap();
        fs::create_dir_all(&copy).unwrap();
        fs::copy(library.join("manifest.json"), copy.join("manifest.json")).unwrap();
        fs::write(copy.join("index.js"), text).unwrap();
        ExtensionCloudId::new(cloud).unwrap()
    }
}

/// The new file is another project, which nobody shares, and still loads all
/// the shared one did.
#[test]
fn a_shared_project_saved_as_another_file_keeps_its_extensions() {
    let p = pair("first", &[layer("a", Some("glow.look"))], |mac| {
        mac.extension("glow", &[("index.js", "// one")]);
    });
    let mac = &p.two.here.mac;
    let path = p.ada.0.path().join("second.pmv");
    let save = mac.kernel.prepare_save(mac.session.clone(), Some(path));
    let save = save.wait().unwrap().unwrap();
    mac.kernel.finish_save(save.run()).wait().unwrap().unwrap();
    assert!(mac.keeper.settle(std::time::Duration::from_secs(20)));
    let now = mac.kernel.published(&mac.session.project).unwrap().file_project.clone().unwrap();
    assert_ne!(now, mac.project);
    let registry = Registry::read(&p.two.profile).unwrap();
    let loads = |project: &str| {
        let outside = registry.outside(project).into_iter();
        outside.map(|x| (x.cloud_id, x.sandboxed)).collect::<Vec<_>>()
    };
    assert_eq!(loads(&now).len(), 1);
    assert_eq!(loads(&now), loads(&mac.project));
    let history = ProjectHistory::open(&p.two.profile, &now).unwrap();
    assert_eq!(history.sidecar().unwrap().cloud_project, None);
    // Its first version names what it was saved with.
    let first = list(&history, history.head().unwrap().unwrap());
    let names: Vec<_> = first["extensions"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(names, [loads(&now)[0].0.clone()]);
}

/// A push sends the last save or says why it can't, never the one before.
#[test]
fn a_push_never_sends_an_older_save_than_the_last() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let desk = sam.open(&sam.file("film.pmv", &project("film", &[layer("a", None)])));
    desk.push_as(Some(&sam.1.workspace), |_| None);
    let history = desk.history();
    let sent = history.cloud_head().unwrap();
    let writable = |can: bool| {
        let objects = history.dir().join("history/objects");
        let mode = fs::Permissions::from_mode(if can { 0o755 } else { 0o555 });
        for folder in fs::read_dir(&objects).unwrap().flatten() {
            fs::set_permissions(folder.path(), mode.clone()).unwrap();
        }
        fs::set_permissions(objects, mode).unwrap();
    };
    writable(false);
    desk.edit(|project| layers(project)[0]["name"] = json!("Newest"));
    let answers = Answers::default();
    let push = Push { answers: &answers, workspace: None };
    for _ in 0..2 {
        let refused = desk.here.shared(By::Person, |shared| shared.push(push)).unwrap_err();
        assert!(refused.to_string().contains("couldn’t be written"), "{refused}");
        assert_eq!(history.cloud_head().unwrap(), sent);
    }
    writable(true);
    desk.push();
    let newest = history.cloud_head().unwrap();
    assert_ne!(newest, sent);
    assert!(history.files(newest.unwrap()).unwrap().values().any(|file| {
        String::from_utf8_lossy(file).contains("Newest")
    }));
}

#[test]
fn a_history_started_again_leaves_nobodys_work_behind() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    sam.extension("glow", &[("index.js", "// one\n\n\n\n// two\n")]);
    let one = sam.open(&sam.file("again.pmv", &project("again", &[layer("a", Some("glow.look")), layer("b", None)])));
    join_team(&one, &studio, &[]);
    one.edit(|p| layers(p)[0]["dur"] = json!(4));
    one.push();
    let two = bo.receive(&studio, "again");
    // Bo's own, not sent yet.
    two.edit(|p| layers(p)[1]["name"] = json!("Bo's"));
    two.change_extension("glow", "index.js", "// one, Bo's\n\n\n\n// two\n");

    let project = one.link();
    let history = || one.here.cloud.history(&project, None).unwrap().commits;
    let refs = one.here.cloud.refs(&project).unwrap();
    let old = refs.project.unwrap().commit;
    let lines: Vec<_> = refs.extensions.iter().map(|line| line.id.clone()).collect();
    let start = |desk: &Desk| desk.here.shared(By::Person, |shared| shared.start_again(&lines));
    assert!(start(&two).is_err(), "only an owner");
    assert!(matches!(start(&one).unwrap(), Pulled::Done(_)));
    assert_eq!(history().len(), 1);
    one.edit(|p| layers(p)[0]["name"] = json!("Sam's"));
    one.push();

    assert!(matches!(two.try_push(&Answers::default(), None), Pushed::PullFirst));
    two.pull();
    two.push();
    one.pull();
    same(&one, &two);
    let named = names(&one.project());
    assert_eq!((named["a"].as_str(), named["b"].as_str()), ("Sam's", "Bo's"));
    assert_eq!(one.extension("glow", "index.js"), "// one, Bo's\n\n\n\n// two\n");
    // The old versions are on the Macs that had them, and nowhere else.
    let kept = |desk: &Desk| desk.history().log(99).unwrap().iter().any(|v| v.id == old.0);
    assert!(kept(&one) && kept(&two));
    assert!(history().iter().all(|version| version.commit != old));
}

/// Shared from a Mac that didn't have its extension yet: once it does, the
/// extension is something to push, and goes without an edit.
#[test]
fn an_extension_installed_after_its_project_was_pushed_goes_with_the_next_push() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    let one = sam.open(&sam.file("early.pmv", &project("early", &[layer("a", Some("glow.look"))])));
    join_team(&one, &studio, &[]);
    let two = bo.receive(&studio, "early");
    assert_eq!(one.state().ahead, 0);

    sam.extension("glow", &[("index.js", "// one")]);
    assert_ne!(one.state().ahead, 0);
    one.push_as(None, yes_to_all);
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one");
    same(&one, &two);
}

/// What a project gets after it was shared, with versions saved in between.
#[test]
fn an_extension_added_to_a_teams_project_joins_with_the_next_push() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    for id in ["glow", "rig"] {
        sam.extension(id, &[("index.js", "// one")]);
    }
    let one = sam.open(&sam.file("later.pmv", &project("later", &[layer("a", None)])));
    join_team(&one, &studio, &[]);
    let two = bo.receive(&studio, "later");

    // Glow comes from the Library, Rig is a copy the project holds.
    one.edit(|p| *layers(p) = json!([layer("a", Some("glow.look")), layer("b", Some("rig.look"))]));
    one.hold("rig", "// held");
    two.edit(|p| p["name"] = json!("Bo's"));
    two.push();
    // A pull in between names neither to anyone, and loses neither.
    one.pull();
    assert_eq!(one.extension("glow", "index.js"), "// one");
    assert_eq!(one.extension("rig", "index.js"), "// held");

    let asked = one.try_push(&Answers::default(), None);
    let Pushed::Ask(asked) = asked else { panic!("{asked:?}") };
    let Question::Joins { extensions, .. } = &asked.question else { panic!("{asked:?}") };
    let names: Vec<_> = extensions.iter().map(|x| x.extension.id.as_str()).collect();
    assert!(names.contains(&"glow") && names.contains(&"rig"), "{names:?}");
    one.push_as(None, yes_to_all);
    two.pull();
    assert_eq!(two.extension("glow", "index.js"), "// one");
    assert_eq!(two.extension("rig", "index.js"), "// held");
    same(&one, &two);
    assert_eq!(sam.library("rig", "index.js"), "// one");
}

/// A copy of a real project, given by path, goes there and back.
#[test]
fn a_real_project_comes_back_the_same() {
    let Some(given) = std::env::var_os("PM_COLLAB_PROJECT") else {
        return;
    };
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let ada = MacAt::new(&world, &world.person("Ada", None));
    let file = sam.0.path().join("real.pmv");
    fs::copy(given, &file).unwrap();
    let one = sam.open(&file);
    let fine = |question: &Question| match question {
        Question::StaysHere(_) | Question::OldFiles(_) => Some(Reply::Yes),
        _ => None,
    };
    let began = std::time::Instant::now();
    one.push_as(Some(&sam.1.workspace), fine);
    println!("first push {:?}", began.elapsed());
    one.share_with(&sam, &ada);
    let began = std::time::Instant::now();
    let two = ada.join(one.project()["name"].as_str().unwrap());
    println!("joined {:?}", began.elapsed());
    assert!(!matches!(two.try_pull(&Answers::default()), Pulled::Ask(_)));
    same(&one, &two);
    two.edit(|project| project["name"] = json!("Renamed by Ada"));
    two.push_as(None, fine);
    one.pull();
    same(&one, &two);
}

#[test]
fn one_opened_before_its_first_push_arrived_fills_once_it_has() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let bo = MacAt::new(&world, &world.person("Bo", None));
    let studio = team(&world, &sam, &[&bo]);
    let one = sam.open(&sam.file("show.pmv", &project("show", &[layer("a", None)])));
    let document = one.here.mac.project.clone();
    let made = sam.cloud().create_project(&studio, &document, "show", false).unwrap();
    // Sam's Mac is still getting it ready.
    let folder = bo.0.path().join("Projects");
    let file = receive(&bo.cloud(), &bo.profile(), &made, &folder).unwrap().0;
    let two = bo.open(&file);
    let answers = Answers::default();
    let early = two.here.shared(By::Person, |shared| shared.receive(&made, Pull { answers: &answers }));
    let Err(pm_cloud_client::Error::Here(why)) = early else { panic!("{early:?}") };
    assert_eq!(why, "Nothing was pushed to this project yet.");
    assert!(two.state().arriving);

    let found = pm_cloud_client::shared::Found { same: None, project: sam.cloud().find_projects(&document).unwrap().remove(0) };
    one.here.shared(By::Person, |shared| shared.reconnect(&found)).unwrap();
    one.push();
    // What the app asks when that file is opened again.
    drop(two);
    let two = bo.open(&file);
    assert!(two.state().arriving);
    two.pull();
    assert!(!two.state().arriving);
    assert_eq!(two.project()["layers"], one.project()["layers"]);
}

#[test]
fn an_untitled_project_is_shared_by_the_name_of_its_file() {
    let world = World::start();
    let sam = MacAt::new(&world, &world.person("Sam", Some("aero")));
    let studio = team(&world, &sam, &[]);
    let mut film = project("film", &[layer("a", None)]);
    film["name"] = "Untitled 6".into();
    let one = sam.open(&sam.file("Launch Film.pmv", &film));
    join_team(&one, &studio, &[]);
    let there = sam.cloud().workspace_projects(&studio, false).unwrap();
    assert_eq!(there.iter().map(|project| &*project.name).collect::<Vec<_>>(), ["Launch Film"]);
}
