//! Updates, and What's New after one (S111, S112): what is the same on every
//! system. `mac` finds, checks and installs an update through Sparkle, `linux`
//! does it itself.
//!
//! With Settings › General › Download Updates Automatically on (the default),
//! a scheduled check downloads and prepares the update with no window, and the
//! editor's corner toast says "Update installed." with Relaunch Now and a
//! close ✕. Quitting installs it either way. The toast waits while an export
//! or an agent run is going, and closing it hides it for that version for good.
//!
//! Only a shipping build on a shipping bundle id may ask a public HTTPS feed.
//! Development builds, lane and profile launches ask only a loopback feed (a
//! local proof), so they never contact the real one.
//! The same switch and the same builds let Claude Code and Codex move to newer versions
//! Powermove approved (`pm_agents::approved`).
//! What's New reads its release notes from the update that was installed (its
//! appcast notes, kept when it was ready), or from the development fixture
//! `<profile>/update-feed.json`, and never touches the network.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

use crate::{
    action_toast::ToastView,
    session::Controller,
    whats_new_sheet::{self, WhatsNewContent},
};
use gpui::*;
use pm_agents::approved::{Switch, Updates};
use pm_kernel::state::StateSnapshot;
use pm_services::{
    Result as ServiceResult, ServiceErrorCode,
    storage::ServiceStorage,
    surface_backing::maintenance::{Release, ReleaseClaim, ReleaseHost, WhatsNew},
};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// Settings › General › Download Updates Automatically (a profile setting):
/// on unless it was turned off.
pub(crate) const AUTO_DOWNLOAD: &str = "autoDownloadUpdates";
/// The ready toast's words and its action.
pub(crate) const READY_MESSAGE: &str = "Update installed.";
pub(crate) const RELAUNCH_NOW: &str = "Relaunch Now";
pub const RELEASES_PAGE: &str = "https://github.com/iterative-computer/powermove/releases";
const SEEN: &str = "app.whats-new.seen";
/// The version whose ready toast was closed: it never shows for it again.
const DISMISSED: &str = "app.update.dismissed";
/// The ready update's appcast notes, for What's New once it is installed.
const NOTES: &str = "app.update.notes";
/// How often the ready toast looks at what the app is doing.
const TICK: Duration = Duration::from_secs(1);
/// After Relaunch Now, the toast stays away this long while the quit starts.
const RELAUNCH_SETTLE: Duration = Duration::from_secs(10);

/// The running app's version: the bundle's, else the crate's.
pub fn current_version() -> String {
    info_string("CFBundleShortVersionString").unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
}
/// The profile's updates folder. It takes one writer at a time and turns a
/// second one away, so within the app each waits for the one before it.
pub(crate) fn storage(profile: &Path) -> ServiceResult<Storage> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|stopped| stopped.into_inner());
    Ok(Storage { store: ServiceStorage::open(profile.join("updates"))?, _turn: turn })
}
pub(crate) struct Storage {
    // Dropped first: the folder is free before the next one's turn.
    store: ServiceStorage,
    _turn: MutexGuard<'static, ()>,
}
impl std::ops::Deref for Storage {
    type Target = ServiceStorage;
    fn deref(&self) -> &ServiceStorage {
        &self.store
    }
}
impl std::ops::DerefMut for Storage {
    fn deref_mut(&mut self) -> &mut ServiceStorage {
        &mut self.store
    }
}

/// The first native beta is the shipped app too; staging has one id.
fn shipping_id(bundle: &str) -> bool {
    bundle == pm_environment::BUNDLE_ID
        || (!pm_environment::STAGING && bundle == pm_first_launch::BETA_BUNDLE_ID)
}
/// A development, lane or profile launch: never a person's own app.
fn development_launch() -> bool {
    cfg!(debug_assertions)
        || std::env::args().any(|a| a == "--profile")
        || ["PM_NATIVE_PROFILE", "PM_NATIVE_REQUIRE_PROFILE", "PM_NATIVE_NO_ORIGINAL"]
            .iter()
            .any(|name| std::env::var_os(name).is_some())
}

/// Download Updates Automatically, as the profile says: on unless turned off.
pub(crate) fn auto_download(state: &StateSnapshot) -> bool {
    state.settings.get(AUTO_DOWNLOAD) != Some(&pm_model::Value::Bool(false))
}

