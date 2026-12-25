//! What the library had when a version that keeps who put what in a project
//! ([`crate::Brought`]) first opened it. Nothing could be sent before that, so
//! all those projects name is the person's own. Only which they are is noted,
//! once: each is read when it is next opened, if it is still as it was.
use crate::{Error, FOLDER, ProjectHistory, Result, SavedFile, storage, write_whole};
use pm_kernel::library::LibraryStore;
use pm_kernel::project_files::{ProjectFileSeen, Seen};
use pm_model::Value;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io, path::Path};

const NAME: &str = "before.json";

#[derive(Default, Serialize, Deserialize)]
struct Before {
    files: Vec<SavedFile>,
    /// The projects that never had a file, by id.
    unsaved: BTreeSet<String>,
}
impl Before {
    fn of(library: &LibraryStore) -> Self {
        let mut out = Self::default();
        let rows = [library.projects(), library.trash()];
        for row in rows.into_iter().flatten().flatten() {
            // One that can't be read is asked about, as any other is.
            let Ok(meta) = library.read(&format!("projectMeta.{}", row.id)) else {
                continue;
            };
            let Some(file) = meta.as_ref().and_then(|meta| meta.get("file")) else {
                out.unsaved.insert(row.id);
                continue;
            };
            let text = |key: &str| file.get(key).and_then(Value::as_str);
            let number = |key: &str| text(key).and_then(|n| n.parse().ok()).unwrap_or(0);
            if let (Some(path), Some(sha256)) = (text("path"), text("savedHash")) {
                let (path, sha256) = (path.into(), sha256.to_owned());
                out.files.push(SavedFile { path, sha256, device: number("dev"), inode: number("ino") });
            }
        }
        out
    }
    fn read(profile: &Path) -> Self {
        let bytes = fs::read(profile.join(FOLDER).join(NAME)).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    fn write(&self, profile: &Path) -> Result<()> {
        write_whole(&profile.join(FOLDER).join(NAME), &serde_json::to_vec(self).map_err(storage)?)
    }
}

/// Notes what `library` has, the first time only.
pub(crate) fn note(profile: &Path, library: &LibraryStore) -> Result<()> {
    match fs::symlink_metadata(profile.join(FOLDER).join(NAME)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(profile.join(FOLDER))?;
            Before::of(library).write(profile)
        }
        noted => noted.map(drop).map_err(Error::from),
    }
}
/// Whether the project is one of those: its file, or the first save of one
/// that had none.
pub(crate) fn had(history: &ProjectHistory, seen: &ProjectFileSeen, saved_before: bool) -> bool {
    let version = &seen.version;
    match seen.why {
        Seen::Opened { .. } => Before::read(history.profile()).files.iter().any(|file| {
            let same_file = (file.device, file.inode) == (version.stat.dev, version.stat.ino);
            file.sha256 == version.hash && (file.path == version.path || same_file)
        }),
        _ => !saved_before && history.brought().made_here.is_none() && unsaved(history),
    }
}
/// Whether it is one of those, and still has no file.
pub(crate) fn unsaved(history: &ProjectHistory) -> bool {
    Before::read(history.profile()).unsaved.contains(history.id())
}
/// It was given something that isn't the person's own: what it names is
/// looked at one by one, as any other project's is.
pub(crate) fn mixed(history: &ProjectHistory) -> Result<()> {
    let mut before = Before::read(history.profile());
    match before.unsaved.remove(history.id()) {
        true => before.write(history.profile()),
        false => Ok(()),
    }
}
