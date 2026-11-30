use crate::{Error, Files, Result, ignored};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// The folded spelling APFS compares names by (macOS volumes are
/// case-insensitive unless made otherwise).
pub(crate) fn fold(path: &str) -> String {
    path.to_lowercase()
}
fn safe(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !ignored(part))
}
/// Refuses a path reached through a link: nothing is written or removed
/// outside the extension folder.
fn no_links(folder: &Path, path: &str) -> Result<()> {
    let mut at = folder.to_path_buf();
    for part in path.split('/') {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Error(format!(
                "{path} goes through a link; nothing was changed."
            )));
        }
    }
    Ok(())
}

/// Makes the recorded files of `folder` equal `to`, in place. Files in `owned`
/// that `to` lacks go first (with folders that end up empty), then files that
/// differ are replaced whole, each through a fresh temporary file of its own.
/// Nothing else in the folder is touched: a developer's `.git`,
/// `node_modules` and any file the history never recorded stay as they are.
/// Names are compared as the filesystem does, ignoring case, so a case-only
/// rename keeps its file. Repeating it after an interruption finishes the
/// same change.
pub fn apply(folder: &Path, owned: &Files, to: &Files) -> Result<()> {
    if let Some(bad) = owned.keys().chain(to.keys()).find(|p| !safe(p)) {
        return Err(Error(format!("Refused an unsafe extension path: {bad}")));
    }
    let mut spellings = BTreeMap::new();
    for path in to.keys() {
        if let Some(other) = spellings.insert(fold(path), path) {
            return Err(Error(format!(
                "{other} and {path} differ only in case and cannot both exist on this Mac."
            )));
        }
    }
    for path in owned.keys().chain(to.keys()) {
        no_links(folder, path)?;
    }
    fs::create_dir_all(folder)?;
    // Removals first: a file that becomes a folder (or the reverse) and a
    // case-only rename then write into a clear place.
    for path in owned.keys().filter(|p| to.get(*p).is_none()) {
        let target = folder.join(path);
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_file() => fs::remove_file(&target)?,
            _ => continue,
        }
        let mut parent = target.parent();
        while let Some(dir) = parent.filter(|d| d.starts_with(folder) && *d != folder) {
            if fs::remove_dir(dir).is_err() {
                break;
            }
            parent = dir.parent();
        }
    }
    for (path, file) in to {
        let target = folder.join(path);
        let same = fs::symlink_metadata(&target).is_ok_and(|meta| {
            meta.is_file()
                && (meta.permissions().mode() & 0o111 != 0) == file.executable
                && fs::read(&target).is_ok_and(|data| data == file.data)
        });
        if same {
            continue;
        }
        let mut parent = target.parent();
        while let Some(dir) = parent.filter(|d| d.starts_with(folder) && *d != folder) {
            if fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
                let relative = dir.strip_prefix(folder).unwrap_or(dir).to_string_lossy();
                return Err(Error(format!("{relative} is in the way of {path}.")));
            }
            parent = dir.parent();
        }
        if fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
            return Err(Error(format!("A folder is in the way of {path}.")));
        }
        write_atomic(&target, file)?;
    }
    Ok(())
}

/// Writes `file` to `path` through a temporary sibling made only for this
/// write (created exclusively, never through a link), so a reader never sees
/// half a file and no existing file is reused.
pub(crate) fn write_atomic(path: &Path, file: &crate::File) -> std::io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().expect("a file in a folder");
    fs::create_dir_all(parent)?;
    let name = path.file_name().expect("a file name").to_string_lossy();
    let (temp, mut out) = loop {
        let temp = parent.join(format!(
            ".{name}.pm-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(if file.executable { 0o755 } else { 0o644 })
            .open(&temp)
        {
            Ok(out) => break (temp, out),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let written = (|| {
        out.write_all(&file.data)?;
        out.set_permissions(fs::Permissions::from_mode(if file.executable {
            0o755
        } else {
            0o644
        }))?;
        out.sync_all()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}
