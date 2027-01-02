//! An extension at an earlier version in one project, which the library's
//! changes then don't reach: "Use Here" in Project History, and the
//! extensions a restored version was saved with. The project gets a copy of
//! its own ([`pm_ext_history::registry`]); the library's stays as it is. This
//! says which there are; going there is
//! [`pm_cloud_client::shared::Shared::go_back`].
use pm_environment::words::HERE;
use super::history_sheet::Entry;
use crate::extension_history::FROM_A_WORKSPACE;
use pm_ext_history::{
    History, ObjectId,
    registry::{Registry, STORE},
};
use pm_mcp::extension_lock::{ExtensionLock, Locked};
use pm_project_history::ProjectHistory;
use serde_json::Value;
use std::path::Path;

type Said<T> = Result<T, String>;
fn said(error: pm_ext_history::Error) -> String {
    error.0
}

/// The list of extensions `version` of a project was saved with.
pub fn list_of(history: &ProjectHistory, version: ObjectId) -> Said<Value> {
    let list = history.file(version, "extensions.lock").map_err(|e| e.to_string())?;
    Ok(list.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default())
}
/// Whether the project can keep a version of its own. The Store's come from
/// the Store, at the version it has.
pub fn can_hold(extension: &Locked) -> bool {
    !extension.cloud_id.starts_with(STORE)
}
/// The versions of `extension` kept here, newest first, and whether there
/// may be more. One that changed no files, or removed them, isn't one to go
/// back to.
pub fn versions(profile: &Path, extension: &Locked, limit: usize) -> Said<(Vec<Entry>, bool)> {
    let (history, key) = (History::new(profile), &extension.key);
    let log = history.log(key, limit).map_err(said)?;
    let older = log.len() >= limit;
    let mut shown: Vec<Entry> = vec![];
    for version in crate::extension_history::that_changed(&history, key, &log) {
        if history.files(key, version.tree).is_ok_and(|f| f.is_empty()) {
            continue;
        }
        let (by, what) = match version.time {
            0 => ("", FROM_A_WORKSPACE),
            _ => (version.author.as_str(), pm_ext_history::said(&version.message).trim()),
        };
        shown.push(Entry {
            id: version.id.to_string(),
            at: version.time,
            by: by.to_owned(),
            what: what.to_owned(),
            now: false,
        });
        if shown.len() == 1 && version.tree == extension.tree {
            shown[0].now = true;
        }
    }
    Ok((shown, older))
}

