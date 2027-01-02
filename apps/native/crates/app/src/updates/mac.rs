//! Powermove ▸ Check for Updates… and background updates through Sparkle 2.
//!
//! A release bundle carries `Contents/Frameworks/Sparkle.framework` and, in its
//! Info.plist, the appcast (`SUFeedURL`) and the EdDSA key that signs every
//! archive (`SUPublicEDKey`). The framework is loaded at the first editor window
//! and Sparkle owns the update itself: scheduled checks, download, EdDSA and
//! code-signature verification, and replacement on quit or relaunch through the
//! app's normal quit (dirty projects still ask).
//!
//! An update it prepared in the background it hands over
//! (`updater:willInstallUpdateOnQuit:immediateInstallationBlock:`), and the
//! shared half shows it. With Download Updates Automatically off, a check
//! shows Sparkle's own window, as before.
use super::{AutoDownload, Prepared, arrived, development_launch, feed_allowed};
use crate::alert::{Alert, Button};
use gpui::*;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol},
};
use objc2_foundation::{NSBundle, NSString};
use std::{cell::RefCell, path::PathBuf, rc::Rc};

pub(crate) fn info_string(key: &str) -> Option<String> {
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str(key))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|v| v.to_string())
}

/// Sparkle's standard controller and its delegate, once loaded; main thread
/// only. The controller holds its delegate weakly, so it is kept here too.
struct Sparkle {
    controller: Option<Retained<AnyObject>>,
    _delegate: Option<Retained<UpdaterDelegate>>,
}
impl Global for Sparkle {}

/// Whether this app updates itself (Sparkle loaded against an allowed feed):
/// Settings › General shows Download Updates Automatically only then.
pub(crate) fn available(cx: &App) -> bool {
    cx.try_global::<Sparkle>()
        .is_some_and(|s| s.controller.is_some())
}

/// Tells Sparkle, once it is loaded.
pub(super) fn set_automatic_downloads(on: bool, cx: &App) {
    if let Some(controller) = cx
        .try_global::<Sparkle>()
        .and_then(|s| s.controller.clone())
    {
        tell(&controller, on);
    }
}
fn tell(controller: &AnyObject, on: bool) {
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
pub(super) fn start(cx: &mut App) {
    if cx.has_global::<Sparkle>() {
        return;
    }
    let (tx, rx) = async_channel::unbounded();
    let delegate = MainThreadMarker::new().map(|mtm| UpdaterDelegate::new(tx, mtm));
    let controller = delegate.as_deref().and_then(sparkle_controller);
    if let Some(controller) = &controller {
        let on = cx.try_global::<AutoDownload>().is_none_or(|a| a.0);
        tell(controller, on);
        #[cfg(feature = "staging")]
        show_key(controller);
        // SAFETY: SPUStandardUpdaterController's public `startUpdater`.
        unsafe {
            let _: () = msg_send![&**controller, startUpdater];
        }
        cx.spawn(async move |cx| {
            while rx.recv().await.is_ok() {
                cx.update(|cx| {
                    if let Some(prepared) = ARRIVED.take() {
                        arrived(prepared, cx);
                    }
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
            let install = install.copy();
            ARRIVED.with(|a| {
                *a.borrow_mut() = Some(Prepared {
                    version,
                    title,
                    notes,
                    install: Rc::new(move |_: &mut App| install.call(())),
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

fn say(window: &pm_shell::OsWindowRef, message: &str, informative: &str) {
    let alert = Alert::new(message, informative, vec![Button::new("OK", ()).default()]);
    let _ = alert.sheet(window);
}

/// Powermove ▸ Check for Updates…: Sparkle's own check, window and notes.
pub fn check_now(_profile: PathBuf, window: pm_shell::OsWindow, cx: &mut App) {
    start(cx);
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
/// The window by what it is, as long as it is there.
pub(super) fn window_key(window: &pm_shell::OsWindow) -> String {
    format!("{:p}", Retained::as_ptr(window))
}
