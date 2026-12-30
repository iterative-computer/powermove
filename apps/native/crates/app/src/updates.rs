//! Powermove ▸ Check for Updates… through Sparkle 2, background updates, and
//! What's New (S112).
//!
//! A release bundle carries `Contents/Frameworks/Sparkle.framework` and, in its
//! Info.plist, the appcast (`SUFeedURL`) and the EdDSA key that signs every
//! archive (`SUPublicEDKey`). The framework is loaded at the first editor window
//! and Sparkle owns the update itself: scheduled checks, download, EdDSA and
//! code-signature verification, and replacement on quit or relaunch through the
//! app's normal quit (dirty projects still ask).
//!
//! With Settings › General › Download Updates Automatically on (the default),
//! a scheduled check downloads and prepares the update with no window; Sparkle
//! then hands it over (`updater:willInstallUpdateOnQuit:immediateInstallationBlock:`)
//! and the editor's corner toast says "Update installed." with Relaunch Now and
//! a close ✕. Quitting installs it either way. The toast waits while an export
//! or an agent run is going, and closing it hides it for that version for good.
//! Turned off, a check shows Sparkle's own window, as before.
//!
//! Only a shipping build on a shipping bundle id may start Sparkle against a
//! public HTTPS feed. Development builds, lane and profile launches start it only
//! against a loopback feed (a local proof), so they never contact the real feed.
//! The same switch and the same builds let Claude Code and Codex move to newer versions
//! Powermove approved (`pm_agents::approved`).
//! What's New reads its release notes from the update that was installed (its
//! appcast notes, kept when it was ready), or from the development fixture
//! `<profile>/update-feed.json`, and never touches the network.
use crate::{
    action_toast::ToastView,
    alert::{Alert, Button},
    session::Controller,
};
use gpui::*;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol},
};
use objc2_app_kit::NSWindow;
use objc2_foundation::{NSBundle, NSString};
use pm_kernel::state::StateSnapshot;
use pm_services::{
    Result as ServiceResult, ServiceErrorCode,
    storage::ServiceStorage,
    surface_backing::maintenance::{Release, ReleaseClaim, ReleaseHost, WhatsNew},
};
use pm_agents::approved::{Switch, Updates};
use serde::Deserialize;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const SEEN: &str = "app.whats-new.seen";
/// Settings › General › Download Updates Automatically (a profile setting):
/// on unless it was turned off.
pub(crate) const AUTO_DOWNLOAD: &str = "autoDownloadUpdates";
/// The version whose ready toast was closed: it never shows for it again.
const DISMISSED: &str = "app.update.dismissed";
/// The ready update's appcast notes, for What's New once it is installed.
const NOTES: &str = "app.update.notes";
/// The ready toast's words and its action.
pub(crate) const READY_MESSAGE: &str = "Update installed.";
pub(crate) const RELAUNCH_NOW: &str = "Relaunch Now";
/// How often the ready toast looks at what the app is doing.
const TICK: Duration = Duration::from_secs(1);
/// After Relaunch Now, the toast stays away this long while the quit starts.
const RELAUNCH_SETTLE: Duration = Duration::from_secs(10);
const FIXTURE: &str = "update-feed.json";
pub const RELEASES_PAGE: &str = "https://github.com/iterative-computer/powermove/releases";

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
/// The running app's version: the bundle's, else the crate's.
pub fn current_version() -> String {
    info_string("CFBundleShortVersionString").unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
}
pub(crate) fn info_string(key: &str) -> Option<String> {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str(key))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string())
}
fn read_feed(path: &Path) -> std::result::Result<Feed, ServiceErrorCode> {
    let bytes = std::fs::read(path).map_err(|_| ServiceErrorCode::Unavailable)?;
    serde_json::from_slice(&bytes).map_err(|_| ServiceErrorCode::InvalidData)
}
pub(crate) fn storage(profile: &Path) -> ServiceResult<ServiceStorage> {
    ServiceStorage::open(profile.join("updates"))
}

#[derive(Default)]
struct State {
    whats_new: WhatsNew,
}
impl Global for State {}

/// Whether this build may start Sparkle against `feed`. A public feed needs an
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

/// Sparkle's standard controller and its delegate, once loaded; main thread
/// only. The controller holds its delegate weakly, so it is kept here too.
struct Sparkle {
    controller: Option<Retained<AnyObject>>,
    _delegate: Option<Retained<UpdaterDelegate>>,
}
impl Global for Sparkle {}

