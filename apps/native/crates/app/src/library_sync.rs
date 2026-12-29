//! Each workspace's Library in the app: what Settings shows of it
//! ([`Status`]), what it asks for ([`Ask`]), and the syncs that go by
//! themselves. The work is `pm_cloud_client::library`, off
//! the main thread, one thing at a time.
#[cfg(debug_assertions)]
pub mod fake;

use gpui::{App, AppContext as _, Global};
use pm_cloud_client::{
    Error,
    library::{self, Answers, Asked, Brought, Standing, Synced, Syncing, ThisMac, Turned},
    person::Pair,
    transfer::Transfer,
    wire::{ExtensionCloudId, ExtensionId, Uuid, library::Library, people::Workspace, sync::ExtensionTree},
};
use pm_compat_runner::{
    library_mac::{self, OwnLibrary, Running, STILL},
    shared_mac::By,
    store_install::{Listed, listed},
};
use pm_ext_history::registry::{LIBRARY, Registry};
use pm_kernel::KernelHandle;
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How often this Mac's own folders are looked at (metadata only).
const FOLDERS: Duration = Duration::from_secs(15);
/// Clicking between windows doesn't ask the cloud each time.
const SOON: Duration = Duration::from_secs(10);
/// How long a change waits for a drag, playback or an export to end before
/// it is left for a later sync.
const QUIET: Duration = Duration::from_secs(10);

/// What the person asks of one workspace's Library.
#[derive(Clone, Debug)]
pub enum Ask {
    /// The person signs, once they saw what the question names.
    TurnOn(Answers),
    /// On all the person's Macs. They sign.
    TurnOff,
    Sync(Answers),
    /// Ends "Keep Together" for an extension and its copy. They sign.
    KeepSeparate(Pair),
    /// Lets a version an owner blocked run again. They sign.
    Allow(ExtensionTree),
    /// Undoes a removal another Mac made, for all of them.
    PutBack(ExtensionId),
    /// Gives the workspace this extension; true: kept together with the one
    /// here. They sign.
    Bring(ExtensionCloudId, bool, Answers),
    /// Takes it out for everyone; true: it stays on this Mac alone.
    TakeOut(ExtensionCloudId, bool),
}
#[derive(Clone, Debug)]
pub enum Done {
    /// What came of a sync, also of the first one after turning it on.
    Synced(Box<Synced>),
    /// To be asked first: the same again with the answer.
    Question(Asked),
    Off,
    Settled,
}
type Then = Box<dyn FnOnce(Result<Done, Error>, &mut App)>;
/// The extensions on this Mac by name: what each is called and the workspace it
/// is at home in ([`library::homes`]).
pub type Homes = BTreeMap<ExtensionId, (ExtensionCloudId, Option<Uuid>)>;
/// One workspace's Library.
#[derive(Default)]
pub struct Of {
    pub workspace: Option<Workspace>,
    /// The last sync that got through; `None` before the first.
    pub synced: Option<Synced>,
    /// When that was.
    pub at: Option<i64>,
    /// The last sync failed in a way that passes by itself.
    pub offline: bool,
    /// Why the last sync failed otherwise.
    pub failed: Option<Error>,
    /// This Mac keeps it in step, by what it last heard.
    joined: bool,
}
impl Of {
    pub fn standing(&self) -> Standing {
        let unheard = if self.joined { Standing::On } else { Standing::Off };
        self.synced.as_ref().map_or(unheard, |synced| synced.standing)
    }
    pub fn library(&self) -> Option<&Library> {
        self.synced.as_ref()?.library.as_ref()
    }
}
#[derive(Default)]
pub struct Status {
    pub all: BTreeMap<Uuid, Of>,
    pub homes: Homes,
    /// What the Store calls the releases in [`Synced::install`].
    pub listed: BTreeMap<Uuid, Listed>,
    /// Whose Library something the person asked for is being done to.
    pub asked: Option<Uuid>,
    /// What runs now, to stop it.
    running: Option<Transfer>,
    /// What the person asked for meanwhile.
    next: VecDeque<(Uuid, Ask, Then)>,
    looked: Option<Instant>,
    /// Something changed in the cloud while it ran: it runs again after.
    again: bool,
    /// The folders as they were when the last sync began.
    folders: Option<u64>,
}
impl Status {
    /// Whether this Mac keeps any workspace's Library in step.
    fn on(&self) -> bool {
        self.all.values().any(|of| of.standing() == Standing::On)
    }
}

