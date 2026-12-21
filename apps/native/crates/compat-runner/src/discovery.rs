//! Immediate extension children of the user's roots, without following links.
use crate::manifest;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Discovered {
    pub id: String,
    pub directory: PathBuf,
    /// `Err` holds the frozen parser's reason; the record shows it in Settings.
    pub manifest: Result<Value, String>,
    /// The Store marker of an install the shipped app made.
    pub store: Option<Value>,
}

/// The folder opened once: its manifest and its Store marker are read from
/// this one folder, even if a write swaps another into its name meanwhile,
/// so a Store install is never read as local mid-swap.
fn open_folder(directory: &Path) -> Option<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(directory)
        .ok()
}
/// A regular file in `folder` (`None`: missing, a link or not a file).
fn read_in(folder: &fs::File, name: &str) -> Option<std::io::Result<Vec<u8>>> {
    use std::{io::Read, os::fd::AsRawFd, os::fd::FromRawFd};
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: a NUL-terminated name relative to a descriptor we hold.
    let fd = unsafe {
        libc::openat(
            folder.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` was just opened and is owned by this File alone.
    let mut file = unsafe { fs::File::from_raw_fd(fd) };
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    Some(file.read_to_end(&mut bytes).map(|_| bytes))
}

fn scan_candidate(directory: &Path, name: &str) -> Option<Discovered> {
    let folder = open_folder(directory)?;
    let manifest = read_in(&folder, "manifest.json")?;
    let store = read_in(&folder, crate::store_host::STORE_MARKER).map(|bytes| {
        bytes
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(json!({}))
    });
    let parsed = manifest
        .map_err(|e| e.to_string())
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .and_then(|raw: Value| manifest::parse(&raw))
        .and_then(|manifest| {
            if manifest["id"] == name {
                Ok(manifest)
            } else {
                Err(format!("manifest id does not match folder \"{name}\""))
            }
        });
    Some(Discovered {
        id: name.to_owned(),
        directory: directory.to_owned(),
        manifest: parsed,
        store,
    })
}

/// Identity of the extensions under `roots` (ids, file names, sizes and
/// modification times): the same on every launch while nothing changes.
pub fn stamp(roots: &[PathBuf]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for found in scan(roots) {
        found.id.hash(&mut hash);
        if let Ok(tree) = crate::compile::fingerprint(&found.directory) {
            tree.hash(&mut hash);
        }
    }
    hash.finish()
}

/// Later roots replace earlier ones. A missing root is an empty one.
pub fn scan(roots: &[PathBuf]) -> Vec<Discovered> {
    let mut found = BTreeMap::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if manifest::extension_id(&name)
                && let Some(candidate) = scan_candidate(&entry.path(), &name)
            {
                found.insert(name, candidate);
            }
        }
    }
    found.into_values().collect()
}

pub(crate) fn project_origin(directory: &Path) -> Option<String> {
    let path = directory.join(".powermove-project-origin.json");
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > 16 * 1024 {
        return None;
    }
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value["project"].as_str().map(str::to_owned)
}

/// Who wrote it, from the shipped app's provenance file beside the extensions
/// folder. An unreadable file must not promote someone else's code.
fn trust(found: &Discovered) -> &'static str {
    if found.store.is_none() {
        return "local";
    }
    if project_origin(&found.directory).is_some() {
        return "store";
    }
    let record = found
        .directory
        .parent()
        .and_then(|root| root.parent())
        .map(crate::provenance::read)
        .unwrap_or_default();
    match &found.store {
        Some(marker) if crate::provenance::trusted(&record, &found.id, marker) => "store-trusted",
        _ => "store",
    }
}

/// The record the realm's loader plans from.
pub fn record(found: &Discovered, enabled: bool, graph: Result<Value, String>) -> Value {
    let trust = trust(found);
    let mut record = json!({"id":found.id,"scope":"user","enabled":enabled,"trust":trust});
    match (&found.manifest, graph) {
        (Err(error), _) => {
            record["manifest"] = Value::Null;
            record["health"] = json!({"state":"manifest-error","error":error});
        }
        (Ok(manifest), Err(error)) => {
            record["manifest"] = manifest.clone();
            record["health"] = json!({"state":"build-error","error":error});
        }
        (Ok(manifest), Ok(graph)) => {
            record["manifest"] = manifest.clone();
            record["graph"] = graph;
            record["health"] = json!({"state":"ok"});
        }
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A folder opened for reading stays the one read, even when a write
    /// swaps another into its name meanwhile: its manifest and its Store
    /// marker come from the same folder.
    #[test]
    fn a_folder_swapped_mid_read_is_still_read_whole() {
        let root = tempfile::tempdir().unwrap();
        let (store, local) = (root.path().join("one"), root.path().join(".one.stage"));
        for (folder, marked) in [(&store, true), (&local, false)] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("manifest.json"), r#"{"id":"one"}"#).unwrap();
            if marked {
                fs::write(
                    folder.join(crate::store_host::STORE_MARKER),
                    r#"{"releaseId":"r"}"#,
                )
                .unwrap();
            }
        }
        let opened = open_folder(&store).unwrap();
        assert!(read_in(&opened, "manifest.json").is_some());
        crate::ext_write::exchange(&store, &local).unwrap();
        let marker = read_in(&opened, crate::store_host::STORE_MARKER)
            .unwrap()
            .unwrap();
        assert_eq!(marker, br#"{"releaseId":"r"}"#);
        assert!(
            read_in(
                &open_folder(&store).unwrap(),
                crate::store_host::STORE_MARKER
            )
            .is_none()
        );
    }
    #[test]
    fn later_roots_win_and_broken_manifests_stay_visible_with_their_reason() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (root.path().join("a"), root.path().join("b"));
        for (base, id, version) in [
            (&first, "kept", "1.0.0"),
            (&first, "shadowed", "1.0.0"),
            (&second, "shadowed", "2.0.0"),
        ] {
            fs::create_dir_all(base.join(id)).unwrap();
            fs::write(
                base.join(id).join("manifest.json"),
                json!({"id":id,"name":id,"version":version,"apiVersion":1}).to_string(),
            )
            .unwrap();
        }
        fs::create_dir_all(second.join("broken")).unwrap();
        fs::write(second.join("broken/manifest.json"), "{").unwrap();
        fs::create_dir_all(second.join("Not-An-Id")).unwrap();
        let found = scan(&[first, second, root.path().join("missing")]);
        assert_eq!(
            found.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(),
            ["broken", "kept", "shadowed"]
        );
        assert!(found[0].manifest.is_err());
        assert_eq!(found[2].manifest.as_ref().unwrap()["version"], "2.0.0");
        let record = record(&found[0], true, Ok(json!({})));
        assert_eq!(record["health"]["state"], "manifest-error");
    }
}