/// Whether updates download by themselves: the profile's setting, applied to
/// Sparkle as it starts and whenever the setting changes.
struct AutoDownload(bool);
impl Global for AutoDownload {}

/// Whether this app updates itself (Sparkle loaded against an allowed feed):
/// Settings › General shows Download Updates Automatically only then.
pub(crate) fn available(cx: &App) -> bool {
    cx.try_global::<Sparkle>()
        .is_some_and(|s| s.controller.is_some())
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

/// Applies the profile's Download Updates Automatically if it changed.
/// Called at launch and on every state change.
pub(crate) fn follow(state: &StateSnapshot, cx: &mut App) {
    let on = auto_download(state);
    runtime_updates(cx).set(runtime_updates_for(on));
    if cx.try_global::<AutoDownload>().is_some_and(|a| a.0 == on) {
        return;
    }
    cx.set_global(AutoDownload(on));
    if let Some(controller) = cx
        .try_global::<Sparkle>()
        .and_then(|s| s.controller.clone())
    {
        set_automatic_downloads(&controller, on);
    }
}
fn set_automatic_downloads(controller: &AnyObject, on: bool) {
    // SAFETY: SPUStandardUpdaterController's updater and its KVO-compliant,
    // main-thread `automaticallyDownloadsUpdates` property.
    unsafe {
        let updater: Option<Retained<AnyObject>> = msg_send![controller, updater];
        if let Some(updater) = updater {
            let _: () = msg_send![&*updater, setAutomaticallyDownloadsUpdates: Bool::new(on)];
        }
    }
}

/// Loads the bundled Sparkle and starts its updater (scheduled checks run as
/// the Info.plist says). Without a framework, feed or key, or when this build
/// may not use the feed, nothing loads and Check for Updates says so.
fn start_sparkle(cx: &mut App) {
    if cx.has_global::<Sparkle>() {
        return;
    }
    let (tx, rx) = async_channel::unbounded();
    let delegate = MainThreadMarker::new().map(|mtm| UpdaterDelegate::new(tx, mtm));
    let controller = delegate.as_deref().and_then(sparkle_controller);
    if let Some(controller) = &controller {
        let on = cx.try_global::<AutoDownload>().is_none_or(|a| a.0);
        set_automatic_downloads(controller, on);
        #[cfg(feature = "staging")]
        show_key(controller);
        // SAFETY: SPUStandardUpdaterController's public `startUpdater`.
        unsafe {
            let _: () = msg_send![&**controller, startUpdater];
        }
        cx.spawn(async move |cx| {
            while rx.recv().await.is_ok() {
                cx.update(|cx| {
                    arrived(cx);
                    #[cfg(feature = "staging")]
                    for update in HEARD.take() {
                        crate::staging::heard(update, cx);
                    }
                });
            }
        })
        .detach();
    }
    cx.set_global(Sparkle {
        _delegate: controller.as_ref().and(delegate),
        controller,
    });
    #[cfg(feature = "staging")]
    check_quietly(cx);
}
/// Staging's feed and archives are answered to its app alone: every request
/// of Sparkle's shows the key the app was built with.
#[cfg(feature = "staging")]
fn show_key(controller: &AnyObject) {
    let headers = objc2_foundation::NSDictionary::from_slices(
        &[&*NSString::from_str("X-Powermove-Update-Key")],
        &[&*NSString::from_str(pm_environment::UPDATE_KEY)],
    );
    // SAFETY: SPUUpdater's public `httpHeaders` property.
    unsafe {
        let updater: Option<Retained<AnyObject>> = msg_send![controller, updater];
        if let Some(updater) = updater {
            let _: () = msg_send![&*updater, setHttpHeaders: &*headers];
        }
    }
}
/// Looks for an update with no window: what comes of it is in the corner
/// label ([`crate::staging`]). At launch and by its menu; the hourly looks
/// are Sparkle's.
#[cfg(feature = "staging")]
pub(crate) fn check_quietly(cx: &App) {
    let Some(controller) = cx.try_global::<Sparkle>().and_then(|s| s.controller.clone()) else {
        return;
    };
    // SAFETY: SPUUpdater's public `checkForUpdatesInBackground`.
    unsafe {
        let updater: Option<Retained<AnyObject>> = msg_send![&*controller, updater];
        if let Some(updater) = updater {
            let _: () = msg_send![&*updater, checkForUpdatesInBackground];
        }
    }
}
fn sparkle_controller(delegate: &UpdaterDelegate) -> Option<Retained<AnyObject>> {
    let feed = info_string("SUFeedURL")?;
    let has_key = info_string("SUPublicEDKey").is_some_and(|k| !k.trim().is_empty());
    let bundle = crate::platform::bundle_id().unwrap_or_default();
    if !feed_allowed(&feed, has_key, &bundle, !development_launch()) {
        eprintln!("powermove: updates are off in this build (feed not allowed here)");
        return None;
    }
    let frameworks = NSBundle::mainBundle().privateFrameworksPath()?;
    let path = PathBuf::from(frameworks.to_string()).join("Sparkle.framework");
    let framework = NSBundle::bundleWithPath(&NSString::from_str(path.to_str()?))?;
    // SAFETY: loads the bundle's own signed Sparkle.framework (its code runs here).
    if !unsafe { framework.load() } {
        eprintln!("powermove: Sparkle.framework did not load; updates are off");
        return None;
    }
    let class = AnyClass::get(c"SPUStandardUpdaterController")?;
    // SAFETY: Sparkle 2's public initializer; the user driver delegate is
    // optional (nil). The updater starts once its settings are applied.
    unsafe {
        let none = std::ptr::null::<AnyObject>();
        let object: *mut AnyObject = msg_send![class, alloc];
        let object: *mut AnyObject = msg_send![
            object,
            initWithStartingUpdater: Bool::NO,
            updaterDelegate: delegate,
            userDriverDelegate: none
        ];
        Retained::from_raw(object)
    }
}

/// An update Sparkle downloaded, verified and prepared in the background.
struct Prepared {
    /// What the person sees (`CFBundleShortVersionString`).
    version: String,
    title: Option<String>,
    /// The appcast's notes (Markdown), for What's New after it installs.
    notes: Option<String>,
    /// Sparkle's immediate install: installs and relaunches through the
    /// app's normal quit. It may be called again after a quit is cancelled.
    install: block2::RcBlock<dyn Fn()>,
}
thread_local! {
    /// Handed from the delegate to the app's next turn.
    static ARRIVED: RefCell<Option<Prepared>> = const { RefCell::new(None) };
}
#[cfg(feature = "staging")]
thread_local! {
    /// What the delegate heard since the app's last turn.
    static HEARD: RefCell<Vec<crate::staging::Update>> = const { RefCell::new(Vec::new()) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMNativeUpdaterDelegate"]
    #[ivars = async_channel::Sender<()>]
    struct UpdaterDelegate;
    unsafe impl NSObjectProtocol for UpdaterDelegate {}
    impl UpdaterDelegate {
        /// SPUUpdaterDelegate: an automatically downloaded update is ready
        /// and installs when the app quits. Powermove takes over showing it
        /// (YES): no Sparkle window, and Relaunch Now calls `install`.
        #[unsafe(method(updater:willInstallUpdateOnQuit:immediateInstallationBlock:))]
        fn will_install_on_quit(
            &self,
            _updater: &AnyObject,
            item: &AnyObject,
            install: &block2::DynBlock<dyn Fn()>,
        ) -> Bool {
            let text = |value: Option<Retained<NSString>>| {
                value.map(|v| v.to_string()).filter(|v| !v.trim().is_empty())
            };
            // SAFETY: SUAppcastItem's public string properties.
            let (version, title, notes) = unsafe {
                (
                    text(msg_send![item, displayVersionString]),
                    text(msg_send![item, title]),
                    text(msg_send![item, itemDescription]),
                )
            };
            let Some(version) = version else {
                return Bool::NO;
            };
            ARRIVED.with(|a| {
                *a.borrow_mut() = Some(Prepared {
                    version,
                    title,
                    notes,
                    install: install.copy(),
                })
            });
            #[cfg(feature = "staging")]
            self.heard(crate::staging::Update::Ready(item_version(item)));
            let _ = self.ivars().try_send(());
            Bool::YES
        }
        #[cfg(feature = "staging")]
        #[unsafe(method(updater:didFindValidUpdate:))]
        fn found(&self, _updater: &AnyObject, item: &AnyObject) {
            self.heard(crate::staging::Update::Downloading(item_version(item)));
        }
        #[cfg(feature = "staging")]
        #[unsafe(method(updaterDidNotFindUpdate:))]
        fn found_nothing(&self, _updater: &AnyObject) {
            self.heard(crate::staging::Update::UpToDate);
        }
        #[cfg(feature = "staging")]
        #[unsafe(method(updater:didAbortWithError:))]
        fn stopped(&self, _updater: &AnyObject, error: &objc2_foundation::NSError) {
            // Sparkle's SUNoUpdateError: said above already.
            if error.code() != 1001 {
                self.heard(crate::staging::Update::Failed(error.localizedDescription().to_string()));
            }
        }
    }
);
#[cfg(feature = "staging")]
fn item_version(item: &AnyObject) -> String {
    // SAFETY: SUAppcastItem's public string property.
    let version: Option<Retained<NSString>> = unsafe { msg_send![item, displayVersionString] };
    version.map(|version| version.to_string()).unwrap_or_default()
}
#[cfg(feature = "staging")]
impl UpdaterDelegate {
    fn heard(&self, update: crate::staging::Update) {
        HEARD.with(|heard| heard.borrow_mut().push(update));
        let _ = self.ivars().try_send(());
    }
}
impl UpdaterDelegate {
    fn new(tx: async_channel::Sender<()>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(tx);
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }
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

/// Sparkle handed over a prepared update.
fn arrived(cx: &mut App) {
    let Some(prepared) = ARRIVED.with(|a| a.borrow_mut().take()) else {
        return;
    };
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
/// Relaunch Now: Sparkle installs the update and relaunches through the
/// app's normal quit (unsaved projects ask; Cancel keeps the app and the
/// toast comes back). Never while an export or an agent run is going: the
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
    install.call(());
}

fn say(window: &NSWindow, message: &str, informative: &str) {
    let alert = Alert::new(message, informative, vec![Button::new("OK", ()).default()]);
    let _ = alert.sheet(window);
}

/// Powermove ▸ Check for Updates…: Sparkle's own check, window and notes.
pub fn check_now(_profile: PathBuf, window: Retained<NSWindow>, cx: &mut App) {
    start_sparkle(cx);
    match cx
        .try_global::<Sparkle>()
        .and_then(|s| s.controller.clone())
    {
        // SAFETY: SPUStandardUpdaterController's IBAction; sender may be nil.
        Some(controller) => unsafe {
            let _: () = msg_send![&*controller, checkForUpdates: std::ptr::null::<AnyObject>()];
        },
        None => say(
            &window,
            "Couldn’t check for updates.",
            "This build of Powermove doesn’t update itself.",
        ),
    }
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

/// The notes of the update this launch is running, kept when Sparkle had it
/// ready (`NOTES`): What's New's release history once it has installed.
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
pub fn after_launch(profile: PathBuf, window: Retained<NSWindow>, cx: &mut App) {
    if cx.has_global::<Profile>() {
        return;
    }
    cx.set_global(Profile(profile.clone()));
    #[cfg(feature = "staging")]
    crate::staging::install(profile.clone(), cx);
    // Defer loading Sparkle.framework off the first-window critical path;
    // `check_now` loads it on demand if invoked before the timer fires.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_secs(2))
            .await;
        let _ = cx.update(start_sparkle);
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
            let key = format!("{:p}", Retained::as_ptr(&window));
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
    window: Retained<NSWindow>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while window.attachedSheet().is_some() {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
        }
        cx.update(|cx| whats_new(claim, &previous, &window, cx));
    })
    .detach();
}
/// Powermove ▸ What’s New…: opens the native What's New sheet on demand,
/// using the local release fixture if present or Powermove 2.0's built-in notes.
pub fn show_whats_new(profile: PathBuf, window: Retained<NSWindow>, cx: &mut App) {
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
                crate::whats_new_sheet::WhatsNewContent::v2_default(&current, RELEASES_PAGE)
            } else {
                crate::whats_new_sheet::WhatsNewContent::from_releases(
                    &releases,
                    &current,
                    RELEASES_PAGE,
                )
            };
            crate::whats_new_sheet::present(&window, content, &t);
        });
    })
    .detach();
}

fn whats_new(claim: ReleaseClaim, _previous: &str, window: &NSWindow, cx: &mut App) {
    let t = pm_shell::tokens();
    let content = crate::whats_new_sheet::WhatsNewContent::from_releases(
        &claim.releases,
        &claim.current,
        RELEASES_PAGE,
    );
    crate::whats_new_sheet::present(window, content, &t);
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
    use super::{Feed, Prefetched, current_version};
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
}
