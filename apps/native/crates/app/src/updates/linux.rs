//! Powermove ▸ Check for Updates… and background updates on Linux: when to
//! look, what the person is asked and told. `pm_updater` does the rest.
//!
//! The package names its feed and the key that signs it in
//! `share/powermove/info.json`, as the Mac's does in Info.plist. What was
//! downloaded and verified waits beside the app's folder and takes its place
//! as the app quits ([`at_quit`]).
mod card;

use super::{
    AutoDownload, Prepared, Profile, RELEASES_PAGE, Ready, arrived, current_version, development_launch, feed_allowed,
    persist, relaunch_now, storage,
};
use crate::alert::{Alert, Button};
use gpui::{App, AsyncApp, BorrowAppContext as _, Global};
use pm_shell::OsWindow;
use pm_updater::{
    Error, feed, fetch,
    folder::{Claim, Fixed, Folder},
    number, package,
};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// When the last look came to an end, in seconds.
const CHECKED: &str = "app.update.checked";
/// The version the person skipped: only Check for Updates… offers it again.
const SKIPPED: &str = "app.update.skipped";
const DAY: u64 = 24 * 60 * 60;
/// How often the app asks itself whether a day has gone by.
const HOUR: Duration = Duration::from_secs(60 * 60);

static INFO: LazyLock<Option<serde_json::Value>> =
    LazyLock::new(|| package::info(std::env::current_exe().ok()?.parent()?.parent()?));
/// What the package says about itself. An app outside a package has none.
pub(crate) fn info_string(key: &str) -> Option<String> {
    INFO.as_ref()?[key].as_str().map(str::to_owned)
}

/// Where this build may look for updates, and the key they are signed with.
struct Source {
    feed: String,
    key: feed::VerifyingKey,
    folder: Folder,
}
static SOURCE: LazyLock<Option<Source>> = LazyLock::new(|| {
    let feed = info_string("SUFeedURL")?;
    let key = info_string("SUPublicEDKey").and_then(|key| feed::key(&key));
    let id = info_string("CFBundleIdentifier").unwrap_or_default();
    if !feed_allowed(&feed, key.is_some(), &id, !development_launch()) {
        eprintln!("powermove: updates are off in this build (feed not allowed here)");
        return None;
    }
    Some(Source { feed, key: key?, folder: Folder::here()? })
});
/// This process sees to the folder's updates, from the first look on.
static CLAIM: Mutex<Option<Claim>> = Mutex::new(None);
/// Runs `work` with the claim, taken now if it wasn't yet.
fn claimed<T>(folder: &Folder, work: impl FnOnce(&Claim) -> T) -> Result<T, Fixed> {
    let mut claim = CLAIM.lock().unwrap_or_else(|stopped| stopped.into_inner());
    if claim.is_none() {
        *claim = Some(folder.claim()?);
    }
    Ok(work(claim.as_ref().expect("taken above")))
}

/// What a look is doing. The sheet shows it while the person waits for it.
#[derive(Clone, Debug, PartialEq)]
enum Stage {
    Checking,
    /// A sheet asks whether to have this update.
    Asking,
    Downloading { version: String, size: u64 },
    Verifying,
}
struct Work {
    stage: Mutex<Stage>,
    done: AtomicU64,
    cancel: AtomicBool,
}
impl Work {
    fn stage(&self) -> Stage {
        self.stage.lock().unwrap().clone()
    }
    fn set(&self, stage: Stage) {
        *self.stage.lock().unwrap() = stage;
    }
}
/// How a look ended, when nothing failed.
enum End {
    UpToDate,
    /// It was put in place here once and didn't start.
    Refused(String),
    /// There is one, and this folder can't be replaced.
    Fixed(Fixed, String),
    /// Nothing more to do or to say: later, skipped, or no reason to look.
    Quiet,
    Ready,
}

