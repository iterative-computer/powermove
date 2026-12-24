//! Which project a file is. The id is inside the file, so a copy made in
//! Finder carries the original's: it is told apart by the file the
//! original's newest version was read from, and gets an id of its own. The
//! original, wherever it is, keeps its id and history.
use crate::{ProjectHistory, Result, all, usable_id};
use std::{fs, os::unix::fs::MetadataExt, path::Path};

/// Which project the file being opened or saved is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placed {
    /// The one its id names.
    Itself,
    /// A copy: the project to open it as, whose id it takes at its next save.
    Copy(String),
}

/// An id no other project has.
pub fn new_project_id() -> String {
    let mut bytes = [0u8; 16];
    // SAFETY: getentropy fills at most 256 bytes of a buffer this owns.
    if unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        // Never fails for a buffer this small on macOS.
        unreachable!("no entropy: {}", std::io::Error::last_os_error());
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("project-{hex}")
}

/// Which project the file at `path`, whose contents say `id`, is.
///
/// It is a copy only while the file `id`'s newest version was read from is
/// still somewhere else. That file gone means this is the same file, moved.
/// Its disk not being connected means a copy: a file moved between disks
/// can't be told from one copied there, and taking the id would take it
/// from the original when its disk comes back.
pub fn place(profile: &Path, path: &Path, id: &str) -> Result<Placed> {
    if !usable_id(id) {
        return Ok(Placed::Copy(known_copy(profile, path, id)?));
    }
    let Some(known) = ProjectHistory::open(profile, id)?.sidecar()?.file else {
        return Ok(Placed::Itself);
    };
    let is = |meta: &fs::Metadata| meta.dev() == known.device && meta.ino() == known.inode;
    let here = fs::symlink_metadata(path).ok();
    if known.path == path || here.as_ref().is_some_and(is) {
        return Ok(Placed::Itself);
    }
    // The same file under another spelling of its name.
    let there = fs::symlink_metadata(&known.path).ok();
    if let (Some(here), Some(there)) = (&here, &there)
        && (here.dev(), here.ino()) == (there.dev(), there.ino())
    {
        return Ok(Placed::Itself);
    }
    if there.is_some_and(|meta| meta.is_file()) || !disk_connected(&known.path) {
        return Ok(Placed::Copy(known_copy(profile, path, id)?));
    }
    Ok(Placed::Itself)
}

/// The id given to the copy at `path` before, or a new one.
fn known_copy(profile: &Path, path: &Path, id: &str) -> Result<String> {
    for history in all(profile) {
        // One that can't be read is no reason to fail this file's.
        let Ok(sidecar) = history.sidecar() else {
            continue;
        };
        if sidecar.copy_of.as_deref() == Some(id)
            && sidecar.file.is_some_and(|file| file.path == path)
        {
            return Ok(history.id().to_owned());
        }
    }
    Ok(new_project_id())
}

/// Whether the disk `path` is on is there (only `/Volumes` holds others).
fn disk_connected(path: &Path) -> bool {
    let mut parts = path.components();
    let disk: std::path::PathBuf = parts.by_ref().take(3).collect();
    !disk.starts_with("/Volumes") || disk.is_dir()
}
