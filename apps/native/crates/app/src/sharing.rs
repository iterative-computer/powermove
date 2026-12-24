//! Shared projects in the app: what the title bar and the sharing sheets
//! show of each open one ([`Status`]), and the push, pull and look they ask
//! for. The work itself is `pm_cloud_client::shared`, off the main thread;
//! one thing at a time per project.
use crate::session::Controller;
use gpui::{App, AppContext as _, Context, Global, WeakEntity};
use pm_cloud_client::{
    Error,
    person::Key,
    shared::{
        Answers, Arrived, Asked, Found, Pull, Pulled, Push, Pushed, Sent, Settled, Shared, State,
    },
    transfer::{Progress, Transfer},
    wire::{ExtensionCloudId, Uuid, people::Project, sync::Exposure},
};
use pm_compat_runner::shared_mac::{By, Here, OpenProject, Window};
use pm_kernel::Snapshot;
use pm_model::Document;
use pm_project_history::ProjectHistory;
use pm_text::project_fonts::FontsLock;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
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
}
/// What came of it.
#[derive(Clone, Debug)]
pub enum Done {
    Pushed(Sent),
    Pulled(Arrived),
    /// Both sides have everything.
    UpToDate,
    PullFirst,
    Found(Vec<Found>),
    Reconnected,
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
    looking: bool,
    looked: Option<Instant>,
}
impl Status {
    pub fn progress(&self) -> Option<Progress> {
        self.running.as_ref().map(|(_, transfer)| transfer.progress())
    }
    /// What a look came back with. One that failed leaves what was known.
    fn saw(&mut self, state: Result<Option<State>, Error>) {
        match state {
            Ok(state) => (self.state, self.offline) = (state, false),
            Err(error) => self.offline = error.passes(),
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
}
impl Global for Sharing {}

pub fn init(cx: &mut App) {
    if cx.has_global::<Sharing>() {
        return;
    }
    cx.set_global(Sharing {
        projects: BTreeMap::new(),
        keys: BTreeMap::new(),
        receiving: BTreeMap::new(),
        busy: Arc::default(),
    });
    serve_agents(cx);
    crate::cloud::on_change(cx, |who, cx| {
        if who.is_none() {
            // Nobody signed in: nothing of the account's stays on screen.
            for (_, status) in std::mem::take(&mut cx.global_mut::<Sharing>().projects) {
                if let Some((_, transfer)) = status.running {
                    transfer.cancel();
                }
            }
        } else {
            look_at_all(cx);
        }
    });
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
    for editor in crate::entry::editors(cx) {
        editor.update(cx, |c, cx| c.look_at_sharing(cx));
    }
}
pub fn status<'a>(project: &str, cx: &'a App) -> Option<&'a Status> {
    cx.try_global::<Sharing>()?.projects.get(project)
}
/// The person's key at this Mac, for `account`. Debug builds and tests only
/// pretend: they never show a prompt or make a key.
fn key(profile: &Path, account: &str, cx: &mut App) -> Arc<dyn Key> {
    let keys = &mut cx.global_mut::<Sharing>().keys;
    keys.entry(account.to_owned()).or_insert_with(|| new_key(profile, account)).clone()
}
#[cfg(not(debug_assertions))]
fn new_key(profile: &Path, account: &str) -> Arc<dyn Key> {
    Arc::new(pm_cloud_client::person::Enclave::new(profile, account))
}
#[cfg(debug_assertions)]
fn new_key(_: &Path, _: &str) -> Arc<dyn Key> {
    Arc::<pm_cloud_client::person::Pretend>::default()
}

/// What only this window knows of its project.
struct Editor(crate::project_extensions::Inventory);
impl Window for Editor {
    fn extensions(
        &self,
        project: &Snapshot,
        before: &serde_json::Value,
    ) -> Result<pm_mcp::extension_lock::ExtensionLock, String> {
        self.0.lock(project, before).map_err(|e| e.to_string())
    }
    fn fonts(&self, project: u64, document: &Document) -> Option<FontsLock> {
        let locked = crate::text_host::project_fonts()?.lock(project, document);
        locked.ok().map(|locked| locked.lock)
    }
    fn take_fonts(&self, project: u64, lock: &FontsLock) {
        if let Some(fonts) = crate::text_host::project_fonts() {
            fonts.register(project, lock.clone(), &|_| None);
        }
    }
    fn extensions_changed(&self) {
        pm_compat_runner::host::rescan_all();
    }
}

