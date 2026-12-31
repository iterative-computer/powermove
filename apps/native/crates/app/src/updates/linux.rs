use gpui::App;
use pm_agents::approved::{Switch, Updates};
use pm_kernel::state::StateSnapshot;
use pm_services::{Result as ServiceResult, storage::ServiceStorage};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
pub(crate) const AUTO_DOWNLOAD: &str = "autoDownloadUpdates";
pub(crate) const READY_MESSAGE: &str = "Update installed.";
pub(crate) const RELAUNCH_NOW: &str = "Relaunch Now";
pub const RELEASES_PAGE: &str = "https://github.com/iterative-computer/powermove/releases";
pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").into()
}
pub(crate) fn info_string(_key: &str) -> Option<String> {
    None
}
pub(crate) fn storage(_profile: &Path) -> ServiceResult<ServiceStorage> {
    ServiceStorage::open(_profile.join("updates"))
}
pub(crate) fn available(_cx: &App) -> bool {
    false
}
pub(crate) fn auto_download(_state: &StateSnapshot) -> bool {
    false
}
pub(crate) fn runtime_updates(_cx: &mut App) -> Arc<Switch> {
    Arc::new(runtime_updates_switch(false))
}
pub(crate) fn runtime_updates_switch(_on: bool) -> Switch {
    Switch::new(Updates::Never)
}
pub(crate) fn follow(_state: &StateSnapshot, _cx: &mut App) {}
pub(crate) fn check_quietly(_cx: &App) {}
pub(crate) fn relaunch_now(_cx: &mut App) {}
pub fn check_now(_profile: PathBuf, _window: pm_shell::OsWindow, _cx: &mut App) {}
pub fn after_launch(_profile: PathBuf, _window: pm_shell::OsWindow, _cx: &mut App) {}
pub fn show_whats_new(_profile: PathBuf, _window: pm_shell::OsWindow, _cx: &mut App) {}