/// The person signed in or paid just now: this Mac may ask to be approved.
#[derive(Default)]
struct Moment(bool);
impl Global for Moment {}
pub fn signed_in(cx: &mut App) {
    cx.set_global(Moment(true));
}
pub(crate) fn is_moment(cx: &App) -> bool {
    cx.try_global::<Moment>().is_some_and(|moment| moment.0)
}
pub(crate) fn moment_passed(cx: &mut App) {
    cx.set_global(Moment(false));
}

struct Syncs {
    kernel: KernelHandle,
    status: Status,
    /// Someone drags, plays or exports.
    busy: Arc<AtomicBool>,
}
impl Global for Syncs {}
/// The app's and its agents' syncs, one at a time.
static ONE: Mutex<()> = Mutex::new(());

pub fn init(kernel: KernelHandle, cx: &mut App) {
    if cx.has_global::<Syncs>() {
        return;
    }
    set_up(kernel, cx);
    crate::cloud::on_change(cx, |who, cx| {
        let status = &mut cx.global_mut::<Syncs>().status;
        if who.is_some() {
            return look(cx);
        }
        let gone = std::mem::take(status);
        if let Some(transfer) = gone.running {
            transfer.cancel();
        }
        for (.., then) in gone.next {
            then(Err(Error::SignedOut), cx);
        }
    });
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(FOLDERS).await;
            let Some((profile, before)) = cx.update(|cx| {
                let status = &cx.global::<Syncs>().status;
                let idle = status.on() && status.running.is_none();
                Some((crate::cloud::profile(cx)?, status.folders.filter(|_| idle)))
            }) else {
                continue;
            };
            let now = cx.background_spawn(async move { folders(&profile) }).await;
            cx.update(|cx| {
                let status = &cx.global::<Syncs>().status;
                let later = status.all.values().any(|of| of.synced.as_ref().is_some_and(|synced| synced.later));
                let still = status.looked.is_none_or(|at| at.elapsed() >= STILL);
                if before.is_some_and(|before| before != now) || (later && still) {
                    sync(cx);
                }
            });
        }
    })
    .detach();
}
fn set_up(kernel: KernelHandle, cx: &mut App) {
    cx.set_global(Syncs {
        kernel,
        status: Status::default(),
        busy: Arc::default(),
    });
}
/// The Library's folders as they are, by their files' times.
fn folders(profile: &Path) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut all = std::hash::DefaultHasher::new();
    for (id, folder) in pm_ext_history::folders(&LIBRARY.map(|root| profile.join(root))) {
        (id, pm_ext_history::stamp(&folder)).hash(&mut all);
    }
    all.finish()
}
/// The app came to the front.
pub fn look(cx: &mut App) {
    let looked = cx.try_global::<Syncs>().and_then(|syncs| syncs.status.looked);
    if looked.is_none_or(|at| at.elapsed() >= SOON) {
        sync(cx);
    }
}
/// Something changed in the cloud, however short ago this looked.
pub(crate) fn look_again(cx: &mut App) {
    if let Some(syncs) = cx.has_global::<Syncs>().then(|| cx.global_mut::<Syncs>()) {
        syncs.status.again = syncs.status.running.is_some();
        sync(cx);
    }
}
/// A project was pushed or pulled, which can bring its extensions up to date
/// or change them for others.
pub fn moved(cx: &mut App) {
    cx.defer(sync);
}
/// By itself: nothing the person asked for, so nothing they are told of but
/// in [`Status`].
pub(crate) fn sync(cx: &mut App) {
    if status(cx).is_some_and(|status| status.running.is_none()) {
        start(None, cx);
    }
}
/// Development review link `powermove://review/collab/library/<state>`.
#[cfg(debug_assertions)]
pub fn review(state: &str, cx: &mut App) {
    fake::show(state);
    cx.global_mut::<Syncs>().status = Status::default();
    sync(cx);
}
pub fn status(cx: &App) -> Option<&Status> {
    cx.try_global::<Syncs>().map(|syncs| &syncs.status)
}
/// `workspace`'s Library, once anything is known of it.
pub fn of<'a>(workspace: &Uuid, cx: &'a App) -> Option<&'a Of> {
    status(cx)?.all.get(workspace)
}
/// Does `ask` in `workspace`'s Library, after what runs now. `then` gets what
/// came of it.
pub fn run(
    workspace: &Uuid,
    ask: Ask,
    cx: &mut App,
    then: impl FnOnce(Result<Done, Error>, &mut App) + 'static,
) {
    if !cx.has_global::<Syncs>() {
        return then(Err(Error::SignedOut), cx);
    }
    let (asked, status) = ((workspace.clone(), ask, Box::new(then) as Then), &mut cx.global_mut::<Syncs>().status);
    if status.running.is_some() {
        status.next.push_back(asked);
    } else {
        start(Some(asked), cx);
    }
}
/// What came of one workspace's.
struct Came {
    workspace: Workspace,
    done: Result<Done, Error>,
    joined: bool,
}
/// What a worker came to.
struct Seen {
    folders: u64,
    homes: Homes,
    came: Result<Vec<Came>, Error>,
}
/// Does what the person asked for, or else syncs every workspace's.
fn start(asked: Option<(Uuid, Ask, Then)>, cx: &mut App) {
    let (job, then) = match asked {
        Some((workspace, ask, then)) => (Some((workspace, ask)), Some(then)),
        None => (None, None),
    };
    #[cfg(debug_assertions)]
    if fake::shown() {
        began(Transfer::default(), job.as_ref(), cx);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            let seen = fake::seen(job.as_ref());
            cx.update(|cx| {
                cx.global_mut::<Syncs>().status.listed = fake::listed();
                ended(job, then, seen, cx)
            });
        })
        .detach();
        return;
    }
    let Some(here) = here(cx) else {
        return then.map_or((), |then| then(Err(Error::SignedOut), cx));
    };
    let account = here.account.id.clone();
    began(here.transfer.clone(), job.as_ref(), cx);
    let work = cx.background_spawn(async move {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folders = folders(&here.profile);
        let came = here.workspaces().map(|all| all_of(&here, all, job.as_ref()));
        let homes = library::homes(&here.profile).unwrap_or_default();
        (job, Seen { folders, homes, came })
    });
    cx.spawn(async move |cx| {
        let (job, seen) = work.await;
        cx.update(|cx| {
            // Someone else signed in meanwhile.
            if crate::cloud::shared_account(cx).is_none_or(|now| now.id != account) {
                let gone = std::mem::take(&mut cx.global_mut::<Syncs>().status);
                for then in then.into_iter().chain(gone.next.into_iter().map(|(.., then)| then)) {
                    then(Err(Error::SignedOut), cx);
                }
                return look(cx);
            }
            ended(job, then, seen, cx);
        });
    })
    .detach();
}
/// Each of `all` synced, or `job` done in the one it is about.
fn all_of(here: &OwnLibrary, all: Vec<Workspace>, job: Option<&(Uuid, Ask)>) -> Vec<Came> {
    let store = here.with_store(&all).cloned();
    let those = all.into_iter().filter(|x| job.is_none_or(|(workspace, _)| *workspace == x.id));
    those
        .map(|workspace| {
            // The first one this Mac joins has the list.
            let store = store.as_ref().is_none_or(|store| *store == workspace.id);
            let sync = Ask::Sync(Answers::default());
            let ask = job.map_or(&sync, |(_, ask)| ask);
            let done = here.with(By::Person, &workspace, store, |library| one(library, ask));
            Came { done, joined: here.mac.at(&workspace.id).on(), workspace }
        })
        .collect()
}
fn one(library: &Syncing<'_>, ask: &Ask) -> Result<Done, Error> {
    Ok(match ask {
        Ask::TurnOn(answers) => match library.turn_on(answers)? {
            Turned::Ask(question) => Done::Question(question),
            Turned::On => Done::Synced(Box::new(library.sync(&Answers::default())?)),
        },
        Ask::TurnOff => {
            library.turn_off()?;
            Done::Off
        }
        Ask::Sync(answers) => Done::Synced(Box::new(library.sync(answers)?)),
        Ask::KeepSeparate(pair) => {
            library.keep_separate(pair)?;
            Done::Settled
        }
        Ask::Allow(version) => {
            library.allow(version)?;
            Done::Settled
        }
        Ask::PutBack(id) => {
            library_mac::put_back(library.profile, id.as_str()).map_err(Error::Here)?;
            library.folders.changed();
            Done::Settled
        }
        Ask::Bring(id, together, answers) => match library.bring(id, *together, answers)? {
            Brought::Ask(question) => Done::Question(question),
            Brought::Done => Done::Settled,
        },
        Ask::TakeOut(id, keep_here) => {
            library.take_out(id, *keep_here)?;
            Done::Settled
        }
    })
}
fn began(transfer: Transfer, asked: Option<&(Uuid, Ask)>, cx: &mut App) {
    let status = &mut cx.global_mut::<Syncs>().status;
    status.running = Some(transfer);
    status.looked = Some(Instant::now());
    status.asked = asked.map(|(workspace, _)| workspace.clone());
    if asked.is_some() {
        crate::collab::library::changed(cx);
    }
}
/// What came of `job`, or of a sync of them all.
fn ended(job: Option<(Uuid, Ask)>, then: Option<Then>, seen: Seen, cx: &mut App) {
    let status = &mut cx.global_mut::<Syncs>().status;
    (status.running, status.asked, status.homes) = (None, None, seen.homes);
    let (mut done, mut paid) = (Err(Error::Unexpected), false);
    match seen.came {
        Ok(all) => {
            if job.is_none() {
                status.all.retain(|id, _| all.iter().any(|came| came.workspace.id == *id));
                status.folders = Some(seen.folders);
            }
            for came in all {
                let of = status.all.entry(came.workspace.id.clone()).or_default();
                (of.workspace, of.joined) = (Some(came.workspace), came.joined);
                let had = of.library().map(|library| library.included);
                note(of, &came.done, then.is_some());
                paid |= had == Some(false) && of.library().is_some_and(|library| library.included);
                done = came.done;
            }
        }
        // Without the list of them there is nothing to say of any.
        Err(error) => {
            for of in status.all.values_mut() {
                note(of, &Err(error.clone()), then.is_some());
            }
            done = Err(error);
        }
    }
    if paid {
        cx.set_global(Moment(true));
    }
    read_listed(cx);
    crate::collab::library::synced(then.is_some(), cx);
    let settled = matches!(done, Ok(Done::Settled));
    if let Some(then) = then {
        then(done, cx);
    }
    let status = &mut cx.global_mut::<Syncs>().status;
    if status.running.is_some() {
        return;
    }
    if let Some(asked) = status.next.pop_front() {
        start(Some(asked), cx);
    } else if std::mem::take(&mut status.again) || settled {
        sync(cx);
    }
}
/// `asked`: the person hears of it by themselves.
fn note(of: &mut Of, done: &Result<Done, Error>, asked: bool) {
    match done {
        Ok(Done::Synced(synced)) => {
            of.synced = Some((**synced).clone());
            of.at = Some(pm_kernel::locks::now_ms() as i64);
        }
        // Until the next sync says the same.
        Ok(Done::Off) => {
            let library = of.synced.take().and_then(|synced| synced.library);
            of.synced = Some(Synced { library, ..Synced::default() });
        }
        _ => {}
    }
    match done {
        Ok(_) => (of.offline, of.failed) = (false, None),
        Err(error) if error.passes() => of.offline = true,
        Err(error) if !asked => of.failed = Some(error.clone()),
        Err(_) => {}
    }
}
/// Asks the Store what it calls what the person has on another Mac.
fn read_listed(cx: &mut App) {
    let status = &cx.global::<Syncs>().status;
    let synced = status.all.values().filter_map(|of| of.synced.as_ref());
    let wanted = synced.flat_map(|synced| &synced.install).map(|item| item.release.clone());
    let new: Vec<_> = wanted.filter(|release| !status.listed.contains_key(release)).collect();
    if new.is_empty() {
        return;
    }
    let read = cx.background_spawn(async move {
        new.into_iter().filter_map(|release| Some((listed(release.as_str()).ok()?, release))).collect::<Vec<_>>()
    });
    cx.spawn(async move |cx| {
        let read = read.await;
        cx.update(|cx| {
            let known = &mut cx.global_mut::<Syncs>().status.listed;
            known.extend(read.into_iter().map(|(listed, release)| (release, listed)));
            crate::collab::library::changed(cx);
        });
    })
    .detach();
}
fn look_busy(cx: &App) {
    cx.global::<Syncs>().busy.store(at_work(cx), Ordering::Relaxed);
}
/// Whether the person plays, exports or has an edit under way.
pub(crate) fn at_work(cx: &App) -> bool {
    crate::export_coordinator::exporting()
        || crate::entry::editors(cx).iter().any(|editor| {
            let editor = editor.read(cx);
            editor.playing() || editor.published.as_ref().is_some_and(|p| p.entry.is_some())
        })
}

