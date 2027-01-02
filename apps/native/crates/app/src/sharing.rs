//! Shared projects in the app: what the title bar and the sharing sheets
//! show of each open one ([`Status`]), and the push, pull and look they ask
//! for. The work itself is `pm_cloud_client::shared`, off the main thread;
//! one thing at a time per project.
use pm_environment::here;
use crate::{
    collab::{
        agent::{self, Link},
        told::{Asks, Told},
    },
    session::Controller,
};
use gpui::{App, AppContext as _, Context, Global, WeakEntity};
use pm_cloud_client::{
    Cloud, Error,
    person::Keys,
    shared::{
        self,
        Answers, Arrived, Asked, Found, GoBack, GuestChange, NotHere, Pull, Pulled, Push, Pushed, Removed, Sent,
        Settled, Shared, State, WentBack,
        render::Asking,
    },
    transfer::{Progress, Transfer},
    wire::{
        ExtensionCloudId, Uuid,
        people::Project,
        renders::RenderRequest,
        sync::Exposure,
    },
};
use pm_compat_runner::shared_mac::{By, Here, OpenProject, Window};
use pm_kernel::Snapshot;
use pm_model::Document;
use pm_project_history::{BranchId, ObjectId, ProjectHistory};
use pm_protocol::priority::ExportSettings;
use pm_text::project_fonts::FontsLock;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Clicking between windows doesn't ask the cloud each time.
const SOON: Duration = Duration::from_secs(10);

/// What is asked for of a project.
#[derive(Clone, Debug)]
pub enum Ask {
    /// `workspace`: where it goes the first time it is shared.
    Push {
        answers: Answers,
        workspace: Option<Uuid>,
    },
    Pull(Answers),
    /// Fills the file of a project that is still arriving
    /// ([`Controller::open_shared`] starts it).
    Receive(Project, Answers),
    /// Finishes a pull that was cut short.
    Finish,
    /// Leaves such a pull, for one that keeps failing: the project stays as
    /// it was before it.
    SetAside,
    /// The shared projects this file belongs to. If there is none, it is
    /// shared in this workspace: the person said so already.
    Find(Option<Uuid>),
    Reconnect(Found),
    /// Reads the guests' changes nobody added or undid.
    ReadGuestChanges,
    /// Settles a guest's change to an extension: theirs is added...
    AddGuestChange(ExtensionCloudId, Answers),
    /// ...or left, for the newest the others have.
    UseNewest(ExtensionCloudId),
    /// Has the team's copy of an extension and the person's own, which it was
    /// made from, change together ([`Sent::apart`]).
    KeepTogether(ExtensionCloudId, Answers),
    /// Lets guests read what a push withheld from them.
    Expose(Exposure),
    /// Asks someone in the project to render a composition as it is here.
    Render(Box<AskedRender>),
    /// Goes on with another branch; what this one has is saved on it first.
    Switch(BranchId),
    /// Makes a branch at a version, or at what is open now, and goes there.
    NewBranch(String, Option<ObjectId>),
    /// Brings what the first has into the second, where the project is then:
    /// `into` is "ours" in the answers.
    Merge {
        from: BranchId,
        into: BranchId,
        answers: Answers,
    },
    RenameBranch(BranchId, String),
    /// For everyone who has it. Its versions stay in the history.
    RemoveBranch(BranchId),
    RestoreBranch(Removed),
    /// Names a version for everyone in the project; `None` takes its name.
    NameVersion(ObjectId, Option<String>),
    /// Brings an earlier version back, of the project or of an extension in
    /// it, as an edit of the branch that is open.
    GoBack(Box<GoBack>),
    /// Has a project nobody shared load the Library's version of one again,
    /// in an undo step of that name.
    LetGo(ExtensionCloudId, String),
}
impl Ask {
    /// What the person said to it so far.
    pub(crate) fn answers_mut(&mut self) -> Option<&mut Answers> {
        match self {
            Self::Push { answers, .. }
            | Self::Pull(answers)
            | Self::Receive(_, answers)
            | Self::AddGuestChange(_, answers)
            | Self::KeepTogether(_, answers)
            | Self::Merge { answers, .. } => Some(answers),
            _ => None,
        }
    }
    /// The branch it is about, of a project that is on `now`. `None` for what
    /// names its own.
    fn on(&mut self, now: Option<BranchId>) -> Option<BranchId> {
        match self {
            Self::Finish | Self::SetAside | Self::Switch(_) | Self::Merge { .. } => None,
            ask => ask.answers_mut().and_then(|answers| answers.on.clone()).or(now),
        }
    }
    /// What an agent's call of `tool` does, as the window says it.
    fn of_agent(tool: &str) -> Option<Self> {
        match tool {
            "push_project" => Some(Self::Push { answers: Answers::default(), workspace: None }),
            "pull_project" => Some(Self::Pull(Answers::default())),
            "change_branch" => Some(Self::Switch(BranchId::default())),
            "restore_version" => Some(Self::GoBack(Box::default())),
            _ => None,
        }
    }
    /// Whether it needs no account: this Mac's own history has it all.
    pub(crate) fn alone(&self) -> bool {
        matches!(
            self,
            Self::Finish
                | Self::Switch(_)
                | Self::NewBranch(..)
                | Self::Merge { .. }
                | Self::RenameBranch(..)
                | Self::RemoveBranch(_)
                | Self::RestoreBranch(_)
                | Self::NameVersion(..)
                | Self::GoBack(_)
                | Self::LetGo(..)
        )
    }
}
#[derive(Clone, Debug)]
pub struct AskedRender {
    /// Made once per request, and the same when it is tried again.
    pub id: Uuid,
    /// Their account.
    pub to: String,
    pub comp: String,
    pub settings: ExportSettings,
}
/// What came of it.
#[derive(Clone, Debug)]
pub enum Done {
    Pushed(Sent),
    Pulled(Arrived),
    /// Both sides have everything.
    UpToDate,
    PullFirst,
    /// What is on screen isn't shared yet, so nobody could render it.
    PushFirst,
    Asked(Box<RenderRequest>),
    Found(Vec<Found>),
    Reconnected,
    GuestChanges(Vec<GuestChange>),
    WentBack(WentBack),
    Settled,
    /// Asked of the person; ask again with the answers.
    Question(Asked),
}

