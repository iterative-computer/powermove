//! Shared projects in the app: what the title bar and the sharing sheets
//! show of each open one ([`Status`]), and the push, pull and look they ask
//! for. The work itself is `pm_cloud_client::shared`, off the main thread;
//! one thing at a time per project.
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
    person::{Key, Person},
    shared::{
        Answers, Arrived, Asked, Found, GuestChange, NotHere, Pull, Pulled, Push, Pushed, Sent, Settled,
        Shared, State,
        render::{Asking, Renderer},
    },
    transfer::{Progress, Transfer},
    wire::{
        ExtensionCloudId, Uuid,
        people::Project,
        renders::{RenderDetail, RenderRequest, RenderState},
        sync::Exposure,
    },
};
use pm_compat_runner::shared_mac::{By, Here, OpenProject, Window, roomy};
use pm_kernel::Snapshot;
use pm_model::Document;
use pm_project_history::ProjectHistory;
use pm_protocol::priority::ExportSettings;
use pm_text::project_fonts::FontsLock;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

/// How often an open shared project is looked at while the app is in front.
const LOOK: Duration = Duration::from_secs(120);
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
    /// The shared projects this file belongs to.
    Find,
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
    /// Copies a team's extension into the person's own Library; true: and
    /// keeps the two together.
    AddToMine(ExtensionCloudId, bool, Answers),
    /// Lets guests read what a push withheld from them.
    Expose(Exposure),
    /// Asks someone in the project to render a composition as it is here.
    Render(Box<AskedRender>),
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
    /// All that can be had is here, until the next push or pull.
    rested: bool,
    /// The last try to bring the rest came to nothing.
    failed: bool,
    /// One thing at a time reads and writes the project's downloads.
    downloads: Arc<Mutex<()>>,
    followed: bool,
    looking: bool,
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
}

struct Sharing {
    /// By the session's project.
    projects: BTreeMap<String, Status>,
    keys: BTreeMap<String, Arc<dyn Key>>,
    /// Shared projects being opened here, by document id.
    receiving: BTreeMap<String, Project>,
    /// Whether the person plays or exports: transfers go slow meanwhile.
    busy: Arc<AtomicBool>,
    /// By the request's id.
    renders: BTreeMap<String, Render>,
}
impl Global for Sharing {}
/// Someone else's render, made here.
pub struct Render {
    /// In thousandths. Sending the video follows, in `transfer`.
    pub drawn: Arc<AtomicU32>,
    pub transfer: Transfer,
    /// How it ended.
    pub ended: Option<Result<RenderRequest, Error>>,
}