/// Whether this app may ask which Claude Code and Codex are approved now
/// (`pm_agents::approved`): the switch, for every agent environment.
struct RuntimeUpdates(Arc<Switch>);
impl Default for RuntimeUpdates {
    fn default() -> Self {
        Self(Arc::new(runtime_updates_switch(true)))
    }
}
impl Global for RuntimeUpdates {}
pub(crate) fn runtime_updates(cx: &mut App) -> Arc<Switch> {
    cx.default_global::<RuntimeUpdates>().0.clone()
}
/// What the app may ask with Download Updates Automatically `on` or off. A
/// person's own app only, as for Sparkle's public feed. Off, a version in use
/// can still be withdrawn.
fn runtime_updates_for(on: bool) -> Updates {
    let own = shipping_id(&crate::platform::bundle_id().unwrap_or_default()) && !development_launch();
    match (own, on) {
        (false, _) => Updates::Never,
        (true, false) => Updates::Withdrawals,
        (true, true) => Updates::On,
    }
}
pub(crate) fn runtime_updates_switch(on: bool) -> Switch {
    Switch::new(runtime_updates_for(on))
}

const FIXTURE: &str = "update-feed.json";
/// What the development fixture holds: the release history for What's New.
#[derive(Clone, Default, Deserialize)]
pub struct Feed {
    /// GitHub release objects (`tag_name`, `name`, `body`, `published_at`, …).
    #[serde(default)]
    pub releases: Vec<serde_json::Value>,
}
impl Feed {
    fn releases(&self) -> Vec<Release> {
        self.releases
            .iter()
            .filter_map(|r| {
                Some(Release {
                    version: r["tag_name"].as_str()?.to_owned(),
                    draft: r["draft"].as_bool().unwrap_or(false),
                    prerelease: r["prerelease"].as_bool().unwrap_or(false),
                    metadata: r.clone(),
                })
            })
            .collect()
    }
}

/// The development fixture, when this is a development build that has one.
fn fixture(profile: &Path) -> Option<PathBuf> {
    let path = profile.join(FIXTURE);
    (cfg!(debug_assertions) && path.is_file()).then_some(path)
}
fn read_feed(path: &Path) -> std::result::Result<Feed, ServiceErrorCode> {
    let bytes = std::fs::read(path).map_err(|_| ServiceErrorCode::Unavailable)?;
    serde_json::from_slice(&bytes).map_err(|_| ServiceErrorCode::InvalidData)
}

#[derive(Default)]
struct State {
    whats_new: WhatsNew,
}
impl Global for State {}

/// Whether this build may look for updates at `feed`. A public feed needs an
/// HTTPS URL, a shipping build (no debug assertions, no profile or lane
/// launch) and a shipping bundle id; a loopback feed (a local proof) is the
/// only one a development or lane build may use, and never on a shipping id.
pub(crate) fn feed_allowed(feed: &str, has_key: bool, bundle: &str, shipping: bool) -> bool {
    let Ok(url) = url::Url::parse(feed) else {
        return false;
    };
    let shipping_id = shipping_id(bundle);
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !has_key || url.username() != "" || url.password().is_some() {
        return false;
    }
    if loopback {
        return matches!(url.scheme(), "http" | "https") && !shipping_id;
    }
    url.scheme() == "https" && shipping && shipping_id && pm_environment::may_update_from(feed)
}

/// Whether updates download by themselves: the profile's setting, told to the
/// updater as it starts and whenever the setting changes.
struct AutoDownload(bool);
impl Global for AutoDownload {}

/// Applies the profile's Download Updates Automatically if it changed.
/// Called at launch and on every state change.
pub(crate) fn follow(state: &StateSnapshot, cx: &mut App) {
    let on = auto_download(state);
    runtime_updates(cx).set(runtime_updates_for(on));
    if cx.try_global::<AutoDownload>().is_some_and(|a| a.0 == on) {
        return;
    }
    cx.set_global(AutoDownload(on));
    set_automatic_downloads(on, cx);
}

/// An update that was downloaded, verified and prepared in the background.
struct Prepared {
    /// What the person sees (`CFBundleShortVersionString`).
    version: String,
    title: Option<String>,
    /// The appcast's notes (Markdown), for What's New after it installs.
    notes: Option<String>,
    /// Installs and relaunches through the app's normal quit. It may be
    /// called again after a quit is cancelled.
    install: Rc<dyn Fn(&mut App)>,
}

