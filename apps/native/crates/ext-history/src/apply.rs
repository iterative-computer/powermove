use crate::{Error, Files, Result, ignored, write_atomic};
use std::{fs, path::Path};

fn safe(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && !ignored(part))
}

/// Makes the recorded files of `folder` equal `to`, in place: files that
/// differ are replaced whole (each through a temporary sibling), and files in
/// `owned` that `to` lacks are removed, with folders that end up empty. Nothing
/// else in the folder is touched: a developer's `.git`, `node_modules` and any
/// file the history never recorded stay exactly as they are. Repeating it after
/// an interruption finishes the same change.
pub fn apply(folder: &Path, owned: &Files, to: &Files) -> Result<()> {
    if let Some(bad) = owned.keys().chain(to.keys()).find(|p| !safe(p)) {
        return Err(Error(format!("Refused an unsafe extension path: {bad}")));
    }
    fs::create_dir_all(folder)?;
    for (path, file) in to {
        let target = folder.join(path);
        let same = fs::symlink_metadata(&target).is_ok_and(|meta| {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file()
                && (meta.permissions().mode() & 0o111 != 0) == file.executable
                && fs::read(&target).is_ok_and(|data| data == file.data)
        });
        if same {
            continue;
        }
        // A recorded file where a folder now stands, or the reverse, is only
        // cleared when the history owns what is there.
        let mut parent = target.parent();
        while let Some(dir) = parent.filter(|d| d.starts_with(folder) && *d != folder) {
            if fs::symlink_metadata(dir).is_ok_and(|m| !m.is_dir()) {
                let relative = dir.strip_prefix(folder).unwrap_or(dir).to_string_lossy();
                if !owned.contains_key(relative.as_ref()) {
                    return Err(Error(format!("{relative} is in the way of {path}.")));
                }
                fs::remove_file(dir)?;
            }
            parent = dir.parent();
        }
        if fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
            return Err(Error(format!("A folder is in the way of {path}.")));
        }
        write_atomic(&target, file)?;
    }
    for path in owned.keys().filter(|p| !to.contains_key(*p)) {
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
    Ok(())
}