#[derive(Default)]
struct Updater {
    /// The folder can be replaced: updates come by themselves.
    able: bool,
    work: Option<Arc<Work>>,
    /// The window of the person who waits for the answer.
    asked: Option<OsWindow>,
    card: Option<u64>,
}
impl Global for Updater {}

/// Whether this app updates itself: Settings › General shows Download
/// Updates Automatically only then.
pub(crate) fn available(cx: &App) -> bool {
    cx.try_global::<Updater>().is_some_and(|updater| updater.able)
}
/// A look asks the switch when it gets there.
pub(super) fn set_automatic_downloads(_on: bool, _cx: &App) {}

/// The app has shown its window, so this version stays. Then an update that
/// an earlier run left waiting is ready again, and a look a day begins.
pub(super) fn start(cx: &mut App) {
    if cx.has_global::<Updater>() {
        return;
    }
    cx.set_global(Updater::default());
    cx.spawn(async move |cx| {
        let waiting = aside(|| {
            if let Some(folder) = Folder::here() {
                folder.started();
            }
            let Some(source) = &*SOURCE else { return Ok(None) };
            Ok(claimed(&source.folder, |claim| claim.waiting(&current_version())).ok())
        })
        .await;
        if SOURCE.is_none() {
            return;
        }
        if let Ok(Some(waiting)) = waiting {
            cx.update(|cx| cx.global_mut::<Updater>().able = true);
            if let Some(version) = waiting {
                let (title, notes) = kept_notes(&version, cx).await;
                cx.update(|cx| arrived(prepared(version, title, notes), cx));
            }
        }
        loop {
            if due(cx).await {
                cx.update(|cx| look(None, cx));
            }
            cx.background_executor().timer(HOUR).await;
        }
    })
    .detach();
}
fn profile(cx: &mut AsyncApp) -> Option<PathBuf> {
    cx.update(|cx| cx.try_global::<Profile>().map(|profile| profile.0.clone()))
}
async fn setting(key: &'static str, cx: &mut AsyncApp) -> Option<serde_json::Value> {
    let profile = profile(cx)?;
    aside(move || Ok(storage(&profile).ok().and_then(|store| store.setting(key).ok().flatten()))).await.ok()?
}
/// The title and notes of `version`, kept when it was downloaded.
async fn kept_notes(version: &str, cx: &mut AsyncApp) -> (Option<String>, Option<String>) {
    let kept = setting(super::NOTES, cx).await.filter(|kept| kept["version"] == version).unwrap_or_default();
    (kept["title"].as_str().map(str::to_owned), kept["body"].as_str().map(str::to_owned))
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs())
}
/// A day has gone by, or the clock was set back.
fn day_over(checked: Option<u64>, now: u64) -> bool {
    checked.is_none_or(|checked| checked > now || now - checked >= DAY)
}
async fn due(cx: &mut AsyncApp) -> bool {
    day_over(setting(CHECKED, cx).await.and_then(|at| at.as_u64()), now())
}

/// Work that waits for the disk or the network, on a thread of its own: a
/// download takes minutes.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> pm_updater::Result<T> + Send + 'static) -> pm_updater::Result<T> {
    let (tell, told) = async_channel::bounded(1);
    std::thread::Builder::new().name("pm-update".into()).spawn(move || {
        let _ = tell.send_blocking(work());
    })?;
    told.recv().await.unwrap_or_else(|_| Err(std::io::Error::other("the update's thread stopped").into()))
}

fn prepared(version: String, title: Option<String>, notes: Option<String>) -> Prepared {
    let install = Rc::new(|cx: &mut App| {
        // The quit puts the new version in place; then the same path starts.
        if let Some(profile) = cx.try_global::<Profile>().map(|profile| profile.0.clone()) {
            crate::recent_work::relaunch_after_quit(profile, |_| {});
        }
        crate::lifecycle::begin_quit(cx);
    });
    Prepared { version, title, notes, install }
}