/// This Mac in the account's Libraries, for whatever moves a line of one.
pub(crate) fn this_mac(cx: &App) -> Option<Arc<ThisMac>> {
    let (profile, account) = (crate::cloud::profile(cx)?, crate::cloud::shared_account(cx)?.id);
    let keys = crate::sharing::keys(&profile, &account, cx);
    Some(Arc::new(ThisMac::new(&profile, &account, keys)))
}
/// A new extension is at home in `workspace` from now on.
pub fn select(workspace: &Uuid, cx: &App) {
    let Some(profile) = crate::cloud::profile(cx) else { return };
    let workspace = workspace.clone();
    cx.background_spawn(async move {
        let select = || -> pm_ext_history::Result<()> {
            let held = pm_ext_history::History::new(&profile).lock()?;
            Registry::change(&profile, &held, |registry| registry.select(workspace.as_str()))
        };
        if let Err(error) = select() {
            eprintln!("[library] where new extensions go: {error}");
        }
    })
    .detach();
}
/// The signed-in account's Library, for a worker.
pub(crate) fn here(cx: &mut App) -> Option<OwnLibrary> {
    let account = crate::cloud::shared_account(cx)?;
    let profile = crate::cloud::profile(cx)?;
    let syncs = cx.try_global::<Syncs>()?;
    let (kernel, busy) = (syncs.kernel.clone(), syncs.busy.clone());
    // Until it is known: an editor asking for this can't be read now.
    busy.store(true, Ordering::Relaxed);
    let app = Arc::new(Here { kernel: kernel.clone(), busy: busy.clone() });
    // Whether a change has to wait, for as long as anyone may make one.
    let used = Arc::downgrade(&app);
    cx.spawn(async move |cx| {
        while used.strong_count() > 0 {
            cx.update(|cx| look_busy(cx));
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
    })
    .detach();
    Some(OwnLibrary {
        cloud: crate::cloud::shared_projects(cx)?,
        mac: this_mac(cx)?,
        account,
        kernel,
        app,
        transfer: Transfer::new(busy),
        profile,
        still: STILL,
    })
}
struct Here {
    kernel: KernelHandle,
    busy: Arc<AtomicBool>,
}
impl Running for Here {
    fn quiet(&self) -> bool {
        let since = Instant::now();
        while self.busy.load(Ordering::Relaxed) {
            if since.elapsed() > QUIET {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }
    fn removed(&self, id: &str, store: Option<&str>) {
        crate::surface_routes::mark_archived(&self.kernel, id);
        if store.is_some() {
            pm_telemetry::store_removed(id);
        }
    }
    fn changed(&self) {
        pm_compat_runner::host::rescan_all();
    }
}

/// An agent's call, on its worker: what it may do without the person.
pub(crate) fn for_agent(
    here: OwnLibrary,
    args: &serde_json::Value,
) -> pm_mcp::Result<serde_json::Value> {
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let invalid = |e: Error| pm_mcp::Error::invalid(e.to_string());
    let all = here.workspaces().map_err(invalid)?;
    let store = here.with_store(&all).cloned();
    let mut out = vec![];
    for workspace in &all {
        let call = |library: &Syncing<'_>| Ok(pm_compat_runner::shared_tools::library(library, args));
        let said = here.with(By::Agent, workspace, store.as_ref() == Some(&workspace.id), call);
        out.push(said.map_err(invalid)??);
    }
    Ok(serde_json::json!({ "workspaces": out, "note": pm_mcp::sharing::NOTE }))
}