/// What differs between the extensions a project loads and those one of its
/// versions was saved with.
#[derive(Debug, Default)]
pub struct Then {
    /// Those that can go back, and to which of their versions.
    pub back: Vec<(Locked, ObjectId)>,
    /// Those that can't, a sentence each.
    pub not: Vec<String>,
}
pub fn then(profile: &Path, project: &str, now: &ExtensionLock, list: &Value) -> Said<Then> {
    let history = History::new(profile);
    let mut then = Then::default();
    // One the project has stopped using is used again once it goes back.
    let registry = Registry::read(profile).map_err(said)?;
    let mut others = vec![];
    for (cloud_id, was) in list["extensions"].as_object().into_iter().flatten() {
        let Some(id) = was["id"].as_str().filter(|_| now.entries.iter().all(|x| x.cloud_id != *cloud_id)) else {
            continue;
        };
        let own = registry.outside(project).into_iter().find(|x| x.cloud_id == *cloud_id);
        let folder = own.map(|own| own.folder).or_else(|| registry.library_folder(registry.workspace(project), cloud_id));
        let key = folder.as_deref().map(|folder| pm_ext_history::key(folder, id));
        let head = key.as_deref().map(|key| history.head(key)).transpose().map_err(said)?.flatten();
        match (folder, key, head) {
            (Some(folder), Some(key), Some(head)) => {
                others.push(Locked { cloud_id: cloud_id.clone(), id: id.into(), folder, key, tree: head.tree });
            }
            // It came inside the project's file, and comes back with it.
            _ if history.head(&format!("{cloud_id}~{id}")).map_err(said)?.is_some() => {}
            _ => then.not.push(format!("“{}” isn’t on {HERE}.", super::extensions::called(id))),
        }
    }
    for extension in now.entries.iter().chain(&others) {
        let (id, was) = (super::extensions::called(&extension.id), &list["extensions"][&extension.cloud_id]);
        if !can_hold(extension) {
            let known = &now.json["extensions"][&extension.cloud_id]["version"];
            let manifest = std::fs::read(extension.folder.join("manifest.json")).unwrap_or_default();
            let manifest: Value = serde_json::from_slice(&manifest).unwrap_or_default();
            let is = if known.is_null() { &manifest["version"] } else { known };
            let was = &was["version"];
            if let (Some(was), true) = (was.as_str(), was != is) {
                then.not.push(format!("“{id}” was at version {was}."));
            }
            continue;
        }
        let Some(tree) = was["tree"].as_str() else { continue };
        if tree == extension.tree.to_string() {
            continue;
        }
        let log = history.log(&extension.key, usize::MAX).map_err(said)?;
        match log.iter().find(|version| version.tree.to_string() == tree) {
            Some(version) => then.back.push((extension.clone(), version.id)),
            None => then.not.push(format!("“{id}” was different, and that version isn’t on {HERE}.")),
        }
    }
    Ok(then)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_ext_history::{Author, registry::PROJECT};
    use serde_json::json;

    /// A Library with "glow" at three versions, "one" to "three".
    fn library() -> (tempfile::TempDir, Locked) {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("extensions/glow");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), json!({"id": "glow"}).to_string()).unwrap();
        let (history, key) = (History::new(dir.path()), pm_ext_history::key(&folder, "glow"));
        for text in ["one", "two", "three"] {
            std::fs::write(folder.join("index.ts"), text).unwrap();
            history.record(&key, &folder, &Author::person(None), text).unwrap();
        }
        let held = history.lock().unwrap();
        let cloud_id = Registry::change(dir.path(), &held, |r| r.record(&folder)).unwrap().unwrap();
        drop(held);
        let tree = history.head(&key).unwrap().unwrap().tree;
        (dir, Locked { cloud_id, id: "glow".into(), folder, key, tree })
    }
    /// A workspace's own commits say neither who made them nor when.
    #[test]
    fn a_version_from_a_workspace_is_listed_with_who_brought_it_and_when() {
        let (dir, glow) = library();
        let (history, folder) = (History::new(dir.path()), dir.path().join("extensions/haze"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("manifest.json"), json!({"id": "haze"}).to_string()).unwrap();
        let key = pm_ext_history::key(&folder, "haze");
        let tree = history.store(&key, &folder, &pm_ext_history::read_folder(&folder).unwrap()).unwrap();
        let line = {
            let held = history.lock().unwrap();
            history.follow_tree(&held, &key, "studio", &[], tree, None).unwrap()
        };
        let kit = Author { name: "kit".into(), email: "kit@studio.example".into() };
        history.commit_with_parents(&key, tree, &[line], &kit, "Pulled").unwrap();
        let haze = Locked { id: "haze".into(), folder: folder.clone(), key: key.clone(), tree, ..glow };
        let (listed, _) = versions(dir.path(), &haze, 10).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!((listed[0].by.as_str(), listed[0].what.as_str(), listed[0].now), ("kit", "Pulled", true));
        assert_ne!(listed[0].at, 0);
    }
    #[test]
    fn a_version_names_what_was_different_and_what_cant_come_back() {
        let (dir, glow) = library();
        let (listed, _) = versions(dir.path(), &glow, 10).unwrap();
        let history = History::new(dir.path());
        let two = ObjectId::from_hex(listed[1].id.as_bytes()).unwrap();
        let tree = history.version(&glow.key, two).unwrap().tree.to_string();
        let store = Locked { cloud_id: "store:1".into(), id: "grain".into(), ..glow.clone() };
        let now = ExtensionLock {
            json: json!({"extensions": {"store:1": {"id": "grain", "version": "2.0.0"}}}),
            entries: vec![glow.clone(), store],
            missing: vec![],
        };
        let list = |tree: &str| json!({"extensions": {
            glow.cloud_id.clone(): {"id": "glow", "tree": tree},
            "store:1": {"id": "grain", "version": "1.0.0"},
        }});
        let found = then(dir.path(), "p1", &now, &list(&tree)).unwrap();
        assert_eq!(found.back, [(glow.clone(), two)]);
        assert_eq!(found.not, ["“Grain” was at version 1.0.0."]);
        // As it is now: nothing to say.
        assert!(then(dir.path(), "p1", &now, &list(&glow.tree.to_string())).unwrap().back.is_empty());
        let found = then(dir.path(), "p1", &now, &list(&"1".repeat(40))).unwrap();
        assert!(found.back.is_empty() && found.not[0].contains(pm_environment::here!("isn’t on this Mac")));
    }
    /// Nothing in the project uses them now; the version it goes back to does.
    #[test]
    fn what_only_the_earlier_version_used_goes_back_too() {
        let (dir, glow) = library();
        let (listed, _) = versions(dir.path(), &glow, 10).unwrap();
        let two = ObjectId::from_hex(listed[1].id.as_bytes()).unwrap();
        let tree = |version| History::new(dir.path()).version(&glow.key, version).unwrap().tree.to_string();
        let now = ExtensionLock { json: json!({"extensions": {}}), ..Default::default() };
        let list = |tree: &str| json!({"extensions": {
            glow.cloud_id.clone(): {"id": "glow", "tree": tree},
            "gone": {"id": "rays", "tree": tree},
        }});
        let found = then(dir.path(), "p1", &now, &list(&tree(two))).unwrap();
        assert_eq!(found.back, [(glow.clone(), two)]);
        assert_eq!(found.not, [pm_environment::here!("“Rays” isn’t on this Mac.")]);
        assert!(then(dir.path(), "p1", &now, &list(&glow.tree.to_string())).unwrap().back.is_empty());

        // From the copy the project has, not the Library's.
        let history = History::new(dir.path());
        let folder = dir.path().join(PROJECT).join("p1").join(&glow.cloud_id).join("glow");
        let held = history.lock().unwrap();
        Registry::change(dir.path(), &held, |r| r.put_copy("p1", &glow.cloud_id, "glow", None)).unwrap();
        drop(held);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(glow.folder.join("manifest.json"), folder.join("manifest.json")).unwrap();
        for text in ["one", "two"] {
            std::fs::write(folder.join("index.ts"), text).unwrap();
            history.record(&pm_ext_history::key(&folder, "glow"), &folder, &Author::person(None), text).unwrap();
        }
        let one = ObjectId::from_hex(listed[2].id.as_bytes()).unwrap();
        let found = then(dir.path(), "p1", &now, &list(&tree(one))).unwrap();
        assert_eq!(found.back.iter().map(|(x, _)| &x.folder).collect::<Vec<_>>(), [&folder]);
    }
}