/// Everything is written and the windows are gone: the version that waits
/// takes this one's place. What can't be done now is done at the next quit.
pub(crate) fn at_quit() {
    let Some(folder) = Folder::here() else { return };
    // It ran and ended as it should, if only to ask something first.
    folder.started();
    let Some(source) = &*SOURCE else { return };
    // Held by a download that the quit cut short: nothing is ready then.
    if matches!(CLAIM.try_lock(), Err(std::sync::TryLockError::WouldBlock)) {
        return;
    }
    let installed = claimed(&source.folder, |claim| {
        claim.waiting(&current_version()).map(|version| (claim.install(), version))
    });
    if let Ok(Some((done, version))) = installed {
        if let Err(error) = &done {
            eprintln!("powermove: {version} was not installed: {error}");
        }
        crate::diag::line(serde_json::json!({"update":"installed","version":version,"ok":done.is_ok()}));
    }
}

/// Powermove ▸ Check for Updates…
pub fn check_now(_profile: PathBuf, window: OsWindow, cx: &mut App) {
    start(cx);
    if SOURCE.is_none() {
        return say(&window, "Couldn’t check for updates.", "This build of Powermove doesn’t update itself.");
    }
    look(Some(window), cx);
}
/// Looks for an update. A person who asks while one is on its way sees how
/// far it is.
fn look(asked: Option<OsWindow>, cx: &mut App) {
    let updater = cx.global_mut::<Updater>();
    updater.asked = asked.or(updater.asked);
    if updater.work.is_some() {
        return show_card(cx);
    }
    let work = Arc::new(Work { stage: Mutex::new(Stage::Checking), done: 0.into(), cancel: false.into() });
    updater.work = Some(work.clone());
    show_card(cx);
    cx.spawn(async move |cx| {
        let end = steps(&work, cx).await;
        cx.update(|cx| ended(end, &work, cx));
    })
    .detach();
}
fn asked(cx: &mut AsyncApp) -> bool {
    cx.update(|cx| cx.global::<Updater>().asked.is_some())
}
async fn steps(work: &Arc<Work>, cx: &mut AsyncApp) -> pm_updater::Result<End> {
    let (Some(source), Some(profile)) = (&*SOURCE, profile(cx)) else { return Ok(End::Quiet) };
    let current = current_version();
    let cache = profile.join("cache/update");

    let able = aside(|| Ok(claimed(&source.folder, |_| {}))).await?;
    cx.update(|cx| cx.global_mut::<Updater>().able = able.is_ok());
    if able.is_err() && !asked(cx) {
        return Ok(End::Quiet);
    }
    let offer = aside({
        let (work, cache) = (work.clone(), cache.clone());
        move || {
            let text = fetch::small(&source.feed, feed::MAX_BYTES, &cache, &work.cancel)?;
            feed::read(&text, &source.key, &feed::glibc())
        }
    })
    .await?;
    let Some(offer) = offer.filter(|offer| number(&offer.version) > number(&current)) else {
        only(&cache, None);
        return Ok(End::UpToDate);
    };
    let version = offer.version.clone();
    if let Err(fixed) = able {
        return Ok(End::Fixed(fixed, version));
    }
    if source.folder.refused().as_deref() == Some(&version) {
        return Ok(End::Refused(version));
    }
    if cx.update(|cx| cx.try_global::<Ready>().and_then(|r| r.prepared.as_ref()).is_some_and(|p| p.version == version)) {
        return Ok(End::Ready);
    }

    let automatic = cx.update(|cx| cx.try_global::<AutoDownload>().is_none_or(|on| on.0));
    if asked(cx) || !automatic {
        if !asked(cx) && setting(SKIPPED, cx).await.is_some_and(|skipped| skipped == *version) {
            return Ok(End::Quiet);
        }
        work.set(Stage::Asking);
        let window = free_window(cx).await;
        cx.update(hide_card);
        match card::offer(&window, &offer, &current).recv().await.ok().flatten() {
            Some(card::Answer::Install) => cx.update(|cx| cx.global_mut::<Updater>().asked = Some(window)),
            Some(card::Answer::Skip) => {
                cx.update(|cx| persist(SKIPPED, serde_json::json!(version), cx));
                return Ok(End::Quiet);
            }
            _ => return Ok(End::Quiet),
        }
    }
    work.set(Stage::Downloading { version: version.clone(), size: offer.size });
    cx.update(show_card);
    let (title, notes) = (offer.title.clone(), offer.notes.clone());
    aside({
        let work = work.clone();
        move || fetch_and_prepare(source, &offer, &cache, &work)
    })
    .await?;
    cx.update(|cx| arrived(prepared(version, title, notes), cx));
    Ok(End::Ready)
}
/// What is asked stands over the window the person asked from, else over the
/// editor in front once nothing else does.
async fn free_window(cx: &mut AsyncApp) -> OsWindow {
    loop {
        let free = cx.update(|cx| {
            cx.global::<Updater>().asked.or_else(|| {
                let editors = crate::entry::editor_windows(cx).into_iter().map(|(_, window)| OsWindow::from(window));
                editors.into_iter().find(|window| crate::alert::can_attach_background_sheet(window, cx))
            })
        });
        if let Some(window) = free {
            return window;
        }
        cx.background_executor().timer(Duration::from_secs(1)).await;
    }
}
/// Takes what is left of other downloads from the cache.
fn only(cache: &Path, kept: Option<&Path>) {
    let files = std::fs::read_dir(cache).into_iter().flatten().flatten().map(|entry| entry.path());
    for other in files.filter(|path| Some(path.as_path()) != kept) {
        let _ = std::fs::remove_file(other);
    }
}
/// The archive comes to the profile's cache and goes from there, whatever
/// became of it. Only a lost connection leaves what it got, to go on from.
fn fetch_and_prepare(source: &Source, offer: &feed::Offer, cache: &Path, work: &Work) -> pm_updater::Result<()> {
    let archive = cache.join(format!("Powermove-{}.tar.xz", offer.version));
    only(cache, Some(&archive));
    let done = claimed(&source.folder, |claim| {
        claim.room(offer)?;
        fetch::archive(&offer.url, offer.size, &archive, &work.cancel, |done| work.done.store(done, Ordering::Relaxed))?;
        work.set(Stage::Verifying);
        claim.prepare(|into| package::unpack(&archive, offer, &source.key, into, &work.cancel))
    });
    let done = done.unwrap_or_else(|_| Err(std::io::Error::other("the folder can't be replaced any more").into()));
    if !matches!(done, Err(Error::Network(_))) {
        let _ = std::fs::remove_file(&archive);
    }
    done
}

