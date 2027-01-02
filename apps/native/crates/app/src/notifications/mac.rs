//! `UNUserNotificationCenter` presents.
use super::{Click, SOUND, chosen, record};
use block2::RcBlock;
use gpui::App;
use objc2::{
    AnyThread, define_class, msg_send,
    rc::Retained,
    runtime::{Bool, ProtocolObject},
};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use pm_services::surface_backing::authorization::{Authorization, CompletionNotice};

pub(super) fn frontmost(_: &App) -> bool {
    objc2::MainThreadMarker::new()
        .is_some_and(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).isActive())
}

pub(super) struct Center {
    center: Retained<UNUserNotificationCenter>,
    _delegate: Retained<Delegate>,
}
impl Center {
    /// None outside an app bundle, where the center aborts the process.
    pub(super) fn new() -> Option<Self> {
        objc2_foundation::NSBundle::mainBundle().bundleIdentifier()?;
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = Delegate::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Self {
            center,
            _delegate: delegate,
        })
    }
    pub(super) fn refresh(&self) {
        let done = RcBlock::new(|settings: std::ptr::NonNull<UNNotificationSettings>| {
            let settings = unsafe { settings.as_ref() };
            let status = match settings.authorizationStatus() {
                UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Ephemeral => {
                    Authorization::Authorized
                }
                UNAuthorizationStatus::Provisional => Authorization::Provisional,
                UNAuthorizationStatus::Denied => Authorization::Denied,
                _ => Authorization::NotDetermined,
            };
            record(status);
        });
        self.center
            .getNotificationSettingsWithCompletionHandler(&done);
    }
    pub(super) fn request(&self) {
        let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
            let status = if !error.is_null() {
                Authorization::Unavailable
            } else if granted.as_bool() {
                Authorization::Authorized
            } else {
                Authorization::Denied
            };
            record(status);
        });
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &done,
            );
    }
    pub(super) fn deliver(&self, notice: &CompletionNotice) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setBody(&NSString::from_str(&notice.body));
        let sound = UNNotificationSound::soundNamed(&NSString::from_str(SOUND));
        content.setSound(Some(&sound));
        // The thread is the identifier: a newer notice replaces the old one.
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(notice.identifier()),
            &content,
            None,
        );
        self.center
            .addNotificationRequest_withCompletionHandler(&request, None);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PMNativeNotificationDelegate"]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            let thread = response.notification().request().identifier().to_string();
            chosen(Click { id: thread, token: None });
            completion.call(());
        }
        /// The policy already left out the frontmost-and-visible case; a
        /// notice that got here shows as a banner (its conversation isn't on screen).
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }
    }
);
impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}
