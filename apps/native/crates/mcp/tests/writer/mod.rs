//! The app's own writer of extension folders, for hosts whose profile is
//! `root` and whose extensions are in its `live` folder.
use pm_ext_history::{History, Lock};
use pm_mcp::extensions::Change;
use std::path::Path;

pub fn hold(root: &Path) -> pm_mcp::Result<Lock> {
    pm_compat_runner::ext_write::hold(&History::new(root))
        .map_err(|error| pm_mcp::Error::invalid(error.0))
}
pub fn replace(root: &Path, held: &Lock, change: Change<'_>) -> pm_mcp::Result<()> {
    let live = root.join("live");
    pm_compat_runner::ext_write::publish(&History::new(root), held, &live, change)
}
