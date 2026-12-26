//! `extensions.lock`: the extensions a project was saved with, by what they
//! are rather than what their folder is called, so the same ones can be
//! found again on another Mac. Made from the open project and the folders it
//! loads; each is recorded in its own history on the way.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
};

use pm_ext_history::{
    History, ObjectId,
    registry::{Place, Registry, STORE},
};
use serde_json::{Map, Value, json};

use crate::project_extensions::{Installed, Usage, dependencies, providers};

/// One extension a project uses that is on this Mac.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locked {
    pub cloud_id: String,
    pub id: String,
    pub folder: PathBuf,
    /// The history that holds `tree`.
    pub key: String,
    /// The folder's files as recorded now. The lock may name another: one
    /// this Mac hasn't changed keeps what the last commit or pull said.
    pub tree: ObjectId,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtensionLock {
    /// The file: `{ "extensions": { "<cloudId>": … } }`.
    pub json: Value,
    pub entries: Vec<Locked>,
    /// What the project uses that isn't here and no earlier lock names.
    pub missing: Vec<String>,
}
impl ExtensionLock {
    /// For [`Registry::set_trees`], once this lock is committed or pulled.
    pub fn trees(&self) -> BTreeMap<String, String> {
        (self.entries.iter())
            .map(|entry| (entry.cloud_id.clone(), entry.tree.to_string()))
            .collect()
    }
}

/// What a project uses and where each could come from
/// ([`crate::project_extensions::Bundle::collect`]).
pub struct Used<'a> {
    pub items: BTreeSet<Usage>,
    pub installed: &'a BTreeMap<String, Installed>,
    pub owners: &'a BTreeMap<(String, String), String>,
    pub builtins: &'a BTreeSet<(String, String)>,
}

/// The lock of `project` as it is now, given the one of its newest commit
/// (`Null`: none). Blocking: holds the history lock while it reads.
pub fn lock(
    profile: &Path,
    project: &str,
    used: Used,
    before: &Value,
) -> pm_ext_history::Result<ExtensionLock> {
    lock_under(&History::new(profile).lock()?, profile, project, used, before)
}
/// [`lock`] for who holds the history lock already.
pub fn lock_under(
    held: &pm_ext_history::Lock,
    profile: &Path,
    project: &str,
    used: Used,
    before: &Value,
) -> pm_ext_history::Result<ExtensionLock> {
    let direct = providers(used.items, used.installed, used.owners, used.builtins);
    let needed = dependencies(direct.clone(), used.installed, used.builtins);
    let before = before["extensions"].as_object().cloned().unwrap_or_default();
    let history = History::new(profile);
    Registry::change(profile, held, |registry| {
        let mut lock = ExtensionLock::default();
        let mut entries = Map::new();
        let mut store = None;
        let away = registry.away(project);
        for id in needed.keys() {
            let provides: BTreeSet<&str> = (direct.get(id).into_iter().flatten())
                .map(|item| item.definition.as_str())
                .collect();
            let here = match used.installed.get(id).filter(|_| !away.contains(id)) {
                Some(found) => identify(registry, project, id, &found.directory)?,
                None => None,
            };
            let Some((cloud_id, key, base)) = here else {
                // Not on this Mac: what another said of it stays.
                let known: Vec<_> = before.iter().filter(|(_, e)| e["id"] == **id).collect();
                if known.is_empty() {
                    lock.missing.push(id.clone());
                }
                entries.extend(known.into_iter().map(|(id, e)| (id.clone(), e.clone())));
                continue;
            };
            let found = &used.installed[id];
            let tree = recorded(&history, &key, &found.directory)?;
            let unchanged = registry.trees(project).and_then(|trees| trees.get(&cloud_id))
                == Some(&tree.to_string());
            // What the project held says nothing of the library's, which it
            // loads instead.
            let own = registry.copy(project, &cloud_id).is_some();
            let earlier = before.get(&cloud_id).filter(|said| unchanged && (own || said["held"].is_null()));
            let mut entry = match earlier {
                Some(earlier) => earlier.clone(),
                None if cloud_id.starts_with(STORE) => {
                    let marker = found.store.as_ref().unwrap_or(&Value::Null);
                    let from = store.get_or_insert_with(|| provenance(profile));
                    let mut entry = json!({
                        "id": id,
                        "version": found.manifest.as_ref().map(|m| &m["version"]),
                        "release": marker["releaseId"],
                        "publisher": from[id]["publisherHandle"],
                    });
                    // Unknown until its release has been fetched.
                    let releases = history.release_trees(&key)?;
                    if !releases.is_empty() && !releases.contains_key(&tree) {
                        entry["edited"] = true.into();
                    }
                    entry
                }
                None => json!({ "id": id, "tree": tree.to_string() }),
            };
            let entry_fields = entry.as_object_mut().ok_or_else(|| {
                pm_ext_history::Error("The project’s list of extensions is damaged.".into())
            })?;
            for (name, value) in [
                ("provides", (!provides.is_empty()).then(|| json!(provides))),
                ("held", base.map(|base| json!({ "base": base }))),
            ] {
                match value {
                    Some(value) => entry_fields.insert(name.into(), value),
                    None => entry_fields.remove(name),
                };
            }
            entries.insert(cloud_id.clone(), entry);
            lock.entries.push(Locked {
                cloud_id,
                id: id.clone(),
                folder: found.directory.clone(),
                key,
                tree,
            });
        }
        // What a shared project loads only grows until the next pull: an
        // Undo may bring back what an edit stopped using.
        if let Some(uses) = registry.uses(project) {
            let mut uses = uses.clone();
            uses.extend(entries.iter().filter_map(|(cloud_id, entry)| {
                Some((cloud_id.clone(), entry["id"].as_str()?.to_owned()))
            }));
            registry.set_uses(project, uses)?;
        }
        lock.json = json!({ "extensions": entries });
        Ok(lock)
    })
}

