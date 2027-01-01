//! App-owned secondary surfaces. Platform adapters never execute JavaScript.
//! `surface_routes` and `first_run` attach these to menus and windows. What
//! still waits for its owner is marked here.
pub mod sheet_layout;

/// The button and menu row that show a file where it lies.
pub const SHOW_FILE: &str = if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" };
/// This computer, in a sentence.
pub const HERE: &str = if cfg!(target_os = "macos") { "this Mac" } else { "this computer" };

pub mod recovery;

// Alerts are attached, except saving over a changed file, which needs a watcher.
// Notices, popouts and pickers wait for the shell's document tabs.
pub mod documents;
