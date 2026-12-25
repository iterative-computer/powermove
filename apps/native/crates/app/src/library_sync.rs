//! Keeping the person's Library the same on all their Macs, in the app: what
//! Settings shows of it ([`Status`]), what it asks for ([`Ask`]), and the
//! syncs that go by themselves. The work is `pm_cloud_client::library`, off
//! the main thread, one thing at a time.
#[cfg(debug_assertions)]
pub mod fake;

use gpui::{App, AppContext as _, Global};
use pm_cloud_client::{
    Error,
    library::{Answers, Asked, Standing, Synced, Syncing, ThisMac, Turned},
    person::Key,
    transfer::Transfer,
    wire::{ExtensionCloudId, ExtensionId, Uuid, sync::ExtensionTree},
};
use pm_compat_runner::{
    library_mac::{self, OwnLibrary, Running, STILL},
    shared_mac::By,
    store_install::{Listed, listed},
};
use pm_ext_history::registry::LIBRARY;
use pm_kernel::KernelHandle;
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// How often the cloud is asked for what other Macs did.
const LOOK: Duration = Duration::from_secs(120);
/// How often this Mac's own folders are looked at (metadata only).
const FOLDERS: Duration = Duration::from_secs(15);
/// Clicking between windows doesn't ask the cloud each time.
const SOON: Duration = Duration::from_secs(10);
/// How long a change waits for a drag, playback or an export to end before
/// it is left for a later sync.
const QUIET: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub enum Ask {
    /// The person signs, once they saw what the question names.
    TurnOn(Answers),
    /// On every Mac. The person signs.
    TurnOff,
    Sync(Answers),
    /// Ends "Keep Together" for the person's own extension. They sign.
    KeepSeparate(ExtensionCloudId),
    /// Lets a version of the person's own that they blocked run again. They
    /// sign.
    Allow(ExtensionTree),
    /// Undoes a removal another Mac made, for all of them.
    PutBack(ExtensionId),
}
#[derive(Clone, Debug)]
pub enum Done {
    /// What came of a sync, also of the first one after turning it on.
    Synced(Box<Synced>),
    /// To be asked before it is on: [`Ask::TurnOn`] with the answer.
    Question(Asked),
    Off,
    Separate,
    Allowed,
    Back,
}
type Then = Box<dyn FnOnce(Result<Done, Error>, &mut App)>;
#[derive(Default)]
pub struct Status {
    /// The last sync that got through; `None` before the first.
    pub synced: Option<Synced>,
    /// When that was.
    pub at: Option<i64>,
    /// The person's own is being done.
    pub asked: bool,
    /// What the Store calls the releases in [`Synced::install`].
    pub listed: BTreeMap<Uuid, Listed>,
    /// The last sync failed in a way that passes by itself.
    pub offline: bool,
    /// Why the last sync failed otherwise.
    pub failed: Option<Error>,
    /// This Mac keeps the Library in step, by what it last heard.
    joined: bool,
    /// What runs now, to stop it.
    running: Option<Transfer>,
    /// What the person asked for meanwhile.
    next: VecDeque<(Ask, Then)>,
    looked: Option<Instant>,
    /// The folders as they were when the last sync began.
    folders: Option<u64>,
}
impl Status {
    pub fn standing(&self) -> Standing {
        let unheard = if self.joined { Standing::On } else { Standing::Off };
        self.synced.as_ref().map_or(unheard, |synced| synced.standing)
    }
    /// Whether anything is known of it yet.
    pub fn heard(&self) -> bool {
        self.synced.is_some() || self.joined || self.failed.is_some()
    }
}