pub fn init(cx: &mut App) {
    if cx.has_global::<Sharing>() {
        return;
    }
    cx.set_global(Sharing {
        projects: BTreeMap::new(),
        keys: BTreeMap::new(),
        receiving: BTreeMap::new(),
        busy: Arc::default(),
        renders: BTreeMap::new(),
    });
    serve_agents(cx);
    crate::cloud::on_change(cx, |who, cx| {
        if who.is_none() {
            // Nobody signed in: nothing of the account's stays on screen.
            for (_, render) in std::mem::take(&mut cx.global_mut::<Sharing>().renders) {
                render.transfer.cancel();
            }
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
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(LOOK).await;
            cx.update(|cx| {
                if cx.active_window().is_some() {
                    look_at_all(cx);
                }
            });
        }
    })
    .detach();
}
/// The app came to the front, or a project opened.
pub fn look_at_all(cx: &mut App) {
    let editors = crate::entry::editors(cx);
    // Home has the projects, invites and notices of others.
    if editors.iter().any(|editor| editor.read(cx).home) {
        crate::collab::refresh_if_old(cx);
    }
    if editors.iter().any(|editor| editor.read(cx).shows_workspaces()) {
        crate::collab::settings::refresh_if_old(cx);
    }
    for editor in editors {
        editor.update(cx, |c, cx| c.look_at_sharing(cx));
    }
}
pub fn status<'a>(project: &str, cx: &'a App) -> Option<&'a Status> {
    cx.try_global::<Sharing>()?.projects.get(project)
}
/// The person's key at this Mac, for `account`. Debug builds and tests only
/// pretend: they never show a prompt or make a key.
pub(crate) fn key(profile: &Path, account: &str, cx: &mut App) -> Arc<dyn Key> {
    let keys = &mut cx.global_mut::<Sharing>().keys;
    keys.entry(account.to_owned()).or_insert_with(|| new_key(profile, account)).clone()
}
#[cfg(not(debug_assertions))]
fn new_key(profile: &Path, account: &str) -> Arc<dyn Key> {
    Arc::new(pm_cloud_client::person::Enclave::new(profile, account))
}
/// `PM_NATIVE_PRETEND_KEYS=<folder>` keeps one for each account there, so a
/// scratch profile is the same Mac at every launch.
#[cfg(debug_assertions)]
fn new_key(_: &Path, account: &str) -> Arc<dyn Key> {
    use pm_cloud_client::person::Pretend;
    let kept = std::env::var_os("PM_NATIVE_PRETEND_KEYS").map(|folder| {
        Pretend::kept(&Path::new(&folder).join(account)).expect("the folder of pretend keys")
    });
    Arc::new(kept.unwrap_or_default())
}
/// The key this Mac signs the account's Library with, asking nobody.
#[cfg(not(debug_assertions))]
pub(crate) fn library_key(profile: &Path, account: &str) -> Arc<dyn Key> {
    Arc::new(pm_cloud_client::person::Enclave::quiet(profile, account))
}
#[cfg(debug_assertions)]
pub(crate) fn library_key(profile: &Path, account: &str) -> Arc<dyn Key> {
    new_key(profile, account)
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
    }
}