/// The update ready to install, and the corner toasts that say so.
#[derive(Default)]
struct Ready {
    prepared: Option<Prepared>,
    /// The version whose toast was closed; `None` until read from the
    /// profile (no toast shows before that).
    dismissed: Option<Option<String>>,
    /// The toast in each editor window that shows it.
    toasts: Vec<(WeakEntity<Controller>, Entity<ToastView>)>,
    /// Relaunch Now was chosen: the quit it starts is under way.
    relaunching: Option<Instant>,
    ticking: bool,
}
impl Global for Ready {}

/// Whether the ready toast shows: an update is ready, its toast was not
/// closed for this version, and nothing is going that it would interrupt.
pub(crate) fn toast_wanted(ready: Option<&str>, dismissed: Option<&str>, busy: bool) -> bool {
    ready.is_some_and(|version| dismissed != Some(version)) && !busy
}

/// An export (the person's, an agent's or the render queue's) or an agent
/// run in any window, or a quit under way: the toast waits.
fn busy(cx: &App) -> bool {
    let exporting = exporting(&crate::export_coordinator::tasks().lock().unwrap().all());
    let relaunching = cx
        .try_global::<Ready>()
        .and_then(|r| r.relaunching)
        .is_some_and(|at| at.elapsed() < RELAUNCH_SETTLE);
    exporting
        || relaunching
        || crate::lifecycle::quitting(cx)
        || crate::entry::editors(cx).iter().any(|e| {
            let e = e.read(cx);
            e.builtins.export_job.is_some() || e.builtins.agent_working
        })
}

/// An export has not ended: running, or waiting its turn in the render queue.
fn exporting(tasks: &[pm_promedia::tasks::Task]) -> bool {
    tasks
        .iter()
        .any(|t| t.kind == pm_promedia::tasks::TaskKind::Export && !t.state.terminal())
}

/// The updater handed over a prepared update.
fn arrived(prepared: Prepared, cx: &mut App) {
    crate::diag::line(serde_json::json!({"update":"ready","version":prepared.version}));
    persist(
        NOTES,
        serde_json::json!({"version":prepared.version,"title":prepared.title,"body":prepared.notes}),
        cx,
    );
    cx.default_global::<Ready>().prepared = Some(prepared);
    tick_ready(cx);
}