/// A project's sharing, as the window shows it.
#[derive(Default)]
pub struct Status {
    /// As last looked at; `None` for a project that isn't shared, or not
    /// looked at yet.
    pub state: Option<State>,
    /// What runs now, and its transfer to follow, pause or stop.
    pub running: Option<(Ask, Transfer)>,
    /// That is an agent's, and what the person answered meanwhile goes next.
    agents: bool,
    next: Option<Ask>,
    /// The last thing asked for and what came of it, until the next.
    pub last: Option<(Ask, Result<Done, Error>)>,
    /// The last look failed in a way that passes by itself.
    pub offline: bool,
    /// The cloud no longer lets this person at it: removed, left, or it was
    /// deleted there. What is here stays.
    pub closed: bool,
    /// The whole files of footage that so far plays from small copies are
    /// brought here beside everything else.
    pub rest: Option<Transfer>,
    /// Those of them nobody could give, as last asked.
    pub not_here: Vec<NotHere>,
    /// Footage somebody waits for: it is brought first.
    pub first: BTreeSet<String>,
    /// All that can be had is here, until the next push or pull.
    rested: bool,
    /// The person stopped them. They wait until they are asked for again, or
    /// something new comes.
    held: bool,
    /// The last try to bring the rest came to nothing.
    failed: bool,
    /// One thing at a time reads and writes the project's downloads.
    downloads: Arc<Mutex<()>>,
    followed: bool,
    looking: bool,
    /// Something changed while it was looked at: it is again after.
    again: bool,
    looked: Option<Instant>,
}
impl Status {
    pub fn progress(&self) -> Option<Progress> {
        self.running.as_ref().map(|(_, transfer)| transfer.progress())
    }
    /// Whether footage may be on its way here.
    pub(crate) fn coming(&self) -> bool {
        let pulls = |ask: &Ask| matches!(ask, Ask::Pull(_) | Ask::Receive(..) | Ask::Finish);
        self.rest.is_some() || self.running.as_ref().is_some_and(|(ask, _)| pulls(ask))
    }
    /// Whether some stayed in the cloud because it couldn't be reached.
    pub(crate) fn left(&self) -> bool {
        !self.rested && (self.offline || self.failed)
    }
    /// `ask` runs from here on, before the files that come in the background.
    fn begin(&mut self, ask: Ask, transfer: Transfer, agents: bool) -> Arc<Mutex<()>> {
        self.held &= matches!(ask, Ask::Push { .. });
        (self.running, self.agents) = (Some((ask, transfer)), agents);
        // It goes on after this.
        if let Some(rest) = &self.rest {
            rest.cancel();
        }
        self.rested = false;
        self.downloads.clone()
    }
    fn hold(&mut self) {
        self.held = true;
        self.first.clear();
        if let Some(rest) = &self.rest {
            rest.cancel();
        }
    }
    /// The turn of an agent's `ask`, unless something runs.
    fn turn(&mut self, ask: Ask, transfer: Transfer) -> Option<Arc<Mutex<()>>> {
        self.running.is_none().then(|| self.begin(ask, transfer, true))
    }
    /// An agent's turn is over. What the person answered meanwhile is next.
    fn over(&mut self, did: bool, saw: Option<Result<Option<State>, Error>>) -> Option<Ask> {
        (self.running, self.agents) = (None, false);
        if did {
            self.last = None;
        }
        if let Some(state) = saw {
            self.saw(state);
        }
        self.next.take()
    }
    /// Whether `ask` of the person's has to wait, and then whether it does:
    /// an answer goes after what an agent does.
    fn waits(&mut self, ask: &mut Ask) -> Option<bool> {
        self.running.as_ref()?;
        let kept = self.agents && self.next.is_none() && ask.answers_mut().is_some();
        if kept {
            self.next = Some(ask.clone());
        }
        Some(kept)
    }
    /// What a look came back with. One that failed leaves what was known.
    pub(crate) fn saw(&mut self, state: Result<Option<State>, Error>) {
        match state {
            Ok(state) => (self.state, self.offline, self.closed) = (state, false, false),
            Err(error) => {
                self.offline = error.passes();
                self.closed |= matches!(&error, Error::Refused(refusal) if refusal.code == "not_found");
            }
        }
    }
    /// The project was saved, so there is something to push: one thing, until
    /// it is counted. A look from before the save doesn't know of it.
    fn saved(&mut self) {
        self.again |= self.looking;
        // The pull that goes on saves what it put in the project: nobody has
        // that to push, and it looks for itself once it is done.
        if crate::collab::sync::took(self).is_some() {
            return;
        }
        if let Some(state) = &mut self.state {
            state.ahead = state.ahead.max(1);
        }
    }
    /// How much there is to push, counted here. Whether the cloud is to be
    /// asked instead: it may have come to what everyone has.
    fn counted(&mut self, made: Option<usize>) -> bool {
        // What runs looks for itself once it is done.
        if self.running.is_some() {
            return false;
        }
        if let (Some(made), Some(state)) = (made, &mut self.state) {
            state.ahead = state.ahead.max(made);
        }
        made.is_none()
    }
    /// A look is over. Whether to look again: something changed meanwhile.
    fn looked(&mut self, state: Result<Option<State>, Error>) -> bool {
        (self.looking, self.looked) = (false, Some(Instant::now()));
        if self.running.is_none() {
            self.saw(state);
        }
        std::mem::take(&mut self.again)
    }
}

struct Sharing {
    /// By the session's project.
    projects: BTreeMap<String, Status>,
    keys: RefCell<BTreeMap<String, Keys>>,
    /// Shared projects being opened here, by their id on this Mac.
    receiving: BTreeMap<String, Project>,
    /// Projects to share once they are open, and in which workspace.
    agreed: BTreeMap<String, Option<Uuid>>,
    /// Whether the person plays or exports: transfers go slow meanwhile.
    busy: Arc<AtomicBool>,
}
impl Global for Sharing {}