struct Syncs {
    kernel: KernelHandle,
    status: Status,
    keys: RefCell<BTreeMap<String, Arc<dyn Key>>>,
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
        for (_, then) in gone.next {
            then(Err(Error::SignedOut), cx);
        }
    });
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(FOLDERS).await;
            let Some((profile, before)) = cx.update(|cx| {
                let status = &cx.global::<Syncs>().status;
                let on = status.standing() == Standing::On && status.running.is_none();
                Some((crate::cloud::profile(cx)?, status.folders.filter(|_| on)))
            }) else {
                continue;
            };
            let now = cx.background_spawn(async move { folders(&profile) }).await;
            cx.update(|cx| {
                let status = &cx.global::<Syncs>().status;
                let later = status.synced.as_ref().is_some_and(|synced| synced.later);
                let since = status.looked.map_or(Duration::MAX, |at| at.elapsed());
                // A Mac nobody is at keeps in step only when it is one of
                // the Library's.
                let due = since >= LOOK
                    && (status.standing() == Standing::On || cx.active_window().is_some());
                if due || before.is_some_and(|before| before != now) || (later && since >= STILL) {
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
        keys: Default::default(),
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
/// By itself: nothing the person asked for, so nothing they are told of but
/// in [`Status`].
fn sync(cx: &mut App) {
    if status(cx).is_some_and(|status| status.running.is_none()) {
        start(Ask::Sync(Answers::default()), None, cx);
    }
}
/// Development review link `powermove://review/collab/library/<state>`.
#[cfg(debug_assertions)]
pub fn review(state: &str, cx: &mut App) {
    fake::show(state);
    cx.global_mut::<Syncs>().status = Status { joined: fake::stands_on(state), ..Status::default() };
    sync(cx);
}
pub fn status(cx: &App) -> Option<&Status> {
    cx.try_global::<Syncs>().map(|syncs| &syncs.status)
}
/// Does `ask`, after what runs now. `then` gets what came of it.
pub fn run(ask: Ask, cx: &mut App, then: impl FnOnce(Result<Done, Error>, &mut App) + 'static) {
    let then = Box::new(then);
    if !cx.has_global::<Syncs>() {
        return then(Err(Error::SignedOut), cx);
    }
    let status = &mut cx.global_mut::<Syncs>().status;
    if status.running.is_some() {
        status.next.push_back((ask, then));
    } else {
        start(ask, Some(then), cx);
    }
}
/// `then`: the person asked for it.
fn start(ask: Ask, then: Option<Then>, cx: &mut App) {
    #[cfg(debug_assertions)]
    if fake::shown() {
        began(Transfer::default(), then.is_some(), cx);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_millis(600)).await;
            let done = fake::run(&ask);
            cx.update(|cx| {
                cx.global_mut::<Syncs>().status.listed = fake::listed();
                ended(ask, then, done, None, cx)
            });
        })
        .detach();
        return;
    }
    let Some(here) = here(cx) else {
        return then.map_or((), |then| then(Err(Error::SignedOut), cx));
    };
    let account = here.account.id.clone();
    began(here.transfer.clone(), then.is_some(), cx);
    let work = cx.background_spawn(async move {
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let folders = folders(&here.profile);
        let mac = here.mac.clone();
        let done = here.with(By::Person, |library| -> Result<Done, Error> {
            Ok(match &ask {
                Ask::TurnOn(answers) => match library.turn_on(answers)? {
                    Turned::Ask(question) => Done::Question(question),
                    Turned::On => Done::Synced(Box::new(library.sync(&Answers::default())?)),
                },
                Ask::TurnOff => {
                    library.turn_off()?;
                    Done::Off
                }
                Ask::Sync(answers) => Done::Synced(Box::new(library.sync(answers)?)),
                Ask::KeepSeparate(own) => {
                    library.keep_separate(own)?;
                    Done::Separate
                }
                Ask::Allow(version) => {
                    library.allow(version)?;
                    Done::Allowed
                }
                Ask::PutBack(id) => {
                    library_mac::put_back(library.profile, id.as_str()).map_err(Error::Here)?;
                    library.folders.changed();
                    Done::Back
                }
            })
        });
        (ask, done, Seen { folders, joined: mac.joined() })
    });
    cx.spawn(async move |cx| {
        let (ask, done, seen) = work.await;
        cx.update(|cx| {
            // Someone else signed in meanwhile.
            if crate::cloud::shared_account(cx).is_none_or(|now| now.id != account) {
                let gone = std::mem::take(&mut cx.global_mut::<Syncs>().status);
                for then in then.into_iter().chain(gone.next.into_iter().map(|(_, then)| then)) {
                    then(Err(Error::SignedOut), cx);
                }
                return look(cx);
            }
            ended(ask, then, done, Some(seen), cx);
        });
    })
    .detach();
}
fn began(transfer: Transfer, asked: bool, cx: &mut App) {
    let status = &mut cx.global_mut::<Syncs>().status;
    status.running = Some(transfer);
    status.looked = Some(Instant::now());
    status.asked = asked;
    if asked {
        crate::collab::library::changed(cx);
    }
}
/// This Mac, as the work found and left it.
struct Seen {
    folders: u64,
    joined: bool,
}
/// What came of `ask`.
fn ended(ask: Ask, then: Option<Then>, done: Result<Done, Error>, seen: Option<Seen>, cx: &mut App) {
    let status = &mut cx.global_mut::<Syncs>().status;
    (status.running, status.asked) = (None, false);
    if let Some(seen) = &seen {
        status.joined = seen.joined;
    }
    match (&ask, &done) {
        (_, Ok(Done::Synced(synced))) => {
            (status.synced, status.folders) = (Some((**synced).clone()), seen.map(|seen| seen.folders));
            status.at = Some(pm_kernel::locks::now_ms() as i64);
        }
        // Until the next sync says the same.
        (_, Ok(Done::Off)) => {
            let library = status.synced.take().and_then(|synced| synced.library);
            status.synced = Some(Synced { library, ..Synced::default() });
        }
        (Ask::KeepSeparate(own), Ok(_)) => {
            if let Some(library) = status.synced.as_mut().and_then(|synced| synced.library.as_mut()) {
                library.links.retain(|link| link.id != *own);
            }
        }
        (Ask::PutBack(id), Ok(_)) => {
            if let Some(synced) = &mut status.synced {
                synced.gone.remove(id);
            }
        }
        _ => {}
    }
    match &done {
        Ok(_) => (status.offline, status.failed) = (false, None),
        Err(error) if error.passes() => status.offline = true,
        Err(error) if then.is_none() => status.failed = Some(error.clone()),
        Err(_) => {}
    }
    read_listed(cx);
    crate::collab::library::synced(then.is_some(), cx);
    if let Some(then) = then {
        then(done, cx);
    }
    let status = &mut cx.global_mut::<Syncs>().status;
    if status.running.is_some() {
        return;
    }
    if let Some((ask, then)) = status.next.pop_front() {
        start(ask, Some(then), cx);
    } else if matches!(ask, Ask::PutBack(_) | Ask::KeepSeparate(_) | Ask::Allow(_)) {
        sync(cx);
    }
}
/// Asks the Store what it calls what the person has on another Mac.
fn read_listed(cx: &mut App) {
    let status = &cx.global::<Syncs>().status;
    let wanted = status.synced.iter().flat_map(|synced| &synced.install).map(|item| item.release.clone());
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

/// This Mac's key for `account`'s Library, which asks nobody. Debug builds
/// and tests pretend.
fn key(profile: &Path, account: &str, cx: &App) -> Option<Arc<dyn Key>> {
    let mut keys = cx.try_global::<Syncs>()?.keys.borrow_mut();
    let make = || crate::sharing::library_key(profile, account);
    Some(keys.entry(account.to_owned()).or_insert_with(make).clone())
}
/// This Mac as one that may move the account's own lines, for whatever does.
pub(crate) fn this_mac(cx: &App) -> Option<Arc<ThisMac>> {
    let (profile, account) = (crate::cloud::profile(cx)?, crate::cloud::shared_account(cx)?.id);
    let key = key(&profile, &account, cx)?;
    Some(Arc::new(ThisMac::new(&profile, &account, key)))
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
        key: crate::sharing::key(&profile, &account.id, cx),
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
    let call = |library: &Syncing<'_>| Ok(pm_compat_runner::shared_tools::library(library, args));
    here.with(By::Agent, call).map_err(|e| pm_mcp::Error::invalid(e.to_string()))?
}