/// Keeps the ready toast true to the moment, once a second while an update
/// is ready and its toast not closed.
fn tick_ready(cx: &mut App) {
    let ready = cx.default_global::<Ready>();
    if ready.ticking {
        return;
    }
    ready.ticking = true;
    cx.spawn(async move |cx| {
        while cx.update(show_or_hold) {
            cx.background_executor().timer(TICK).await;
        }
    })
    .detach();
}
/// Shows the toast in every editor window, or holds it; `false` once there
/// is nothing more to show.
fn show_or_hold(cx: &mut App) -> bool {
    let busy = busy(cx);
    let ready = cx.default_global::<Ready>();
    let Some(version) = ready.prepared.as_ref().map(|p| p.version.clone()) else {
        ready.ticking = false;
        return false;
    };
    let Some(dismissed) = ready.dismissed.clone() else {
        return true;
    };
    if dismissed.as_deref() == Some(version.as_str()) {
        ready.ticking = false;
        hide_toasts(cx);
        return false;
    }
    if toast_wanted(Some(&version), dismissed.as_deref(), busy) {
        show_toasts(cx);
    } else {
        hide_toasts(cx);
    }
    true
}
/// Puts the toast in each editor window that is not showing it, unless
/// another toast (an Undo) is up there: it waits for that one to go.
fn show_toasts(cx: &mut App) {
    for editor in crate::entry::editors(cx) {
        let current = editor.read(cx).action_toast.clone();
        let ours = cx.global::<Ready>().toasts.iter().any(|(weak, toast)| {
            weak.entity_id() == editor.entity_id()
                && current
                    .as_ref()
                    .is_some_and(|c| c.entity_id() == toast.entity_id())
        });
        if current.as_ref().is_some_and(|t| t.read(cx).live()) {
            continue;
        }
        if ours {
            // Ours, answered (Relaunch Now and its quit was cancelled):
            // a fresh one takes its place.
            cx.global_mut::<Ready>()
                .toasts
                .retain(|(weak, _)| weak.entity_id() != editor.entity_id());
        }
        let toast = editor.update(cx, |c, cx| {
            let toast = cx.new(|cx| {
                ToastView::closable(
                    READY_MESSAGE.into(),
                    (RELAUNCH_NOW, |cx: &mut App| cx.defer(relaunch_now)),
                    |cx: &mut App| cx.defer(dismiss),
                    cx,
                )
            });
            c.action_toast = Some(toast.clone());
            cx.notify();
            toast
        });
        cx.global_mut::<Ready>()
            .toasts
            .push((editor.downgrade(), toast));
    }
}
/// Takes the toast away from every window still showing it.
fn hide_toasts(cx: &mut App) {
    let toasts = std::mem::take(&mut cx.global_mut::<Ready>().toasts);
    for (weak, toast) in toasts {
        let _ = weak.update(cx, |c, cx| {
            if c.action_toast
                .as_ref()
                .is_some_and(|t| t.entity_id() == toast.entity_id())
            {
                c.action_toast = None;
                cx.notify();
            }
        });
    }
}
/// The toast's ✕: never again for this version (quitting still installs it).
fn dismiss(cx: &mut App) {
    let ready = cx.default_global::<Ready>();
    let Some(version) = ready.prepared.as_ref().map(|p| p.version.clone()) else {
        return;
    };
    ready.dismissed = Some(Some(version.clone()));
    crate::diag::line(serde_json::json!({"update":"dismissed","version":version}));
    persist(DISMISSED, serde_json::json!(version), cx);
    hide_toasts(cx);
}
/// Relaunch Now: installs the update and relaunches through the app's normal
/// quit (unsaved projects ask; Cancel keeps the app and the toast comes
/// back). Never while an export or an agent run is going: the
/// toast is held then, so this only meets one that started a moment ago.
pub(crate) fn relaunch_now(cx: &mut App) {
    if busy(cx) {
        return;
    }
    let ready = cx.default_global::<Ready>();
    let Some(install) = ready.prepared.as_ref().map(|p| p.install.clone()) else {
        return;
    };
    ready.relaunching = Some(Instant::now());
    hide_toasts(cx);
    crate::diag::line(serde_json::json!({"update":"relaunch_now"}));
    install(cx);
}

fn persist(key: &'static str, value: serde_json::Value, cx: &mut App) {
    let Some(profile) = cx.try_global::<Profile>().map(|p| p.0.clone()) else {
        return;
    };
    cx.background_executor()
        .spawn(async move {
            if let Ok(mut s) = storage(&profile) {
                let _ = s.set(key, value);
            }
        })
        .detach();
}
struct Profile(PathBuf);
impl Global for Profile {}

/// The notes of the update this launch is running, kept when it was ready
/// (`NOTES`): What's New's release history once it has installed.
fn installed_notes(kept: Option<&serde_json::Value>, current: &str) -> Option<Vec<Release>> {
    let kept = kept?;
    (kept["version"].as_str()? == current).then(|| {
        Feed {
            releases: vec![serde_json::json!({
                "tag_name": format!("v{current}"),
                "name": kept["title"],
                "body": kept["body"],
            })],
        }
        .releases()
    })
}

