//! An extension at an earlier version in one project, which the library's
//! changes then don't reach: "Use Here" in Project History, and the
//! extensions a restored version was saved with. The project gets a copy of
//! its own ([`pm_ext_history::registry`]); the library's stays as it is.
use super::history_sheet::Entry;
use pm_compat_runner::ext_write::{self, After, Commit, Version, Who};
use pm_ext_history::{
    Author, History, ObjectId,
    registry::{PROJECT, Registry, STORE},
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
    for (n, version) in log.iter().enumerate() {
        let before = log.get(n + 1).map(|before| before.tree);
        if before == Some(version.tree) || history.files(key, version.tree).is_ok_and(|f| f.is_empty()) {
            continue;
        }
        shown.push(Entry {
            id: version.id.to_string(),
            at: version.time,
            by: version.author.clone(),
            what: version.message.lines().next().unwrap_or_default().trim().to_owned(),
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
            _ => then.not.push(format!("“{}” isn’t on this Mac.", super::extensions::called(id))),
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
            None => then.not.push(format!("“{id}” was different, and that version isn’t on this Mac.")),
        }
    }
    Ok(then)
}

/// Has `project` load `extension` at `version` of its history, and nothing
/// newer until somebody lets go of it. What a copy the project has already
/// says now becomes a version first. Blocking.
pub fn hold(profile: &Path, project: &str, workspace: Option<&str>, extension: &Locked, version: ObjectId) -> Said<()> {
    let history = History::new(profile);
    let held = ext_write::hold(&history).map_err(said)?;
    let (cloud_id, id) = (extension.cloud_id.as_str(), extension.id.as_str());
    let root = profile.join(PROJECT).join(project).join(cloud_id);
    let folder = root.join(id);
    let own = extension.folder == folder;
    let key = pm_ext_history::key(&folder, id);
    let tree = history.version(&extension.key, version).map_err(said)?.tree;
    let whole = history.files(&extension.key, tree).ok().and_then(|mut files| files.remove("manifest.json"));
    let whole = whole.and_then(|file| serde_json::from_slice::<Value>(&file.data).ok());
    if !whole.is_some_and(|manifest| manifest["id"] == id) {
        return Err("That version isn’t a whole extension.".into());
    }
    let there = Registry::read(profile).map_err(said)?.copy(project, cloud_id).cloned();
    // Where the two parted, for whoever adds this copy to the library again.
    let base = match &there {
        Some(copy) => copy.held.clone(),
        None => {
            let line = workspace.map(|at| history.line(&extension.key, at)).transpose().map_err(said)?.flatten();
            let base = match line {
                Some(line) => history.merge_base(&extension.key, version, line).map_err(said)?,
                None => Some(version),
            };
            base.map(|base| base.to_string())
        }
    };
    let trusted = there.as_ref().is_none_or(|copy| copy.trusted);

    let by = Author::person(None);
    if folder.is_dir() {
        history.record(&key, &folder, &by, "Edited on this Mac").map_err(said)?;
    }
    if !own {
        history.copy_history(&held, &extension.key, version, &key, "held").map_err(said)?;
    }
    let from = history.head(&key).map_err(said)?.map(|head| head.id);
    let message = "Went back to an earlier version";
    let (commit, parents) = match from {
        None => (version, vec![]),
        Some(from) => {
            let parents: Vec<_> = [from].into_iter().chain((!own).then_some(version)).collect();
            (history.commit_aside(&key, &folder, tree, &parents, &by, message).map_err(said)?, parents)
        }
    };
    let put = || {
        Registry::change(profile, &held, |registry| {
            registry.put_copy(project, cloud_id, id, base.as_deref()).map(|_| ())
        })
        .map_err(said)
    };
    // One the project loads already isn't trusted while its files change; a
    // new one isn't loaded until it has them.
    if there.is_some() {
        put()?;
    }
    let fill = |staging: &Path| -> std::io::Result<()> {
        let other = |e: pm_ext_history::Error| std::io::Error::other(e.0);
        history.write_tree(&key, tree, staging).map_err(other)?;
        if folder.is_dir() {
            pm_ext_history::carry_untracked(&folder, staging).map_err(other)?;
        }
        Ok(())
    };
    let after = After {
        key: key.clone(),
        version: Some(Version::Release {
            commit,
            tree,
            parents,
            from,
            who: Who::Person,
            message: message.into(),
        }),
        ..After::default()
    };
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    // History that couldn't be written is tried again at the next launch.
    let _finished = ext_write::stage(&history, &held, &root, id, Commit::Swap, Some(&fill), Some(after))
        .map_err(ext_write::unchanged)
        .and_then(|write| write.complete(&held, |_| Ok(())))
        .map_err(|e| pm_compat_runner::store_install::said(e, "The extension stays as it was."))?;
    if there.is_none() {
        put()?;
    }
    if trusted {
        Registry::change(profile, &held, |registry| registry.keep_trust(project, cloud_id, tree)).map_err(said)?;
    }
    Ok(())
}
/// `project`, which nobody shared, loads the Library's `cloud_id` again.
/// Blocking.
pub fn let_go(profile: &Path, project: &str, cloud_id: &str) -> Said<()> {
    let history = History::new(profile);
    let held = history.lock().map_err(said)?;
    Registry::change(profile, &held, |registry| {
        if registry.library_folder(None, cloud_id).is_none() {
            return Err(pm_ext_history::Error("Your Library doesn’t have this extension any more.".into()));
        }
        registry.end_copy(project, cloud_id);
        Ok(())
    })
    .map_err(said)?;
    drop(held);
    pm_compat_runner::host::rescan_all();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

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
    fn copy(profile: &Path, glow: &Locked) -> PathBuf {
        profile.join(PROJECT).join("p1").join(&glow.cloud_id).join("glow")
    }
    fn text(folder: &Path) -> String {
        std::fs::read_to_string(folder.join("index.ts")).unwrap()
    }
    #[test]
    fn one_project_goes_back_and_the_library_stays() {
        let (dir, glow) = library();
        let (profile, history) = (dir.path(), History::new(dir.path()));
        let (listed, older) = versions(profile, &glow, 10).unwrap();
        assert_eq!(listed.iter().map(|x| (x.what.as_str(), x.now)).collect::<Vec<_>>(), [("three", true), ("two", false), ("one", false)]);
        assert!(!older);
        let version = |n: usize| ObjectId::from_hex(listed[n].id.as_bytes()).unwrap();
        hold(profile, "p1", None, &glow, version(2)).unwrap();
        let folder = copy(profile, &glow);
        assert_eq!((text(&folder), text(&glow.folder)), ("one".into(), "three".into()));
        let registry = Registry::read(profile).unwrap();
        let known = registry.copy("p1", &glow.cloud_id).unwrap();
        assert_eq!((known.held.as_deref(), known.trusted), (Some(listed[2].id.as_str()), true));
        assert_eq!(registry.outside("p1")[0].folder, folder);
        assert!(registry.outside("p2").is_empty());

        // An edit made to the copy stays in its history when it goes to
        // another version, and what it was held from stays known.
        std::fs::write(folder.join("index.ts"), "mine").unwrap();
        hold(profile, "p1", None, &glow, version(1)).unwrap();
        assert_eq!(text(&folder), "two");
        let key = pm_ext_history::key(&folder, "glow");
        let kept = history.log(&key, 10).unwrap();
        assert!(kept.iter().any(|v| history.files(&key, v.tree).unwrap()["index.ts"].data == b"mine"));
        let registry = Registry::read(profile).unwrap();
        assert_eq!(registry.copy("p1", &glow.cloud_id).unwrap().held.as_deref(), Some(listed[2].id.as_str()));

        // And back within the copy's own versions.
        let own = Locked { folder: folder.clone(), key: key.clone(), tree: kept[0].tree, ..glow.clone() };
        let (listed, _) = versions(profile, &own, 10).unwrap();
        let first = listed.iter().find(|x| x.what == "one").unwrap();
        hold(profile, "p1", None, &own, ObjectId::from_hex(first.id.as_bytes()).unwrap()).unwrap();
        assert_eq!(text(&folder), "one");
        let_go(profile, "p1", &glow.cloud_id).unwrap();
        assert!(Registry::read(profile).unwrap().outside("p1").is_empty());
    }
    /// Going back is no way to accept what a guest changed.
    #[test]
    fn a_guests_version_put_back_is_still_nobodys_to_trust() {
        use pm_ext_history::origin::{Origin, Runs};
        let (dir, glow) = library();
        let (profile, history) = (dir.path(), History::new(dir.path()));
        hold(profile, "p1", None, &glow, history.head(&glow.key).unwrap().unwrap().id).unwrap();
        let folder = copy(profile, &glow);
        let key = pm_ext_history::key(&folder, "glow");
        let keep = |text: &str| {
            std::fs::write(folder.join("index.ts"), text).unwrap();
            history.record(&key, &folder, &Author::person(None), text).unwrap();
            let head = history.head(&key).unwrap().unwrap();
            (head.id, head.tree)
        };
        let change = |f: &dyn Fn(&mut Registry) -> pm_ext_history::Result<()>| {
            let held = history.lock().unwrap();
            Registry::change(profile, &held, f).unwrap();
        };
        let (guests, tree) = keep("guest");
        change(&|r| r.doubt_copy("p1", &glow.cloud_id, tree));
        let (edited, _) = keep("guest, and mine");
        let (accepted, tree) = keep("accepted");
        change(&|r| r.trust_copy("p1", &glow.cloud_id, tree).map(|_| ()));
        let own = Locked { folder: folder.clone(), key: key.clone(), tree, ..glow.clone() };
        for (version, runs) in [
            (guests, Runs::Unaccepted),
            (accepted, Runs::Freely),
            (edited, Runs::Unaccepted),
            (accepted, Runs::Freely),
        ] {
            hold(profile, "p1", None, &own, version).unwrap();
            assert_eq!(Origin::of(&folder).may_run([]), Ok(runs), "{}", text(&folder));
        }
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
        assert_eq!(found.not, ["“grain” was at version 1.0.0."]);
        // As it is now: nothing to say.
        assert!(then(dir.path(), "p1", &now, &list(&glow.tree.to_string())).unwrap().back.is_empty());
        let found = then(dir.path(), "p1", &now, &list(&"1".repeat(40))).unwrap();
        assert!(found.back.is_empty() && found.not[0].contains("isn’t on this Mac"));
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
        assert_eq!(found.not, ["“rays” isn’t on this Mac."]);
        assert!(then(dir.path(), "p1", &now, &list(&glow.tree.to_string())).unwrap().back.is_empty());

        // From the copy the project has, not the Library's.
        hold(dir.path(), "p1", None, &glow, two).unwrap();
        let folder = copy(dir.path(), &glow);
        let one = ObjectId::from_hex(listed[2].id.as_bytes()).unwrap();
        let found = then(dir.path(), "p1", &now, &list(&tree(one))).unwrap();
        assert_eq!(found.back.iter().map(|(x, _)| &x.folder).collect::<Vec<_>>(), [&folder]);
    }
}
