#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::*;

use pm_services::{Result as ServiceResult, storage::ServiceStorage};
use std::path::Path;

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