/// The look is over: the person who waits for it hears how it went, and
/// nobody else does.
fn ended(end: pm_updater::Result<End>, work: &Work, cx: &mut App) {
    hide_card(cx);
    let updater = cx.global_mut::<Updater>();
    updater.work = None;
    let asked = updater.asked.take();
    if let Err(error) = &end {
        crate::diag::line(serde_json::json!({"update":"failed","why":error.to_string()}));
    }
    // What another try may mend is tried again in an hour.
    if !matches!(end, Err(Error::Network(_) | Error::Full | Error::Io(_))) {
        persist(CHECKED, serde_json::json!(now()), cx);
    }
    let Some(window) = asked else { return };
    let current = current_version();
    const LATER: &str = "Try again later. You can keep using Powermove.";
    match end {
        Ok(End::Quiet) | Err(Error::Cancelled) => {}
        Ok(End::UpToDate) => say(&window, "Powermove is up to date.", &format!("You’re running {current}.")),
        Ok(End::Refused(version)) => say(
            &window,
            &format!("Powermove {version} didn’t start on this computer."),
            &format!("You’re running {current} again. The next version will be offered as usual."),
        ),
        Ok(End::Fixed(Fixed::Busy, _)) => say(
            &window,
            "An update is already in progress.",
            "Another Powermove that is open is taking care of it.",
        ),
        Ok(End::Fixed(why, version)) => by_hand(&window, &version, why, cx),
        Ok(End::Ready) => ready(&window, cx),
        Err(Error::Unverified(_)) => say(&window, "This update couldn’t be verified, so it wasn’t installed.", LATER),
        Err(Error::Full) => say(
            &window,
            "There isn’t enough space for the update.",
            "Free some space on your disk, then check for updates again.",
        ),
        Err(error) => {
            let checking = work.stage() == Stage::Checking;
            let message = if checking { "Couldn’t check for updates." } else { "Couldn’t download the update." };
            let offline = matches!(error, Error::Network(_));
            say(&window, message, if offline { "Check your internet connection, then try again." } else { LATER });
        }
    }
}
fn say(window: &OsWindow, message: &str, informative: &str) {
    let _ = Alert::new(message, informative, vec![Button::new("OK", ()).default()]).sheet(window);
}
/// It waits for the quit. While something runs that the quit would stop, the
/// person is only told.
fn ready(window: &OsWindow, cx: &mut App) {
    if super::busy(cx) {
        return say(
            window,
            "An update is ready.",
            "Quit Powermove normally to install it. Your session will be saved before quitting.",
        );
    }
    let answer = Alert::new(
        "An update is ready.",
        "It installs when you quit Powermove. Your session will be saved before quitting.",
        vec![Button::new(super::RELAUNCH_NOW, true).default(), Button::new("Later", false).cancel()],
    )
    .sheet(window);
    cx.spawn(async move |cx| {
        if let Ok(Some(true)) = answer.recv().await {
            cx.update(relaunch_now);
        }
    })
    .detach();
}
/// There is a new version and this copy can't be replaced by it.
fn by_hand(window: &OsWindow, version: &str, why: Fixed, cx: &mut App) {
    let why = match why {
        Fixed::Shared => "Something in Powermove’s folder isn’t part of Powermove, and an update would remove it. Move it out and check again, or get the new version yourself.",
        Fixed::NoExchange => "Powermove can’t replace itself on this disk. Get the new version from the releases page.",
        _ => "This copy of Powermove can’t replace itself. Get the new version the way you got this one, or from the releases page.",
    };
    let answer = Alert::new(
        format!("Powermove {version} is available."),
        why,
        vec![Button::new("View Releases", true).default(), Button::new("Cancel", false).cancel()],
    )
    .sheet(window);
    cx.spawn(async move |_| {
        if let Ok(Some(true)) = answer.recv().await
            && !crate::platform::open_url(RELEASES_PAGE)
        {
            crate::alert::note("Couldn’t open the releases page.", RELEASES_PAGE);
        }
    })
    .detach();
}

/// The sheet with what the look is doing, while somebody waits for it.
fn show_card(cx: &mut App) {
    cx.update_global::<Updater, _>(|updater, _| {
        let (Some(window), Some(work)) = (updater.asked, &updater.work) else { return };
        if updater.card.is_none() && work.stage() != Stage::Asking {
            updater.card = Some(card::progress(&window, work.clone()));
        }
    });
}
fn hide_card(cx: &mut App) {
    if let Some(card) = cx.global_mut::<Updater>().card.take() {
        crate::sheets::layer::leave(card);
    }
}
/// The window by what it is, as long as it is there.
pub(super) fn window_key(window: &OsWindow) -> String {
    format!("{:?}", window.handle().window_id())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_look_a_day() {
        assert!(day_over(None, 5) && day_over(Some(5), 5 + DAY) && !day_over(Some(5), 4 + DAY));
        assert!(day_over(Some(9), 5), "the clock was set back");
    }
}