/// The first editor window after a launch that changed the version shows
/// What's New once, when no other sheet is up; the seen marker is written
/// when it is shown. Offline or no notes: nothing shows and it retries next launch.
pub fn after_launch(profile: PathBuf, window: pm_shell::OsWindow, cx: &mut App) {
    if cx.has_global::<Profile>() {
        return;
    }
    cx.set_global(Profile(profile.clone()));
    #[cfg(feature = "staging")]
    crate::staging::install(profile.clone(), cx);
    // Off the first-window critical path; `check_now` starts the updater on
    // demand if invoked before the timer fires.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
        let _ = cx.update(start);
    })
    .detach();
    let source = fixture(&profile);
    let current = current_version();
    let work = cx.background_executor().spawn({
        let current = current.clone();
        async move {
            let store = storage(&profile).ok();
            let read = |key| store.as_ref().and_then(|s| s.setting(key).ok().flatten());
            let text = |value: Option<serde_json::Value>| {
                value.and_then(|v| v.as_str().map(str::to_owned))
            };
            let seen = text(read(SEEN));
            let dismissed = text(read(DISMISSED));
            let releases = source
                .as_deref()
                .and_then(|p| read_feed(p).ok())
                .map(|f| f.releases())
                .or_else(|| installed_notes(read(NOTES).as_ref(), &current));
            (seen, dismissed, releases)
        }
    });
    cx.spawn(async move |cx| {
        let (seen, dismissed, releases) = work.await;
        cx.update(|cx| {
            cx.default_global::<Ready>().dismissed = Some(dismissed);
            tick_ready(cx);
            // Staging has a new version several times a day: what is new is
            // in its label's menu, and no sheet comes up by itself.
            if pm_environment::STAGING {
                return;
            }
            let mut host = Prefetched {
                seen,
                releases,
                marked: None,
            };
            let key = window_key(&window);
            let claim = cx
                .default_global::<State>()
                .whats_new
                .pending(&mut host, &key, &current)
                .ok()
                .flatten();
            if let Some(version) = host.marked.take() {
                persist(SEEN, serde_json::json!(version), cx);
            }
            if let Some(claim) = claim {
                present_when_free(claim, host.seen.unwrap_or_default(), window, cx);
            }
        });
    })
    .detach();
}
/// Waits for the window to be free of other sheets (recovery, onboarding).
fn present_when_free(
    claim: ReleaseClaim,
    previous: String,
    window: pm_shell::OsWindow,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while crate::alert::sheet_shown(&window) {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
        }
        cx.update(|cx| whats_new(claim, &previous, &window, cx));
    })
    .detach();
}
/// Powermove ▸ What’s New…: opens the What's New sheet on demand,
/// using the local release fixture if present or Powermove 2.0's built-in notes.
pub fn show_whats_new(profile: PathBuf, window: pm_shell::OsWindow, cx: &mut App) {
    let source = fixture(&profile);
    let current = current_version();
    let work = cx.background_executor().spawn(async move {
        source
            .as_deref()
            .and_then(|p| read_feed(p).ok())
            .map(|f| f.releases())
            .unwrap_or_default()
    });
    cx.spawn(async move |cx| {
        let releases = work.await;
        cx.update(|_| {
            let t = pm_shell::tokens();
            let content = if releases.is_empty() {
                WhatsNewContent::v2_default(&current, RELEASES_PAGE)
            } else {
                WhatsNewContent::from_releases(
                    &releases,
                    &current,
                    RELEASES_PAGE,
                )
            };
            whats_new_sheet::present(&window, content, &t);
        });
    })
    .detach();
}

fn whats_new(claim: ReleaseClaim, _previous: &str, window: &pm_shell::OsWindowRef, cx: &mut App) {
    let t = pm_shell::tokens();
    let content = WhatsNewContent::from_releases(
        &claim.releases,
        &claim.current,
        RELEASES_PAGE,
    );
    whats_new_sheet::present(window, content, &t);
    // Marked seen now that it's on screen, even if a quit dismisses it.
    let mut host = Prefetched::default();
    if cx
        .global_mut::<State>()
        .whats_new
        .shown(&mut host, &claim)
        .is_ok()
        && let Some(version) = host.marked
    {
        persist(SEEN, serde_json::json!(version), cx);
    }
}