/// Where this Mac's Store installs came from.
fn provenance(profile: &Path) -> Value {
    std::fs::read(profile.join("extensions-provenance.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// The cloud id of the extension in `folder`, its history, and the version
/// it is held from if this project holds a copy.
fn identify(
    registry: &mut Registry,
    project: &str,
    id: &str,
    folder: &Path,
) -> pm_ext_history::Result<Option<(String, String, Option<String>)>> {
    let library = registry.library_roots();
    if library.iter().any(|root| folder.starts_with(root)) {
        registry.record(folder)?;
    }
    if let Some(found) = registry.find(folder) {
        let held = matches!(found.place, Place::Project { .. })
            .then(|| registry.copy(project, &found.cloud_id)?.held.clone())
            .flatten();
        let cloud_id = match found.place {
            Place::Library => registry.called_in(project, found.cloud_id),
            _ => found.cloud_id,
        };
        return Ok(Some((cloud_id, found.key, held)));
    }
    if library.iter().any(|root| folder.starts_with(root)) {
        return Ok(None);
    }
    // It came inside the project's file.
    let cloud_id = registry.record_brought(project, id)?;
    let key = format!("{cloud_id}~{id}");
    Ok(Some((cloud_id, key, None)))
}

/// Records `folder` in history `key` and returns its files' tree. A folder
/// untouched since it was last recorded isn't read again.
fn recorded(history: &History, key: &str, folder: &Path) -> pm_ext_history::Result<ObjectId> {
    static SEEN: Mutex<BTreeMap<PathBuf, (u64, ObjectId)>> = Mutex::new(BTreeMap::new());
    let seen = || SEEN.lock().unwrap_or_else(|e| e.into_inner());
    // Taken before the files are read, so a save meanwhile is noticed.
    let stamp = pm_ext_history::stamp(folder);
    let earlier = seen().get(folder).filter(|(at, _)| *at == stamp).map(|(_, tree)| *tree);
    if let Some(tree) = earlier
        && history.head(key)?.is_some_and(|head| head.tree == tree)
    {
        return Ok(tree);
    }
    let tree = history.record_folder(key, folder)?;
    seen().insert(folder.to_owned(), (stamp, tree));
    Ok(tree)
}

#[cfg(test)]
mod tests;
