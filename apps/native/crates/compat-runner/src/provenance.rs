//! `extensions-provenance.json` beside the extensions folder: where each
//! extension came from and the choices that go with it. Full access is given
//! to one publisher's code under an id (`trustedPublisher`), never to the id:
//! another publisher's release installed under the same id isn't trusted.
use serde_json::{Value, json};
use std::{
    io::Write as _,
    path::{Path, PathBuf},
};

/// The publisher the shipped app recorded for every Store install.
const LEGACY_PUBLISHER: &str = "powermove-store-v1";

fn path(profile: &Path) -> PathBuf {
    profile.join("extensions-provenance.json")
}
/// The whole record (empty when there is none or it can't be read).
pub fn read(profile: &Path) -> Value {
    std::fs::read(path(profile))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}
/// Changes the record in one write: written beside it under a name of its
/// own, then renamed over it.
pub fn change(profile: &Path, change: impl FnOnce(&mut Value)) -> std::io::Result<()> {
    static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = WRITES
        .lock()
        .map_err(|_| std::io::Error::other("extension provenance is busy"))?;
    let path = path(profile);
    let mut value = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error),
    };
    if !value.is_object() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid extension provenance",
        ));
    }
    change(&mut value);
    let temporary = profile.join(format!(
        ".extensions-provenance.{}.{:?}.json",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut file = std::fs::File::create(&temporary)?;
    let written = serde_json::to_writer_pretty(&mut file, &value)
        .map_err(std::io::Error::from)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&temporary, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Who a Store folder's code comes from, by its marker: the publisher whose
/// release it is, or, for an install the shipped app made, its listing.
/// Who an installed Store extension is by, as its row says it: the
/// publisher of the listing this Mac published it as (a fork published as
/// one's own version), else the one it was installed from.
pub fn author(record: &Value, id: &str) -> Option<String> {
    let entry = &record[id];
    entry["published"]["coordinate"]
        .as_str()
        .and_then(|coordinate| coordinate.split_once('/'))
        .map(|(handle, _)| handle)
        .or_else(|| entry["publisherHandle"].as_str())
        .filter(|handle| !handle.is_empty())
        .map(|handle| format!("@{handle}"))
}

pub fn publisher(marker: &Value) -> Option<String> {
    marker["publisher"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let repo = marker["repoId"].as_str().filter(|r| !r.is_empty())?;
            Some(format!("{LEGACY_PUBLISHER}:{repo}"))
        })
}
/// Whether the person gave full access to the publisher of the Store folder
/// `id` whose marker this is.
pub fn trusted(record: &Value, id: &str, marker: &Value) -> bool {
    publisher(marker).is_some_and(|p| record[id]["trustedPublisher"] == p.as_str())
}
/// The person gives full access to this Store folder's publisher.
pub fn trust(profile: &Path, id: &str, marker: &Value) -> std::io::Result<()> {
    let publisher = publisher(marker).ok_or_else(|| std::io::Error::other("no Store publisher"))?;
    change(profile, |record| {
        record[id]["trustedPublisher"] = json!(publisher);
        if let Some(entry) = record[id].as_object_mut() {
            entry.remove("trusted");
        }
    })
}
/// Full access ends with the install: a later install of the same id asks again.
pub fn forget_trust(profile: &Path, id: &str) -> std::io::Result<()> {
    const KEYS: [&str; 2] = ["trustedPublisher", "trusted"];
    if !KEYS.iter().any(|key| read(profile)[id].get(key).is_some()) {
        return Ok(());
    }
    change(profile, |record| {
        if let Some(entry) = record.get_mut(id).and_then(Value::as_object_mut) {
            KEYS.iter().for_each(|key| drop(entry.remove(*key)));
        }
    })
}
/// After an install from listing `repo` by `publisher`: full access given to
/// the shipped app's install from the same listing (one listing has one
/// owner) follows it to its publisher. Nothing else carries over.
pub fn follow_listing(profile: &Path, id: &str, repo: &str, publisher: &str) {
    let legacy = format!("{LEGACY_PUBLISHER}:{repo}");
    if read(profile)[id]["trustedPublisher"] == legacy.as_str() {
        let _ = change(profile, |record| {
            if record[id]["trustedPublisher"] == legacy.as_str() {
                record[id]["trustedPublisher"] = json!(publisher);
            }
        });
    }
}
/// Whether settings saved for `id` before they were tied to a publisher
/// belong to `publisher`: the one installed when they were tied, once.
pub fn owns_older_values(record: &Value, id: &str, publisher: &str) -> bool {
    record[id]["valuesPublisher"] == publisher
}
/// The file whose presence says older settings were tied to publishers.
const VALUES_TIED: &str = ".extension-values-tied";

/// On launch: full access saved before it was tied to a publisher
/// (`trusted: true`) is tied to the publisher of the Store install there now,
/// or dropped when there is none. Settings saved before they were tied are
/// tied the same way, once: a publisher installed later never gets them.
pub fn migrate(profile: &Path) {
    tie_older_values(profile);
    let record = read(profile);
    let Some(entries) = record.as_object() else {
        return;
    };
    let old: Vec<String> = entries
        .iter()
        .filter(|(_, entry)| entry.get("trusted").is_some())
        .map(|(id, _)| id.clone())
        .collect();
    if old.is_empty() {
        return;
    }
    let root = profile.join("extensions");
    let _ = change(profile, |record| {
        for id in &old {
            let marker = crate::manifest::extension_id(id)
                .then(|| crate::store_host::marker(&root.join(id)))
                .flatten();
            let was = record[id]["trusted"] == true;
            if let Some(entry) = record[id].as_object_mut() {
                entry.remove("trusted");
                if let Some(publisher) = marker.as_ref().and_then(publisher).filter(|_| was) {
                    entry.insert("trustedPublisher".into(), json!(publisher));
                }
            }
        }
    });
}

fn tie_older_values(profile: &Path) {
    let flag = profile.join(VALUES_TIED);
    if flag.exists() {
        return;
    }
    let root = profile.join("extensions");
    let installed: Vec<(String, String)> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().to_str()?.to_owned();
            let marker = crate::manifest::extension_id(&id)
                .then(|| crate::store_host::marker(&entry.path()))??;
            Some((id, publisher(&marker)?))
        })
        .collect();
    let tied = installed.is_empty()
        || change(profile, |record| {
            for (id, publisher) in &installed {
                if record[id].get("valuesPublisher").is_none() {
                    record[id]["valuesPublisher"] = json!(publisher);
                }
            }
        })
        .is_ok();
    if tied {
        let _ = std::fs::write(flag, b"");
    }
}

#[cfg(test)]
#[test]
fn a_fork_published_as_ones_own_is_by_its_new_publisher() {
    let installed = json!({"shot-notes": {"publisherHandle": "mara"}});
    assert_eq!(author(&installed, "shot-notes").as_deref(), Some("@mara"));
    let published = json!({"shot-notes": {
        "publisherHandle": "mara",
        "published": {"coordinate": "theo/shot-notes"}
    }});
    assert_eq!(author(&published, "shot-notes").as_deref(), Some("@theo"));
    assert_eq!(author(&json!({}), "shot-notes"), None);
}
