#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

use gpui::{App, Global};
use pm_agents::approved::{Switch, Updates};
use pm_kernel::state::StateSnapshot;
use pm_services::{Result as ServiceResult, storage::ServiceStorage};
use std::{path::Path, sync::Arc};

/// Settings › General › Download Updates Automatically (a profile setting):
/// on unless it was turned off.
pub(crate) const AUTO_DOWNLOAD: &str = "autoDownloadUpdates";
/// The ready toast's words and its action.
pub(crate) const READY_MESSAGE: &str = "Update installed.";
pub(crate) const RELAUNCH_NOW: &str = "Relaunch Now";
pub const RELEASES_PAGE: &str = "https://github.com/iterative-computer/powermove/releases";

/// The running app's version: the bundle's, else the crate's.
pub fn current_version() -> String {
    info_string("CFBundleShortVersionString").unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
}
pub(crate) fn storage(profile: &Path) -> ServiceResult<ServiceStorage> {
    ServiceStorage::open(profile.join("updates"))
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

#[cfg(test)]
mod tests {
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