impl Controller {
    /// Its open project and the account, for a worker. `None` signed out, or
    /// for a project that isn't a file of its own.
    pub(crate) fn sharing(&self, cx: &mut App) -> Option<Here> {
        let account = crate::cloud::shared_account(cx)?;
        Some(Here {
            cloud: crate::collab::cloud(cx)?,
            key: key(&self.profile, &account.id, cx),
            account,
            mac: self.open_project()?,
            transfer: Transfer::new(cx.global::<Sharing>().busy.clone()),
        })
    }
    /// The open project alone, which needs no account.
    fn open_project(&self) -> Option<OpenProject> {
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
        Link {
            project: kept.cloud_project.and_then(Uuid::new),
            workspace: kept.workspace.and_then(Uuid::new),
        }
    }
    pub(crate) fn sharing_name(&self) -> Option<String> {
        Some(self.session.as_ref()?.project.clone())
    }
    /// What does an [`Ask`] on a worker and looks again after, and the
    /// transfer to follow it by.
    fn sharing_work(&self, cx: &mut App) -> Option<(Transfer, Box<Work>)> {
        #[cfg(debug_assertions)]
        if let Some(made) = crate::collab::fake_project::project() {
            let transfer = Transfer::default();
            let follow = transfer.clone();
            return Some((transfer, Box::new(move |ask| (made.run(ask, &follow), made.check()))));
        }
        let here = self.sharing(cx)?;
        let transfer = here.transfer.clone();
        let work = move |ask: &Ask| {
            let done = here.shared(By::Person, |shared| run(shared, ask));
            (done, here.shared(By::Person, |shared| shared.check()))
        };
        Some((transfer, Box::new(work)))
    }
    /// Starts `ask` for the open project; [`status`] says how it goes. False
    /// when it can't be now: signed out, no file yet, or something runs.
    pub fn share(&mut self, ask: Ask, cx: &mut Context<Self>) -> bool {
        let Some(name) = self.sharing_name() else {
            return false;
        };
        if status(&name, cx).is_some_and(|status| status.running.is_some()) {
            return false;
        }
        let Some((transfer, work)) = self.sharing_work(cx) else {
            return false;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        shown.running = Some((ask.clone(), transfer));
        // It goes on after this.
        if let Some(rest) = &shown.rest {
            rest.cancel();
        }
        shown.rested = false;
        let downloads = shown.downloads.clone();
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
                }
                cx.notify();
            });
        })
        .detach();
        self.follow_sharing(cx);
        true
    }
    /// Brings the whole files the open project so far plays small copies of.
    pub(crate) fn bring_rest(&mut self, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        if crate::collab::fake_project::project().is_some() {
            return;
        }
        let Some(name) = self.sharing_name() else {
            return;
        };
        let now = status(&name, cx).is_some_and(|status| {
            status.running.is_none() && status.rest.is_none() && !status.rested
        });
        let Some(here) = now.then(|| self.sharing(cx)).flatten() else {
            return;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        shown.rest = Some(here.transfer.clone());
        shown.failed = false;
        let downloads = shown.downloads.clone();
        let work = cx.background_spawn(async move {
            let _one = downloads.lock();
            here.shared(By::Person, |shared| shared.fetch_rest())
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
                }
                cx.notify();
            });
        })
        .detach();
        self.follow_sharing(cx);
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
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let runs = this.update(cx, |this, cx| {
                    let busy = crate::export_coordinator::exporting()
                        || crate::entry::editors(cx).iter().any(|other| {
                            // This one is being updated: it can't be read.
                            other.entity_id() != cx.entity_id() && other.read(cx).playing()
                        })
                        || this.playing();
                    cx.global::<Sharing>().busy.store(busy, Ordering::Relaxed);
                    this.show_sync(cx);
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
        let work = cx.background_spawn(async move {
            let file = pm_cloud_client::shared::receive(&profile, &project, &folder);
            (project, file)
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let (project, file) = work.await;
            let _ = this.update(cx, |this, cx| {
                match file {
                    Ok(file) => {
                        cx.global_mut::<Sharing>()
                            .receiving
                            .insert(project.document_id.clone(), project);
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
        let history = project.and_then(|id| ProjectHistory::open(&self.profile, &id).ok());
        let pull = history.as_ref().and_then(|history| history.pull().ok().flatten());
        let arriving = history.is_some_and(|history| {
            matches!(history.head(), Ok(None))
                && history.sidecar().is_ok_and(|known| known.cloud_project.is_some())
        });
        let answers = Answers::default();
        let receive = match receiving {
            Some(project) => Some(Ask::Receive(project, answers)),
            None => arriving.then_some(Ask::Pull(answers)),
        };
        let arriving = receive.is_some();
        match (pull, self.sharing_name()) {
            // It failed before: the person says whether to try again.
            (Some(pull), Some(name)) if pull.stuck() => {
                let why = pull.failure().unwrap_or("The pull didn’t finish.").to_owned();
                let status = cx.global_mut::<Sharing>().projects.entry(name).or_default();
                status.last = Some((Ask::Finish, Err(Error::Here(why))));
                self.show_sync(cx);
                cx.notify();
            }
            (Some(_), _) if self.share(Ask::Finish, cx) => {}
            (None, _) if receive.is_some_and(|ask| self.share(ask, cx)) => {}
            _ => self.look_at_sharing(cx),
        }
        let name = self.sharing_name().filter(|_| arriving);
        self.sync.arriving =
            name.and_then(|name| status(&name, cx)).is_some_and(|status| status.running.is_some());
    }
    fn sharing_look(&self, cx: &mut App) -> Option<Box<Look>> {
        #[cfg(debug_assertions)]
        if let Some(made) = crate::collab::fake_project::project() {
            return Some(Box::new(move || made.check()));
        }
        let here = self.sharing(cx)?;
        Some(Box::new(move || here.shared(By::Person, |shared| shared.check())))
    }
    /// Asks who is ahead now that something changed, however short ago it
    /// was asked.
    pub(crate) fn look_again(&mut self, cx: &mut Context<Self>) {
        let name = self.sharing_name();
        if let Some(status) = name.and_then(|name| cx.global_mut::<Sharing>().projects.get_mut(&name)) {
            status.looked = None;
        }
        self.look_at_sharing(cx);
    }
    /// Asks the cloud who is ahead, unless that was just asked.
    pub(crate) fn look_at_sharing(&mut self, cx: &mut Context<Self>) {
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
            cx.update(|cx| {
                if let Some(status) = cx.global_mut::<Sharing>().projects.get_mut(&name) {
                    (status.looking, status.looked) = (false, Some(Instant::now()));
                    if status.running.is_none() {
                        status.saw(state);
                    }
                }
            });
            let _ = this.update(cx, |this, cx| {
                this.sharing_changed(cx);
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
type Work = dyn FnOnce(&Ask) -> (Result<Done, Error>, Result<Option<State>, Error>) + Send;
type Look = dyn FnOnce() -> Result<Option<State>, Error> + Send;
fn run(shared: &Shared<'_>, ask: &Ask) -> pm_cloud_client::Result<Done> {
    let settled = |settled| match settled {
        Settled::Done => Done::Settled,
        Settled::Ask(asked) => Done::Question(asked),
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
        Ask::Pull(answers) => match shared.pull(Pull { answers })? {
            Pulled::Nothing => Done::UpToDate,
            Pulled::Done(arrived) => Done::Pulled(arrived),
            Pulled::Ask(asked) => Done::Question(asked),
        },
        Ask::Receive(project, answers) => match shared.receive(project, Pull { answers })? {
            Pulled::Nothing => Done::UpToDate,
            Pulled::Done(arrived) => Done::Pulled(arrived),
            Pulled::Ask(asked) => Done::Question(asked),
        },
        Ask::Finish => {
            shared.finish_pull()?;
            Done::Settled
        }
        Ask::SetAside => {
            shared.history.set_aside()?;
            Done::Settled
        }
        Ask::Find => Done::Found(shared.find()?),
        Ask::Reconnect(found) => {
            shared.reconnect(found)?;
            Done::Reconnected
        }
        Ask::ReadGuestChanges => Done::GuestChanges(shared.guest_changes()?),
        Ask::AddGuestChange(id, answers) => settled(shared.add_guest_change(id, answers)?),
        Ask::UseNewest(id) => settled(shared.use_newest(id)?),
        Ask::AddToMine(id, together, answers) => {
            settled(shared.add_to_mine(id, *together, answers)?)
        }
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
    })
}

/// The render asked for as `id`, once [`render`] started it.
pub fn rendering<'a>(id: &Uuid, cx: &'a App) -> Option<&'a Render> {
    cx.try_global::<Sharing>()?.renders.get(id.as_str())
}
/// Says yes to a render of `project` someone asked this account for, which
/// the person signs, and makes it. Of one already said yes to, what a quit or
/// a lost connection left undone.
pub fn render(profile: PathBuf, project: Project, shown: RenderDetail, cx: &mut App) {
    let Some(cloud) = crate::cloud::shared_projects(cx) else {
        return;
    };
    let Some(account) = crate::cloud::shared_account(cx) else {
        return;
    };
    let id = shown.request.id.to_string();
    if rendering(&shown.request.id, cx).is_some_and(|render| render.ended.is_none()) {
        return;
    }
    let key = key(&profile, &account.id, cx);
    let sharing = cx.global_mut::<Sharing>();
    let (drawn, transfer) = (Arc::<AtomicU32>::default(), Transfer::new(sharing.busy.clone()));
    let render = Render {
        drawn: drawn.clone(),
        transfer: transfer.clone(),
        ended: None,
    };
    sharing.renders.insert(id.clone(), render);
    let render = move || {
        let renderer = Renderer {
            cloud: &cloud,
            profile: &profile,
            transfer: &transfer,
            project: &project,
        };
        let person = Person {
            cloud: &cloud,
            account: &account.id,
            key: &*key,
        };
        let accepted = match shown.request.state {
            RenderState::Accepted => shown.request,
            _ => renderer.accept(&person, &shown)?,
        };
        crate::render_request::deliver(&renderer, &accepted, &|share| {
            drawn.store((share * 1000.) as u32, Ordering::Relaxed);
            !transfer.cancelled()
        })
    };
    let work = cx.background_spawn(async move {
        roomy(render).unwrap_or_else(|e| Err(Error::Here(e.to_string())))
    });
    cx.spawn(async move |cx| {
        let ended = work.await;
        cx.update(|cx| {
            if let Some(render) = cx.global_mut::<Sharing>().renders.get_mut(&id) {
                render.ended = Some(ended);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The same for agents (`pm_mcp::sharing`), called on their workers.
pub(crate) struct ForAgents;
static WANTED: OnceLock<async_channel::Sender<Wanted>> = OnceLock::new();
/// An agent's call waiting to hear what is open and who is signed in.
enum Wanted {
    Project(String, std::sync::mpsc::SyncSender<Option<Here>>),
    Library(std::sync::mpsc::SyncSender<Option<pm_compat_runner::library_mac::OwnLibrary>>),
    /// The open project alone: its history needs no account.
    Open(String, std::sync::mpsc::SyncSender<Option<OpenProject>>),
    /// The account's calls, who they are and the project they have open.
    Account(String, std::sync::mpsc::SyncSender<Option<(Cloud, String, Link)>>),
    /// A sheet for the person. What they do comes back by its [`Told`].
    Sheet(String, serde_json::Value, Told),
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
impl ForAgents {
    fn open(&self, project: &str) -> pm_mcp::Result<OpenProject> {
        wanted(|to| Wanted::Open(project.to_owned(), to))
            .ok_or_else(|| pm_mcp::Error::invalid("This needs a project saved as a file and open in a window."))
    }
}
impl pm_mcp::sharing::Sharing for ForAgents {
    fn call(
        &self,
        project: &str,
        tool: &str,
        args: &serde_json::Value,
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
            "restore_version" => return crate::collab::history::restore_now(&self.open(project)?, args).map_err(invalid),
            "project_history" if args["op"] == "versions" => {
                let open = self.open(project)?;
                if args["extension"].is_string() {
                    return crate::collab::history::extension_versions(&open, args).map_err(invalid);
                }
                let history = ProjectHistory::open(&open.profile, &open.project).map_err(|e| invalid(e.to_string()))?;
                return pm_compat_runner::shared_tools::versions(&history, args);
            }
            _ => {}
        }
        if tool == "library_sync" {
            let library = wanted(Wanted::Library).ok_or_else(|| {
                pm_mcp::Error::invalid("Keeping the Library on all Macs needs a signed-in account.")
            })?;
            return crate::library_sync::for_agent(library, args);
        }
        let here = wanted(|here| Wanted::Project(project.to_owned(), here))
            .ok_or_else(|| {
                pm_mcp::Error::invalid(
                    "Sharing needs a project saved as a file, open in a window, and a signed-in account.",
                )
            })?;
        let mut said = None;
        let done = here.shared(By::Agent, |shared| {
            said = Some(pm_compat_runner::shared_tools::call(shared, tool, args));
            Ok(())
        });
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
                Wanted::Project(project, to) => {
                    let editor = agent::editor(&project, cx);
                    let _ = to.send(editor.and_then(|editor| editor.update(cx, |c, cx| c.sharing(cx))));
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
                Wanted::Sheet(project, request, told) => agent::ask(&project, request, told, cx),
            });
        }
    })
    .detach();
}