pub fn init(cx: &mut App) {
    if cx.has_global::<Sharing>() {
        return;
    }
    cx.set_global(Sharing {
        projects: BTreeMap::new(),
        keys: Default::default(),
        receiving: BTreeMap::new(),
        agreed: BTreeMap::new(),
        busy: Arc::default(),
    });
    serve_agents(cx);
    crate::cloud::on_change(cx, |who, cx| {
        if who.is_none() {
            // Nobody signed in: nothing of the account's stays on screen.
            for (_, status) in std::mem::take(&mut cx.global_mut::<Sharing>().projects) {
                let running = status.running.map(|(_, transfer)| transfer);
                for transfer in running.iter().chain(&status.rest) {
                    transfer.cancel();
                }
            }
        } else {
            look_at_all(cx);
        }
    });
    let edits = crate::extension_history::edits();
    cx.spawn(async move |cx| {
        // An extension edited here may be one an open project would push.
        while edits.recv().await.is_ok() {
            cx.update(|cx| {
                for editor in crate::entry::editors(cx) {
                    editor.update(cx, |c, cx| c.look_again(cx));
                }
            });
        }
    })
    .detach();
}
/// The app came to the front, or a project opened.
pub fn look_at_all(cx: &mut App) {
    let editors = crate::entry::editors(cx);
    // The projects, invites and notices of others: Home shows them, or will.
    crate::collab::refresh_if_old(cx);
    if editors.iter().any(|editor| editor.read(cx).shows_cloud_page()) {
        crate::collab::settings::refresh_if_old(cx);
    }
    for editor in editors {
        editor.update(cx, |c, cx| c.look_at_sharing(cx));
    }
}
/// Shares `project` in `workspace` as soon as a window shows it; without one
/// that window asks first.
pub(crate) fn share_once_open(project: &str, workspace: Option<Uuid>, cx: &mut App) {
    cx.global_mut::<Sharing>().agreed.insert(project.to_owned(), workspace);
}
/// The same for one a window shows already.
pub(crate) fn share_if_agreed(project: &str, cx: &mut App) {
    if !cx.try_global::<Sharing>().is_some_and(|s| s.agreed.contains_key(project)) {
        return;
    }
    for editor in crate::entry::editors(cx) {
        editor.update(cx, |c, cx| {
            if c.session.as_ref().is_some_and(|s| s.project == project) {
                c.share_agreed(cx);
            }
        });
    }
}
pub fn status<'a>(project: &str, cx: &'a App) -> Option<&'a Status> {
    cx.try_global::<Sharing>()?.projects.get(project)
}
/// This Mac's keys for `account`. Debug builds and tests only pretend: they
/// never show a prompt or make a key.
pub(crate) fn keys(profile: &Path, account: &str, cx: &App) -> Keys {
    let mut keys = cx.global::<Sharing>().keys.borrow_mut();
    keys.entry(account.to_owned()).or_insert_with(|| new_keys(profile, account)).clone()
}
#[cfg(all(not(debug_assertions), target_os = "linux"))]
fn new_keys(_: &Path, account: &str) -> Keys {
    in_the_keyring(account)
}
#[cfg(target_os = "linux")]
pub(crate) fn in_the_keyring(account: &str) -> Keys {
    use pm_cloud_client::person::{Kept, Polkit};
    Keys { person: Arc::new(Kept::new(account, Polkit::of_the_system())), sync: Arc::new(Kept::quiet(account)) }
}
#[cfg(all(not(debug_assertions), not(any(target_os = "macos", target_os = "linux"))))]
fn new_keys(_: &Path, _: &str) -> Keys {
    use pm_cloud_client::person::Absent;
    Keys { person: Arc::new(Absent), sync: Arc::new(Absent) }
}
#[cfg(all(not(debug_assertions), target_os = "macos"))]
fn new_keys(profile: &Path, account: &str) -> Keys {
    use pm_cloud_client::person::Enclave;
    Keys { person: Arc::new(Enclave::new(profile, account)), sync: Arc::new(Enclave::quiet(profile, account)) }
}
#[cfg(all(debug_assertions, target_os = "linux"))]
pub(crate) fn asks_here() -> bool {
    std::env::var_os("PM_NATIVE_ASK").is_some()
}
/// `PM_NATIVE_PRETEND_KEYS=<folder>` keeps those of each account there, so a
/// scratch profile is the same Mac at every launch. `PM_NATIVE_ASK=1` has
/// Linux's own keys and questions, to look at them in a desktop made for it.
#[cfg(debug_assertions)]
fn new_keys(_: &Path, account: &str) -> Keys {
    #[cfg(target_os = "linux")]
    if asks_here() {
        return in_the_keyring(account);
    }
    use pm_cloud_client::person::Pretend;
    let new = |name: &str| {
        let kept = std::env::var_os("PM_NATIVE_PRETEND_KEYS").map(|folder| {
            Pretend::kept(&Path::new(&folder).join(name)).expect("the folder of pretend keys")
        });
        Arc::new(kept.unwrap_or_default())
    };
    Keys { person: new(account), sync: new(&format!("{account}.sync")) }
}

/// What only this window knows of its project.
struct Editor {
    extensions: crate::project_extensions::Inventory,
    media: Arc<crate::pro_media::ProMedia>,
    /// The session's project.
    project: String,
}
impl Window for Editor {
    fn extensions(
        &self,
        project: &Snapshot,
        before: &serde_json::Value,
    ) -> Result<pm_mcp::extension_lock::ExtensionLock, String> {
        self.extensions.lock(project, before).map_err(|e| e.to_string())
    }
    fn fonts(&self, project: u64, document: &Document) -> Option<FontsLock> {
        let locked = crate::text_host::project_fonts()?.lock(project, document);
        locked.ok().map(|locked| locked.lock)
    }
    fn extensions_changed(&self) {
        pm_compat_runner::host::rescan_all();
    }
    fn small_copy(
        &self,
        source: &Path,
        going: &dyn Fn(f64) -> bool,
    ) -> Result<Option<PathBuf>, String> {
        self.media.small_copy(source, going)
    }
    fn take_small(&self, copies: Vec<(String, PathBuf)>) {
        self.media.take_small(self.project.clone(), copies);
    }
    fn files_arrived(&self) {
        self.media.originals_arrived();
        crate::versions::files_arrived();
    }
    fn unsaved(&self, detail: String) -> String {
        eprintln!("[cloud] the project couldn't be saved: {detail}");
        crate::surfaces::documents::WriteFailure::of(&detail).sentence().into()
    }
}