impl Controller {
    /// Its open project and the account, for a worker. `None` signed out, or
    /// for a project that isn't a file of its own.
    pub(crate) fn sharing(&self, cx: &mut App) -> Option<Here> {
        let account = crate::cloud::shared_account(cx)?;
        let (session, published) = (self.session.clone()?, self.published.clone()?);
        let project = published.file_project.clone()?;
        let inventory = crate::project_extensions::Inventory::new(self, &published.snapshot);
        Some(Here {
            cloud: crate::cloud::shared_projects(cx)?,
            key: key(&self.profile, &account.id, cx),
            account,
            mac: OpenProject {
                kernel: self.kernel.clone(),
                session,
                profile: self.profile.clone(),
                project,
                keeper: crate::mcp_services::keeper()?,
                window: Arc::new(Editor(inventory)),
            },
            transfer: Transfer::new(cx.global::<Sharing>().busy.clone()),
        })
    }
    fn sharing_name(&self) -> Option<String> {
        Some(self.session.as_ref()?.project.clone())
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
        let Some(here) = self.sharing(cx) else {
            return false;
        };
        let shown = cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default();
        shown.running = Some((ask.clone(), here.transfer.clone()));
        cx.notify();
        let work = cx.background_spawn(async move {
            let done = here.shared(By::Person, |shared| run(shared, &ask));
            let state = here.shared(By::Person, |shared| shared.check());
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
                    this.shared_done(ask, done, cx);
                }
                cx.notify();
            });
        })
        .detach();
        // What the window shows of it, and whether it should go slow.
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
                    cx.notify();
                    (this.sharing_name().and_then(|name| status(&name, cx)))
                        .is_some_and(|status| status.running.is_some())
                });
                if !matches!(runs, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        true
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
    /// `ask` ended, and this window still shows its project.
    fn shared_done(&mut self, _ask: Ask, _done: Result<Done, Error>, _cx: &mut Context<Self>) {}
    /// A project was opened: what a quit left undone goes first.
    pub(crate) fn sharing_opened(&mut self, cx: &mut Context<Self>) {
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
        match (pull, self.sharing_name()) {
            // It failed before: the person says whether to try again.
            (Some(pull), Some(name)) if pull.stuck() => {
                let why = pull.failure().unwrap_or("The pull didn’t finish.").to_owned();
                let status = cx.global_mut::<Sharing>().projects.entry(name).or_default();
                status.last = Some((Ask::Finish, Err(Error::Here(why))));
                cx.notify();
            }
            (Some(_), _) if self.share(Ask::Finish, cx) => {}
            (None, _) if receive.is_some_and(|ask| self.share(ask, cx)) => {}
            _ => self.look_at_sharing(cx),
        }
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
        let Some(here) = (!soon).then(|| self.sharing(cx)).flatten() else {
            return;
        };
        cx.global_mut::<Sharing>().projects.entry(name.clone()).or_default().looking = true;
        let work = cx.background_spawn(async move { here.shared(By::Person, |shared| shared.check()) });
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
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
}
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
    })
}

/// The same for agents (`pm_mcp::sharing`), called on their workers.
pub(crate) struct ForAgents;
static WANTED: OnceLock<async_channel::Sender<Wanted>> = OnceLock::new();
/// An agent's call waiting for its project's window to say what is open.
struct Wanted {
    project: String,
    here: std::sync::mpsc::SyncSender<Option<Here>>,
}
impl pm_mcp::sharing::Sharing for ForAgents {
    fn call(
        &self,
        project: &str,
        tool: &str,
        args: &serde_json::Value,
    ) -> pm_mcp::Result<serde_json::Value> {
        let (here, answer) = std::sync::mpsc::sync_channel(1);
        let wanted = Wanted {
            project: project.to_owned(),
            here,
        };
        let here = (WANTED.get().and_then(|to| to.send_blocking(wanted).ok()))
            .and_then(|()| answer.recv_timeout(Duration::from_secs(30)).ok()?)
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
            cx.update(|cx| {
                let here = crate::entry::editors(cx).into_iter().find_map(|editor| {
                    editor.update(cx, |c, cx| {
                        (c.sharing_name().as_deref() == Some(call.project.as_str()))
                            .then(|| c.sharing(cx))
                            .flatten()
                    })
                });
                let _ = call.here.send(here);
            });
        }
    })
    .detach();
}
