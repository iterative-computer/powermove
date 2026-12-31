//! Space on the Project panel's selection: the original files in the system's
//! own viewer.
use std::path::PathBuf;

/// Opens the first of `files` in the app the person opens such a file with.
pub fn toggle(files: Vec<(PathBuf, String)>) {
    show_at(files, 0);
}
/// The same for the file at `index`.
pub fn show_at(files: Vec<(PathBuf, String)>, index: usize) {
    if let Some((path, _)) = files.get(index).filter(|(path, _)| path.is_file()) {
        crate::platform::open_document(path);
    }
}