impl Controller {
    /// Its open project and the account, for a worker. `None` signed out, or
    /// for a project that isn't a file of its own.
    pub(crate) fn sharing(&self, cx: &mut App) -> Option<Here> {
        let account = crate::cloud::shared_account(cx)?;
        Some(Here {
            cloud: crate::collab::cloud(cx)?,
            keys: keys(&self.profile, &account.id, cx),
            account,
            on: self.branch(),
            mac: self.open_project()?,
            transfer: Transfer::new(cx.global::<Sharing>().busy.clone()),
        })
    }
    /// The open project alone, which needs no account.
    pub(crate) fn open_project(&self) -> Option<OpenProject> {
        let (session, published) = (self.session.clone()?, self.published.clone()?);
        let project = published.file_project.clone()?;
        let window = Editor {
            extensions: crate::project_extensions::Inventory::new(self, &published.snapshot),
            media: self.pro_media.clone(),
            project: session.project.clone(),
        };
        Some(OpenProject {
            kernel: self.kernel.clone(),
            session,
            profile: self.profile.clone(),
            project,
            keeper: crate::mcp_services::keeper()?,
            window: Arc::new(window),
        })
    }
    /// Which project of the cloud's it is, if any.
    pub(crate) fn cloud_link(&self) -> Link {
        let history = self.published.as_ref().and_then(|p| p.file_project.clone());
        let history = history.and_then(|id| ProjectHistory::open(&self.profile, &id).ok());
        let kept = history.and_then(|history| history.sidecar().ok()).unwrap_or_default();
        let named = self.published.as_ref().and_then(|published| published.cloud.as_deref());
        let here = !pm_environment::elsewhere(named, false);
        Link {
            project: kept.cloud_project.filter(|_| here).and_then(Uuid::new),
            workspace: kept.workspace.and_then(Uuid::new),
            branch: kept.branch,
        }
    }
    /// The branch it is on, of a project that is a file.
    pub(crate) fn branch(&self) -> Option<BranchId> {
        let id = self.published.as_ref()?.file_project.clone()?;
        ProjectHistory::open(&self.profile, &id).ok()?.branch().ok()
    }
    pub(crate) fn sharing_name(&self) -> Option<String> {
        Some(self.session.as_ref()?.project.clone())
    }
    /// What does `ask` on a worker and looks again after, and the transfer to
    /// follow it by.
    fn sharing_work(&self, ask: &mut Ask, cx: &mut App) -> Option<(Transfer, Box<Work>)> {
        #[cfg(debug_assertions)]
        if let Some(made) = crate::collab::fake_project::project() {
            let transfer = Transfer::default();
            let follow = transfer.clone();
            return Some((transfer, Box::new(move |ask| (made.run(ask, &follow), made.check()))));
        }
        let Some(mut here) = self.sharing(cx) else {
            let here = Here::alone(self.open_project().filter(|_| ask.alone())?);
            let work = move |ask: &Ask| (here.shared(By::Agent, |shared| run(shared, ask)), Ok(None));
            return Some((Transfer::default(), Box::new(work)));
        };
        here.on = ask.on(here.on);
        let transfer = here.transfer.clone();
        let work = move |ask: &Ask| {
            let done = here.shared(By::Person, |shared| run(shared, ask));
            let saw = match &done {
                // It tried for long enough.
                Err(Error::Offline) => Err(Error::Offline),
                _ => here.shared(By::Person, |shared| shared.check()),
            };
            (done, saw)
        };
        Some((transfer, Box::new(work)))
    }
    /// Has what loads of its extensions follow, now that the project says
    /// something else: by Undo, Redo, or as its file is opened.
    pub(crate) fn loads_follow(&self, cx: &mut Context<Self>) {
        let Some(project) = self.open_project() else { return };
        cx.background_spawn(async move {
            if let Err(error) = Here::alone(project).shared(By::Agent, |shared| shared.loads_follow()) {
                eprintln!("[project] its extensions aren't as it says yet: {error}");
            }
        })
        .detach();
    }
    /// Starts `ask` for the open project; [`status`] says how it goes. False
    /// when it can't be now: signed out for one that needs the cloud, no file
    /// yet, or something runs. An answer waits for what an agent does.
    pub fn share(&mut self, mut ask: Ask, cx: &mut Context<Self>) -> bool {
        let Some(name) = self.sharing_name() else {
            return false;
        };
        if let Some(answers) = ask.answers_mut() {
            answers.on = answers.on.take().or_else(|| self.branch());
        }
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        if let Some(waits) = shown.waits(&mut ask) {
            return waits;
        }
        let Some((transfer, work)) = self.sharing_work(&mut ask, cx) else {
            return false;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        let downloads = shown.begin(ask.clone(), transfer, false);
        self.show_sync(cx);
        self.show_footage(cx);
        cx.notify();
        let work = cx.background_spawn(async move {
            let _one = downloads.lock();
            let (done, state) = work(&ask);
            (ask, done, state)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (ask, done, state) = work.await;
            let known = cx.update(|cx| {
                // Gone when the account signed out meanwhile.
                let status = cx.global_mut::<Sharing>().projects.get_mut(&name)?;
                status.running = None;
                status.last = Some((ask.clone(), done.clone()));
                status.saw(state);
                Some(())
            });
            let _ = this.update(cx, |this, cx| {
                // Not once the window went on to another project.
                if known.is_some() && this.sharing_name().as_deref() == Some(&*name) {
                    this.sync.arriving = false;
                    this.shared_done(ask, done, cx);
                    this.bring_rest(cx);
                    this.look_if_changed(cx);
                }
                cx.notify();
            });
        })
        .detach();
        self.follow_sharing(cx);
        true
    }
    /// An agent did something to the project's sharing, or tried.
    fn agent_was_at(&mut self, did: bool, next: Option<Ask>, cx: &mut Context<Self>) {
        if did {
            self.sync.conflicts = None;
        }
        self.sharing_changed(cx);
        if !next.is_some_and(|ask| self.share(ask, cx)) {
            self.bring_rest(cx);
            self.look_if_changed(cx);
        }
        cx.notify();
    }
    /// What ran is over: whether something changed that it didn't see.
    fn look_if_changed(&mut self, cx: &mut Context<Self>) {
        let status = self.sharing_name().and_then(|name| cx.global_mut::<Sharing>().projects.get_mut(&name));
        if status.is_some_and(|status| status.running.is_none() && std::mem::take(&mut status.again)) {
            self.look_again(cx);
        }
    }
    /// Brings the whole files the open project so far plays small copies of.
    pub(crate) fn bring_rest(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if let (Some(made), Some(name)) = (crate::collab::fake_project::project(), self.sharing_name()) {
            let shown = cx.global_mut::<Sharing>().projects.entry(name).or_default();
            shown.not_here = made.not_here();
            return;
        }
        let Some(name) = self.sharing_name() else {
            return;
        };
        let now = status(&name, cx).is_some_and(|status| {
            status.running.is_none() && status.rest.is_none() && !status.rested && !status.held
        });
        let Some(here) = now.then(|| self.sharing(cx)).flatten() else {
            return;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        shown.rest = Some(here.transfer.clone());
        shown.failed = false;
        let (downloads, first) = (shown.downloads.clone(), shown.first.clone());
        let work = cx.background_spawn(async move {
            let _one = downloads.lock();
            here.shared(By::Person, |shared| shared.fetch_rest(&first))
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let done = work.await;
            // An ask that cut it short may have ended before it did.
            let again = matches!(done, Err(Error::Stopped));
            cx.update(|cx| {
                if let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&name) {
                    status.rest = None;
                    // One that failed is tried again at the next look.
                    match done {
                        Ok(not_here) => (status.not_here, status.rested) = (not_here, true),
                        Err(Error::Stopped) => {}
                        Err(error) => {
                            status.failed = true;
                            eprintln!("[cloud] footage isn't here yet: {error}");
                        }
                    }
                }
            });
            let _ = this.update(cx, |this, cx| {
                if this.sharing_name().as_deref() == Some(&*name) {
                    if again {
                        this.bring_rest(cx);
                    }
                    this.show_footage(cx);
                    if let Some(comments) = &this.builtins.comments {
                        comments.update(cx, |_, cx| cx.notify());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        self.follow_sharing(cx);
    }
    /// Brings the whole files of `assets` here before any others, again if
    /// nobody could give them before.
    pub(crate) fn get_originals(&mut self, assets: Vec<String>, cx: &mut Context<Self>) {
        let Some(name) = self.sharing_name() else {
            return;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name).or_default();
        shown.first.extend(assets);
        (shown.rested, shown.held) = (false, false);
        match &shown.rest {
            // Starts over at once, these first.
            Some(rest) => rest.cancel(),
            None => self.bring_rest(cx),
        }
    }
    /// Leaves the footage whose originals are on their way at its small copies.
    /// What came of them is kept for the next time.
    pub(crate) fn stop_originals(&mut self, cx: &mut Context<Self>) {
        let name = self.sharing_name();
        if let Some(status) = name.and_then(|name| cx.global_mut::<Sharing>().projects.get_mut(&name)) {
            status.hold();
        }
        cx.notify();
    }
    /// Has the window show what moves, and it go slow while the person plays
    /// or exports.
    fn follow_sharing(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.sharing_name() else {
            return;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        if std::mem::replace(&mut shown.followed, true) {
            return;
        }
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut copies = BTreeMap::new();
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let runs = this.update(cx, |this, cx| {
                    // The Project panel says how far each original is.
                    let now = this.small_copies(cx);
                    if now != copies {
                        copies = now;
                        this.update_builtins(cx);
                    }
                    let busy = crate::export_coordinator::exporting()
                        || crate::entry::editors(cx).iter().any(|other| {
                            // This one is being updated: it can't be read.
                            other.entity_id() != cx.entity_id() && other.read(cx).playing()
                        })
                        || this.playing();
                    cx.global::<Sharing>().busy.store(busy, Ordering::Relaxed);
                    this.show_sync(cx);
                    let took = self::status(&name, cx).and_then(crate::collab::sync::took);
                    if let Some(took) = took.filter(|_| this.sharing_name().as_deref() == Some(&*name)) {
                        this.pull_took(took.went, format!("{}.", took.label), None, cx);
                    }
                    this.show_footage(cx);
                    cx.notify();
                    self::status(&name, cx)
                        .is_some_and(|status| status.running.is_some() || status.rest.is_some())
                });
                if !matches!(runs, Ok(true)) {
                    cx.update(|cx| {
                        if let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&name) {
                            status.followed = false;
                        }
                    });
                    return;
                }
            }
        })
        .detach();
    }
    /// Opens a shared project of the account's in this window: the file this
    /// Mac has of it, or a new one in `folder`, which then fills.
    pub fn open_shared(&mut self, project: Project, folder: PathBuf, cx: &mut Context<Self>) {
        let profile = self.profile.clone();
        let cloud = crate::collab::cloud(cx);
        let work = cx.background_spawn(async move {
            let file = cloud.ok_or(Error::SignedOut);
            let file = file.and_then(|cloud| shared::receive(&cloud, &profile, &project, &folder));
            (project, file)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (project, file) = work.await;
            let _ = this.update(cx, |this, cx| {
                match file {
                    Ok((file, id)) => {
                        cx.global_mut::<Sharing>().receiving.insert(id, project);
                        this.open_file(file, cx);
                    }
                    Err(error) => this.message = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// A project was opened: what a quit left undone goes first.
    pub(crate) fn sharing_opened(&mut self, cx: &mut Context<Self>) {
        self.sharing_changed(cx);
        let project = self.published.as_ref().and_then(|p| p.file_project.clone());
        let receiving = (project.as_ref())
            .and_then(|project| cx.global_mut::<Sharing>().receiving.remove(project));
        let history = (project.as_ref()).and_then(|id| ProjectHistory::open(&self.profile, id).ok());
        let arriving = history.as_ref().is_some_and(|history| history.arriving().unwrap_or(false));
        let answers = Answers::default();
        let receive = match receiving {
            Some(project) => Some(Ask::Receive(project, answers)),
            None => arriving.then_some(Ask::Pull(answers)),
        };
        let Some(history) = history.filter(ProjectHistory::pull_waiting) else {
            return self.sharing_goes_on(None, receive, cx);
        };
        // It names every file it brought: not read where the window waits.
        let left = cx.background_spawn(async move {
            let pull = match history.pull() {
                Ok(pull) => pull?,
                // It stays, and says so.
                Err(why) => return Some(Left { here: true, stuck: Some(why.to_string()) }),
            };
            let why = pull.failure().unwrap_or("Powermove quit while it was being done.").to_owned();
            Some(Left { here: pm_cloud_client::shared::left_here(&pull), stuck: pull.stuck().then_some(why) })
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let left = left.await;
            let _ = this.update(cx, |this, cx| {
                if this.published.as_ref().and_then(|p| p.file_project.as_ref()) == project.as_ref() {
                    this.sharing_goes_on(left, receive, cx);
                }
            });
        })
        .detach();
    }
    fn sharing_goes_on(&mut self, left: Option<Left>, receive: Option<Ask>, cx: &mut Context<Self>) {
        let arriving = receive.is_some();
        let signed_in = crate::cloud::shared_account(cx).is_some();
        match (left, self.sharing_name()) {
            // It failed before: the person says whether to try again.
            (Some(Left { stuck: Some(why), .. }), Some(_)) => self.left_unfinished(Error::Here(why), cx),
            // Signed out, one that needs the cloud waits.
            (Some(left), _) if (signed_in || left.here) && self.share(Ask::Finish, cx) => {}
            (None, _) if receive.is_some_and(|ask| self.share(ask, cx)) => {}
            (None, _) if self.share_agreed(cx) => {}
            _ => self.look_at_sharing(cx),
        }
        let name = self.sharing_name().filter(|_| arriving);
        self.sync.arriving =
            name.and_then(|name| status(&name, cx)).is_some_and(|status| status.running.is_some());
    }
    /// Shares the open project where the person agreed to before it opened.
    fn share_agreed(&mut self, cx: &mut Context<Self>) -> bool {
        let agreed = (self.session.as_ref()).and_then(|s| cx.global_mut::<Sharing>().agreed.remove(&s.project));
        let Some(workspace) = agreed else { return false };
        if workspace.is_none() || !self.has_file() {
            self.sync.into = workspace;
            self.share_project(cx);
            return true;
        }
        self.share(Ask::Find(workspace), cx)
    }
    /// The window says that something stopped halfway, until it is finished.
    pub(crate) fn left_unfinished(&mut self, why: Error, cx: &mut Context<Self>) {
        let Some(name) = self.sharing_name() else { return };
        let status = cx.global_mut::<Sharing>().projects.entry(name).or_default();
        status.last = Some((Ask::Finish, Err(why)));
        self.show_sync(cx);
        cx.notify();
    }
    pub(crate) fn sharing_look(&self, cx: &mut App) -> Option<Box<Look>> {
        #[cfg(debug_assertions)]
        if let Some(made) = crate::collab::fake_project::project() {
            return Some(Box::new(move || made.check()));
        }
        let mut here = self.sharing(cx)?;
        here.transfer = here.transfer.brief();
        Some(Box::new(move || here.shared(By::Person, |shared| shared.check())))
    }
    /// Asks who is ahead now that something changed, however short ago it
    /// was asked.
    pub(crate) fn look_again(&mut self, cx: &mut Context<Self>) {
        let name = self.sharing_name();
        if let Some(status) = name.and_then(|name| cx.global_mut::<Sharing>().projects.get_mut(&name)) {
            (status.looked, status.again) = (None, status.looking || status.running.is_some());
        }
        self.look_at_sharing(cx);
    }
    /// The project was saved: whether that is something to push is counted
    /// here, and doesn't wait for the cloud to be asked.
    pub(crate) fn count_unsent(&mut self, cx: &mut Context<Self>) {
        let (Some(name), Some(open)) = (self.sharing_name(), self.open_project()) else { return };
        let brought = self.only_brought();
        let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&name) else { return };
        // A pull that was saved is counted too, but nothing to push till then.
        if !brought {
            status.saved();
        }
        if status.state.is_none() {
            return;
        }
        let work = cx.background_spawn(async move {
            let kept = open.keeper.versioned(&open.project, Duration::from_secs(30)).ok()?;
            let history = ProjectHistory::open(&open.profile, &open.project).ok()?;
            let (made, unsent) = history.unsent_made().ok()?;
            (kept && unsent).then_some(made)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let made = work.await;
            let _ = this.update(cx, |this, cx| {
                let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&name) else { return };
                if status.counted(made) {
                    this.look_again(cx);
                }
                this.show_sync(cx);
            });
        })
        .detach();
    }
    /// Asks the cloud who is ahead, unless that was just asked.
    pub(crate) fn look_at_sharing(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.published.as_deref().and_then(crate::takes_panel::document_id) {
            if let Some(session) = &self.session {
                crate::review::fix::opened(&document, &session.project, cx);
            }
            crate::review::links::look_if_old(&document, cx);
        }
        let Some(name) = self.sharing_name() else {
            return;
        };
        let soon = status(&name, cx).is_some_and(|status| {
            status.looking
                || status.running.is_some()
                || status.looked.is_some_and(|at| at.elapsed() < SOON)
        });
        let Some(look) = (!soon).then(|| self.sharing_look(cx)).flatten() else {
            return;
        };
        cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default().looking = true;
        let work = cx.background_spawn(async move { look() });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let state = work.await;
            let again = cx.update(|cx| {
                let status = cx.global_mut::<Sharing>().projects.get_mut(&name)?;
                Some(status.looked(state))
            });
            let _ = this.update(cx, |this, cx| {
                if again == Some(true) {
                    this.look_again(cx);
                }
                this.sharing_changed(cx);
                this.send_first_picture(cx);
                if this.sharing_name().as_deref() == Some(&*name) {
                    if let Some(blocked) = this.newly_blocked(cx) {
                        this.say(blocked, cx);
                    }
                    this.bring_rest(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
/// Looks again whatever was seen a moment ago (review launches).
#[cfg(debug_assertions)]
pub fn look_afresh(editor: &mut Controller, cx: &mut Context<Controller>) {
    if let Some(name) = editor.sharing_name() {
        cx.global_mut::<Sharing>().projects.remove(&name);
    }
    editor.look_at_sharing(cx);
}
/// A pull that a quit or a failure cut short.
struct Left {
    /// Nothing of it comes from the cloud.
    here: bool,
    /// Why it isn't tried again by itself.
    stuck: Option<String>,
}
type Work = dyn FnOnce(&Ask) -> (Result<Done, Error>, Result<Option<State>, Error>) + Send;
type Look = dyn FnOnce() -> Result<Option<State>, Error> + Send;
fn run(shared: &Shared<'_>, ask: &Ask) -> pm_cloud_client::Result<Done> {
    let settled = |settled| match settled {
        Settled::Done => Done::Settled,
        Settled::Ask(asked) => Done::Question(asked),
    };
    let pulled = |pulled| match pulled {
        Pulled::Nothing => Done::UpToDate,
        Pulled::Done(arrived) => Done::Pulled(arrived),
        Pulled::Ask(asked) => Done::Question(asked),
    };
    Ok(match ask {
        Ask::Push { answers, workspace } => {
            let workspace = workspace.as_ref();
            match shared.push(Push { answers, workspace })? {
                Pushed::Nothing => Done::UpToDate,
                Pushed::Done(sent) => Done::Pushed(sent),
                Pushed::Ask(asked) => Done::Question(asked),
                Pushed::PullFirst => Done::PullFirst,
            }
        }
        Ask::Pull(answers) => pulled(shared.pull(Pull { answers })?),
        Ask::Receive(project, answers) => pulled(shared.receive(project, Pull { answers })?),
        Ask::Finish => settled(shared.finish_pull()?),
        Ask::SetAside => {
            shared.set_aside()?;
            Done::Settled
        }
        Ask::Find(_) => Done::Found(shared.find()?),
        Ask::Reconnect(found) => {
            shared.reconnect(found)?;
            Done::Reconnected
        }
        Ask::ReadGuestChanges => Done::GuestChanges(shared.guest_changes()?),
        Ask::AddGuestChange(id, answers) => settled(shared.add_guest_change(id, answers)?),
        Ask::UseNewest(id) => settled(shared.use_newest(id)?),
        Ask::KeepTogether(id, answers) => settled(shared.keep_together(id, answers)?),
        Ask::Expose(exposure) => {
            shared.expose(exposure)?;
            Done::Settled
        }
        Ask::Render(asked) => {
            match shared.ask_render(&asked.id, &asked.to, &asked.comp, &asked.settings)? {
                Asking::Asked(request) => Done::Asked(request),
                Asking::PushFirst => Done::PushFirst,
            }
        }
        Ask::Switch(branch) => pulled(shared.switch(branch)?),
        Ask::NewBranch(name, from) => pulled(shared.switch(&shared.make_branch(name, *from)?)?),
        Ask::Merge { from, into, answers } => pulled(shared.merge(from, into, answers)?),
        Ask::RenameBranch(branch, name) => {
            shared.rename_branch(branch, name)?;
            Done::Settled
        }
        Ask::RemoveBranch(branch) => {
            shared.remove_branch(branch)?;
            Done::Settled
        }
        Ask::RestoreBranch(branch) => {
            shared.restore_branch(branch)?;
            Done::Settled
        }
        Ask::NameVersion(version, name) => {
            shared.name_version(*version, name.as_deref())?;
            Done::Settled
        }
        Ask::GoBack(to) => Done::WentBack(shared.go_back(to)?),
        Ask::LetGo(id, label) => {
            shared.follow_library(id, label)?;
            Done::Settled
        }
    })
}

/// The same for agents (`pm_mcp::sharing`), called on their workers.
pub(crate) struct ForAgents;
static WANTED: OnceLock<async_channel::Sender<Wanted>> = OnceLock::new();
/// An agent's call waiting to hear what is open and who is signed in.
enum Wanted {
    /// The open project with the account, or without one where that will do.
    Project(String, bool, std::sync::mpsc::SyncSender<Option<(Here, String)>>),
    /// Asks for its turn at the session's project, for what it does there and
    /// the transfer to follow it by.
    Turn(String, Ask, Transfer, std::sync::mpsc::SyncSender<Option<Arc<Mutex<()>>>>),
    /// That turn is over: whether it did something, and what a look saw.
    Over(String, bool, Option<Result<Option<State>, Error>>),
    Library(std::sync::mpsc::SyncSender<Option<pm_compat_runner::library_mac::OwnLibrary>>),
    /// The open project alone: its history needs no account.
    Open(String, std::sync::mpsc::SyncSender<Option<OpenProject>>),
    /// The account's calls, who they are and the project they have open.
    Account(String, std::sync::mpsc::SyncSender<Option<(Cloud, String, Link)>>),
    /// An agent did something to the project that its window shows.
    Changed(String),
    /// A sheet for the person. What they do comes back by its [`Told`].
    Sheet(String, serde_json::Value, Told),
}
/// An agent's push, pull or change of branch of the session's project: after
/// the person's own, and shown in the window as theirs is, until it is dropped.
struct Turn {
    project: String,
    did: bool,
    saw: Option<Result<Option<State>, Error>>,
}
impl Turn {
    /// Waits for it; nothing else reads or writes the project's downloads
    /// while the second is locked.
    fn wait(project: String, ask: &Ask, transfer: &Transfer) -> Option<(Self, Arc<Mutex<()>>)> {
        while !transfer.cancelled() {
            let (to, answer) = std::sync::mpsc::sync_channel(1);
            WANTED.get()?.send_blocking(Wanted::Turn(project.clone(), ask.clone(), transfer.clone(), to)).ok()?;
            if let Some(downloads) = answer.recv().ok()? {
                return Some((Self { project, did: false, saw: None }, downloads));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }
}
/// Does `work`, whose `transfer` ends once the agent's run is `stopped`.
fn until_stopped<T>(stopped: &(dyn Fn() -> bool + Sync), transfer: &Transfer, work: impl FnOnce() -> T) -> T {
    let (working, over) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|all| {
        // Dropped with the work, also where that panics.
        let _working = working;
        all.spawn(move || {
            while over.recv_timeout(Duration::from_millis(100)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                if stopped() {
                    return transfer.cancel();
                }
            }
        });
        work()
    })
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(to) = WANTED.get() {
            let _ = to.send_blocking(Wanted::Over(std::mem::take(&mut self.project), self.did, self.saw.take()));
        }
    }
}
/// Asks the main thread, for a worker.
fn wanted<T>(of: impl FnOnce(std::sync::mpsc::SyncSender<Option<T>>) -> Wanted) -> Option<T> {
    let (here, answer) = std::sync::mpsc::sync_channel(1);
    WANTED.get()?.send_blocking(of(here)).ok()?;
    answer.recv_timeout(Duration::from_secs(30)).ok()?
}
/// What agents wait to hear from the person.
static ASKS: LazyLock<Asks> = LazyLock::new(Asks::default);
/// How long one call waits for them; it can be made again.
const ANSWER: Duration = Duration::from_secs(40);
const NEEDS_FILE: &str = "This needs a project saved as a file and open in a window.";
impl ForAgents {
    fn open(&self, project: &str) -> pm_mcp::Result<OpenProject> {
        wanted(|to| Wanted::Open(project.to_owned(), to))
            .ok_or_else(|| pm_mcp::Error::invalid(NEEDS_FILE))
    }
}
impl pm_mcp::sharing::Sharing for ForAgents {
    fn call(
        &self,
        project: &str,
        tool: &str,
        args: &serde_json::Value,
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> pm_mcp::Result<serde_json::Value> {
        let invalid = |why: String| pm_mcp::Error::invalid(why);
        match tool {
            "ask_person" => {
                let open = |told| {
                    if let Some(to) = WANTED.get() {
                        let _ = to.send_blocking(Wanted::Sheet(project.to_owned(), args.clone(), told));
                    }
                };
                return ASKS.ask(project, args, ANSWER, open).map_err(invalid);
            }
            "list_workspaces" => {
                let account = wanted(|to| Wanted::Account(project.to_owned(), to));
                let (cloud, me, link) =
                    account.ok_or_else(|| invalid("Workspaces need a signed-in Powermove account.".into()))?;
                let mut said =
                    crate::collab::agent::read(&cloud, &me, &link, args["workspace"].as_str()).map_err(invalid)?;
                said["note"] = serde_json::json!(pm_mcp::sharing::NOTE);
                return Ok(said);
            }
            "project_history" if matches!(args["op"].as_str(), Some("versions" | "branches" | "changes")) => {
                let open = self.open(project)?;
                if args["extension"].is_string() {
                    return crate::collab::history::extension_versions(&open, args).map_err(invalid);
                }
                let history = ProjectHistory::open(&open.profile, &open.project).map_err(|e| invalid(e.to_string()))?;
                return match args["op"].as_str() {
                    Some("branches") => pm_compat_runner::shared_tools::branches(&history),
                    Some("changes") => pm_compat_runner::shared_tools::changes(&history, args),
                    _ => pm_compat_runner::shared_tools::versions(&history, args),
                };
            }
            _ => {}
        }
        if tool == "library_sync" {
            let library = wanted(Wanted::Library).ok_or_else(|| {
                pm_mcp::Error::invalid(here!("Keeping the Library on all Macs needs a signed-in account."))
            })?;
            return crate::library_sync::for_agent(library, args);
        }
        // This Mac's own history has it all for these: they need no account.
        let alone = matches!(tool, "change_branch" | "name_version" | "restore_version");
        let (here, name) = wanted(|here| Wanted::Project(project.to_owned(), alone, here)).ok_or_else(|| {
            invalid(match alone {
                true => NEEDS_FILE.into(),
                false => "Sharing needs a project saved as a file, open in a window, and a signed-in account.".into(),
            })
        })?;
        let (mut turn, downloads) = match Ask::of_agent(tool) {
            Some(ask) => {
                let turn = until_stopped(stopped, &here.transfer, || Turn::wait(name, &ask, &here.transfer));
                let (turn, downloads) = turn.ok_or_else(|| invalid(NEEDS_FILE.into()))?;
                (Some(turn), Some(downloads))
            }
            None => (None, None),
        };
        let _one = downloads.as_ref().map(|downloads| downloads.lock());
        let mut said = None;
        let done = until_stopped(stopped, &here.transfer, || here.shared(By::Agent, |shared| {
            said = Some(match tool {
                "restore_version" => crate::collab::history::restore_now(shared, &here.mac, args).map_err(invalid),
                _ => pm_compat_runner::shared_tools::call(shared, tool, args),
            });
            Ok(())
        }));
        if let Some(turn) = &mut turn {
            let status = said.as_ref().and_then(|said| said.as_ref().ok()?["status"].as_str());
            turn.did = matches!(status, Some("pushed" | "pulled" | "done"));
            // A stopped one asks nothing more: the window looks again itself.
            let looks = !here.account.id.is_empty() && !here.transfer.cancelled();
            turn.saw = looks.then(|| here.shared(By::Person, |shared| shared.check()));
        }
        let look = turn.is_none() && tool != "project_history" || here.transfer.cancelled();
        if let Some(to) = WANTED.get().filter(|_| look) {
            drop(turn);
            let _ = to.send_blocking(Wanted::Changed(project.to_owned()));
        }
        done.map_err(|e| pm_mcp::Error::invalid(e.to_string()))?;
        said.expect("called")
    }
}
/// Answers agents' calls from here on.
fn serve_agents(cx: &mut App) {
    let (to, wanted) = async_channel::unbounded::<Wanted>();
    if WANTED.set(to).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(call) = wanted.recv().await {
            cx.update(|cx| match call {
                Wanted::Library(to) => {
                    let _ = to.send(crate::library_sync::here(cx));
                }
                Wanted::Project(project, signed_out, to) => {
                    let editor = agent::editor(&project, cx);
                    let here = editor.and_then(|editor| {
                        let here = editor.update(cx, |c, cx| {
                            let alone = |project| Here { on: c.branch(), ..Here::alone(project) };
                            let open = || c.open_project().filter(|_| signed_out).map(alone);
                            c.sharing(cx).or_else(open)
                        })?;
                        Some((here, editor.read(cx).sharing_name()?))
                    });
                    let _ = to.send(here);
                }
                Wanted::Turn(project, ask, transfer, to) => {
                    let shown = cx.global_mut::<Sharing>().projects.entry(project.clone()).or_default();
                    let turn = shown.turn(ask, transfer);
                    if let Some(editor) = agent::editor(&project, cx).filter(|_| turn.is_some()) {
                        editor.update(cx, |c, cx| {
                            c.show_sync(cx);
                            c.show_footage(cx);
                            c.follow_sharing(cx);
                            cx.notify();
                        });
                    }
                    let _ = to.send(turn);
                }
                Wanted::Over(project, did, saw) => {
                    // Gone when the account signed out meanwhile.
                    let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&project) else { return };
                    let next = status.over(did, saw);
                    if let Some(editor) = agent::editor(&project, cx) {
                        editor.update(cx, |c, cx| c.agent_was_at(did, next, cx));
                    }
                }
                Wanted::Open(project, to) => {
                    let editor = agent::editor(&project, cx);
                    let _ = to.send(editor.and_then(|editor| editor.read(cx).open_project()));
                }
                Wanted::Account(project, to) => {
                    let link = agent::editor(&project, cx).map(|editor| editor.read(cx).cloud_link());
                    let me = crate::collab::person::account(cx);
                    let account = crate::collab::cloud(cx).zip(me);
                    let _ = to.send(account.map(|(cloud, me)| (cloud, me, link.unwrap_or_default())));
                }
                Wanted::Changed(project) => {
                    if let Some(editor) = agent::editor(&project, cx) {
                        editor.update(cx, |c, cx| c.look_again(cx));
                    }
                }
                Wanted::Sheet(project, request, told) => agent::ask(&project, request, told, cx),
            });
        }
    })
    .detach();
}

/// Whether a quit came in the middle of a pull, a merge or a switch of the
/// project in the file at `path`. The project was saved before it began: what
/// isn't saved is the step itself, which goes on once the project is open.
pub(crate) fn left_halfway(profile: &std::path::Path, path: &std::path::Path) -> bool {
    pm_project_history::pull::unfinished(profile).iter().any(|history| {
        let its = history.sidecar().is_ok_and(|kept| kept.file.is_some_and(|file| file.path == path));
        its && history.pull().is_ok_and(|pull| pull.is_some_and(|pull| !pull.stuck()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_cloud_client::{shared::{Behind, Presence}, wire::people::Role};

    fn ahead(ahead: usize) -> State {
        State {
            role: Role::Member,
            branch: Default::default(),
            presence: Presence::Shared,
            newest: None,
            arriving: false,
            ahead,
            behind: Behind::default(),
            newer: Behind::default(),
            pulls: vec![],
            waiting: false,
            going: vec![],
            guests_changes: vec![],
            blocked: vec![],
        }
    }
    #[test]
    fn a_step_a_quit_cut_short_is_known_by_the_projects_file() {
        let dir = tempfile::tempdir().unwrap();
        let (_actor, versions) = crate::versions::tests::opened(dir.path(), &crate::versions::tests::titles("Hello"));
        let (profile, file, history) = (dir.path().join("profile"), dir.path().join("Titles.pmv"), versions.history());
        assert!(!left_halfway(&profile, &file));
        let head = history.head().unwrap().unwrap();
        history.stage().unwrap().ready(head, None, "Switched to Main", Default::default(), serde_json::json!({})).unwrap();
        assert!(left_halfway(&profile, &file));
        assert!(!left_halfway(&profile, &dir.path().join("Other.pmv")));
        history.set_aside().unwrap();
        assert!(!left_halfway(&profile, &file));
    }
    #[test]
    fn a_transfer_ends_with_the_run_it_is_for() {
        let (transfer, stopped) = (Transfer::default(), AtomicBool::new(false));
        let heard = || stopped.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(until_stopped(&heard, &transfer, || 1), 1);
        assert!(!transfer.cancelled());
        until_stopped(&heard, &transfer, || {
            stopped.store(true, std::sync::atomic::Ordering::Relaxed);
            let from = Instant::now();
            while !transfer.cancelled() {
                assert!(from.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        // Nor does one wait for its turn any more.
        assert!(Turn::wait("film".into(), &Ask::of_agent("push_project").unwrap(), &transfer).is_none());
    }
    /// An edit is something to push from the moment it is saved, and stays so
    /// when a look that began before it comes back without it.
    #[test]
    fn a_saved_edit_is_there_to_push_at_once() {
        let mut status = Status { state: Some(ahead(0)), looking: true, ..Status::default() };
        status.saved();
        assert_eq!(status.state.as_ref().unwrap().ahead, 1);
        assert!(!status.counted(Some(3)));
        assert_eq!(status.state.as_ref().unwrap().ahead, 3);
        assert!(status.looked(Ok(Some(ahead(0)))), "it is looked at again");
        assert!(!status.looked(Ok(Some(ahead(3)))), "and that is enough");
        assert_eq!(status.state.as_ref().unwrap().ahead, 3);
    }
    /// What a pull brought saves itself, and is nobody's to push: the button
    /// went from Up to Date to Push and back when that save was quick.
    #[test]
    fn a_pull_that_is_saved_is_nothing_to_push() {
        let transfer = Transfer::default();
        let mut status = Status { state: Some(ahead(0)), ..Status::default() };
        status.begin(Ask::Pull(Answers::default()), transfer.clone(), false);
        let version = |digit: &str| digit.repeat(40).parse::<ObjectId>().unwrap();
        transfer.took(pm_cloud_client::transfer::Took { went: (version("a"), version("b")), label: "Pulled".into() });
        status.saved();
        assert_eq!(status.state.as_ref().unwrap().ahead, 0);
        status.over(true, None);
        status.saved();
        assert_eq!(status.state.unwrap().ahead, 1, "an edit after it is");
    }
    /// An edit taken back leaves nothing to push: the cloud is asked.
    #[test]
    fn a_save_that_came_to_nothing_is_looked_at() {
        let mut status = Status { state: Some(ahead(0)), ..Status::default() };
        status.saved();
        assert!(status.counted(None));
        assert!(!status.looked(Ok(Some(ahead(0)))));
        assert_eq!(status.state.unwrap().ahead, 0);
        // A project nobody shares has nothing to push.
        let mut alone = Status::default();
        alone.saved();
        assert!(alone.state.is_none());
    }
    fn push() -> Ask {
        Ask::Push { answers: Answers::default(), workspace: None }
    }
    #[test]
    fn originals_somebody_stopped_wait_until_something_new_comes() {
        let mut status = Status { rest: Some(Transfer::default()), ..Default::default() };
        status.first.insert("boat".into());
        status.hold();
        assert!(status.rest.as_ref().unwrap().cancelled() && status.first.is_empty());
        status.begin(push(), Transfer::default(), false);
        assert!(status.held);
        status.begin(Ask::of_agent("pull_project").unwrap(), Transfer::default(), false);
        assert!(!status.held);
    }
    #[test]
    fn a_window_is_busy_while_an_agent_works_and_what_was_answered_goes_next() {
        let mut status = Status { rest: Some(Transfer::default()), rested: true, ..Default::default() };
        status.last = Some((Ask::Finish, Err(Error::Offline)));
        let of_agent = |tool| Ask::of_agent(tool).unwrap();
        assert!(status.turn(of_agent("pull_project"), Transfer::default()).is_some());
        // It is shown, and can be stopped, as the person's own.
        assert!(matches!(status.running, Some((Ask::Pull(_), _))) && status.coming() && !status.rested);
        assert!(status.rest.as_ref().unwrap().cancelled());
        // One thing at a time, whoever asks. Only an answer is kept for later.
        assert!(status.turn(of_agent("push_project"), Transfer::default()).is_none());
        assert_eq!(status.waits(&mut Ask::Switch(BranchId::default())), Some(false));
        assert_eq!(status.waits(&mut push()), Some(true));
        assert_eq!(status.waits(&mut push()), Some(false));
        assert!(matches!(status.over(true, Some(Ok(None))), Some(Ask::Push { .. })));
        assert!(status.running.is_none() && status.next.is_none() && status.last.is_none());
        assert_eq!(status.waits(&mut push()), None);
        // The person's own isn't followed by another press of theirs.
        status.begin(push(), Transfer::default(), false);
        assert_eq!(status.waits(&mut push()), Some(false));
    }
    #[test]
    fn what_is_asked_again_is_about_the_branch_it_was_first_asked_on() {
        let (first, now) = (BranchId::default(), BranchId::new("0f7f4c6e-3b0e-4c56-a1f2-6d2f0f0a9b11").unwrap());
        let answers = || Answers { on: Some(first.clone()), ..Default::default() };
        for mut ask in [Ask::Pull(answers()), Ask::Push { answers: answers(), workspace: None }] {
            assert_eq!(ask.on(Some(now.clone())), Some(first.clone()));
        }
        assert_eq!(push().on(Some(now.clone())), Some(now.clone()));
        // These name their own, or finish what was begun on whichever it was.
        for mut ask in [Ask::Finish, Ask::Switch(first.clone()), Ask::Merge { from: first.clone(), into: now.clone(), answers: answers() }] {
            assert_eq!(ask.on(Some(now.clone())), None);
        }
    }
}