/// The What's New marker and release history, read before the check and
/// written after it, so no file work happens on the main thread.
#[derive(Default)]
struct Prefetched {
    seen: Option<String>,
    releases: Option<Vec<Release>>,
    marked: Option<String>,
}
impl ReleaseHost for Prefetched {
    fn seen_version(&mut self) -> ServiceResult<Option<String>> {
        Ok(self.seen.clone())
    }
    fn releases(&mut self) -> ServiceResult<Vec<Release>> {
        self.releases.clone().ok_or_else(|| {
            pm_services::ServiceError::message(ServiceErrorCode::Offline, "no release notes")
        })
    }
    fn mark_seen(&mut self, version: &str) -> ServiceResult<()> {
        self.marked = Some(version.into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Feed, Prefetched, current_version, storage};
    use pm_services::surface_backing::maintenance::{ReleaseHost, WhatsNew};
    #[test]
    fn fixture_feeds_read_github_release_objects() {
        let feed: Feed = serde_json::from_str(
            r#"{"releases":[{"tag_name":"v9.0.0","name":"Powermove 9","body":"- Faster"},
                            {"tag_name":"v8.9.0-beta.1","prerelease":true},{"name":"no tag"}]}"#,
        )
        .unwrap();
        let releases = feed.releases();
        assert_eq!(releases.len(), 2);
        assert!(releases[1].prerelease);
    }
    #[test]
    fn what_is_kept_at_once_is_all_kept() {
        let home = tempfile::tempdir().unwrap();
        let profile = &home.path().canonicalize().unwrap();
        let keys = ["a", "b", "c", "d"];
        std::thread::scope(|scope| {
            for key in keys {
                scope.spawn(move || storage(profile).unwrap().set(key, key.into()).unwrap());
            }
        });
        let store = storage(profile).unwrap();
        assert!(keys.iter().all(|key| store.setting(key).unwrap().is_some_and(|kept| kept == *key)));
    }
    #[cfg(feature = "staging")]
    #[test]
    fn staging_is_updated_by_its_own_cloud_only() {
        use super::feed_allowed;
        let own = format!("{}/v1/updates/appcast.xml", pm_environment::ORIGIN);
        let id = pm_environment::BUNDLE_ID;
        assert!(feed_allowed(&own, true, id, true));
        assert!(!feed_allowed(&own, false, id, true) && !feed_allowed(&own, true, id, false));
        assert!(!feed_allowed(&own, true, "com.zellzoi.powermove", true));
        assert!(!feed_allowed(&own, true, pm_first_launch::BETA_BUNDLE_ID, true));
        for other in [
            "https://github.com/iterative-computer/powermove/releases/latest/download/appcast.xml",
            "https://cloud.trypowermove.com/v1/updates/appcast.xml",
            "http://127.0.0.1:8765/appcast.xml",
            &format!("{own}?x=1"),
            &own.replacen("https://", "http://", 1),
        ] {
            assert!(!feed_allowed(other, true, id, true), "{other}");
        }
    }
    #[cfg(not(feature = "staging"))]
    #[test]
    fn only_a_shipping_build_on_a_shipping_id_may_use_a_public_feed() {
        use super::feed_allowed;
        const PRODUCTION_ID: &str = pm_environment::BUNDLE_ID;
        let beta = pm_first_launch::BETA_BUNDLE_ID;
        let public = "https://github.com/iterative-computer/powermove/releases/latest/download/appcast.xml";
        assert!(feed_allowed(public, true, PRODUCTION_ID, true));
        assert!(feed_allowed(public, true, beta, true));
        assert!(!feed_allowed(public, true, "com.powermove.staging", true));
        // Development, lane and profile launches never contact the real feed.
        assert!(!feed_allowed(public, true, PRODUCTION_ID, false));
        assert!(!feed_allowed(public, true, "com.powermove.native.dev", true));
        assert!(!feed_allowed(public, true, "com.powermove.native.dev.w122-release", false));
        // No key, plain HTTP, credentials or nonsense: never.
        assert!(!feed_allowed(public, false, PRODUCTION_ID, true));
        assert!(!feed_allowed("http://example.com/appcast.xml", true, PRODUCTION_ID, true));
        assert!(!feed_allowed("https://u:p@example.com/appcast.xml", true, PRODUCTION_ID, true));
        assert!(!feed_allowed("appcast.xml", true, PRODUCTION_ID, true));
        // A loopback feed is a local proof: development ids only.
        let local = "http://127.0.0.1:8765/appcast.xml";
        assert!(feed_allowed(local, true, "com.powermove.native.dev.w122-release", false));
        assert!(feed_allowed("http://[::1]:8765/appcast.xml", true, "com.powermove.native.dev", false));
        assert!(!feed_allowed(local, true, PRODUCTION_ID, true));
        assert!(!feed_allowed("http://localhost.example.com/appcast.xml", true, "com.powermove.native.dev", false));
    }
    #[test]
    fn the_ready_toast_waits_for_exports_and_agent_runs() {
        use super::toast_wanted;
        // Nothing ready: no toast.
        assert!(!toast_wanted(None, None, false));
        // Ready and idle: it shows.
        assert!(toast_wanted(Some("2.1.0"), None, false));
        // An export, render-queue job or agent run is going (or a quit):
        // held, and it shows again once that has finished.
        assert!(!toast_wanted(Some("2.1.0"), None, true));
        assert!(toast_wanted(Some("2.1.0"), None, false));
    }
    #[test]
    fn a_queued_or_running_export_holds_the_toast_until_it_ends() {
        use super::{exporting, toast_wanted};
        use pm_promedia::tasks::{BackgroundTasks, ProgressUnit, TaskKind, TaskSpec};
        let mut tasks = BackgroundTasks::default();
        let enqueue = |tasks: &mut BackgroundTasks, kind| {
            let spec = TaskSpec {
                title: "Film".into(),
                kind,
                unit: ProgressUnit::Frames,
                priority: 0,
                total: 100,
            };
            tasks
                .enqueue("window".into(), "project".into(), spec)
                .unwrap()
        };
        let held =
            |tasks: &BackgroundTasks| !toast_wanted(Some("2.1.0"), None, exporting(&tasks.all()));
        enqueue(&mut tasks, TaskKind::Captions);
        assert!(!held(&tasks), "captions are not an export");
        tasks.start_next().unwrap();
        enqueue(&mut tasks, TaskKind::Export);
        assert!(held(&tasks), "a render-queue job waiting its turn");
        let export = tasks.start_next().unwrap();
        assert!(held(&tasks), "an export rendering");
        tasks.finish(export, Ok(())).unwrap();
        assert!(!held(&tasks), "shown once it has finished");
    }
    #[test]
    fn a_closed_toast_never_returns_for_that_version_only() {
        use super::toast_wanted;
        assert!(!toast_wanted(Some("2.1.0"), Some("2.1.0"), false));
        assert!(!toast_wanted(Some("2.1.0"), Some("2.1.0"), true));
        // A newer update asks again.
        assert!(toast_wanted(Some("2.1.1"), Some("2.1.0"), false));
    }
    #[test]
    fn whats_new_after_an_update_reads_the_notes_kept_when_it_was_ready() {
        use super::installed_notes;
        let kept =
            serde_json::json!({"version":"2.1.0","title":"Powermove 2.1","body":"- Faster export"});
        let releases = installed_notes(Some(&kept), "2.1.0").expect("this version's notes");
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].version, "v2.1.0");
        assert_eq!(releases[0].metadata["body"], "- Faster export");
        // Another version is running (the update never installed): no notes.
        assert!(installed_notes(Some(&kept), "2.0.9").is_none());
        assert!(installed_notes(None, "2.1.0").is_none());
        // And What's New offers them once, from the version seen before.
        let mut host = Prefetched {
            seen: Some("2.0.9".into()),
            releases: Some(releases),
            marked: None,
        };
        let claim = WhatsNew::default()
            .pending(&mut host, "w", "2.1.0")
            .unwrap()
            .expect("What's New shows after the update");
        assert_eq!(claim.releases[0].version, "v2.1.0");
    }
    #[test]
    fn whats_new_waits_for_notes_and_marks_a_fresh_install_seen() {
        let current = current_version();
        let mut fresh = Prefetched::default();
        assert!(
            WhatsNew::default()
                .pending(&mut fresh, "w", &current)
                .unwrap()
                .is_none()
        );
        assert_eq!(fresh.marked.as_deref(), Some(current.as_str()));
        let mut offline = Prefetched {
            seen: Some("0.0.1".into()),
            ..Default::default()
        };
        assert!(
            WhatsNew::default()
                .pending(&mut offline, "w", &current)
                .is_err()
        );
        assert!(offline.marked.is_none());
        let _ = offline.releases();
    }
    #[test]
    fn updates_download_by_themselves_unless_turned_off() {
        use super::{AUTO_DOWNLOAD, auto_download};
        use pm_kernel::state::{StateOp, StateSnapshot, StateTransaction};
        let set = |value: Option<pm_model::Value>| {
            StateSnapshot::seeded()
                .stage(StateTransaction {
                    ops: vec![StateOp::Setting {
                        key: AUTO_DOWNLOAD.into(),
                        value,
                    }],
                    ..Default::default()
                })
                .expect("a profile setting")
                .0
        };
        assert!(auto_download(&StateSnapshot::seeded()), "on by default");
        assert!(!auto_download(&set(Some(pm_model::Value::Bool(false)))));
        assert!(auto_download(&set(Some(pm_model::Value::Bool(true)))));
        assert!(auto_download(&set(None)));
    }
}
