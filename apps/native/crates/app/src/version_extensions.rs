//! The extensions a version of the project is drawn with: those it holds, not
//! those this Mac has loaded. One that isn't what is loaded starts from its
//! files in the extension's history, apart from the open project and in the
//! sandbox with nothing allowed, whoever made it: only what it registers
//! comes out.
use crate::mcp_services::Resources;
use pm_ext_history::{
    History, ObjectId,
    origin::Runs,
    registry::{PROJECT, Registry, STORE},
};
use pm_protocol::definitions::DefinitionSnapshot;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// An extension at another version than the loaded one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Other {
    id: String,
    tree: ObjectId,
    /// What the project uses of it.
    provides: BTreeSet<String>,
    /// The history that has its files; `None` where they aren't on this Mac,
    /// or mustn't run here.
    key: Option<String>,
}
/// What each extension that was started registers, by its files; `None` for
/// one that didn't start.
#[derive(Default)]
pub(crate) struct Started(Mutex<BTreeMap<ObjectId, Option<Arc<Vec<DefinitionSnapshot>>>>>);

/// Those of `list`, what a version of `project` says it uses, that aren't what
/// is loaded. `newest`: the version is what a branch has now, and uses its
/// library's newest of each it doesn't hold.
pub(crate) fn others(profile: &Path, project: &str, list: &Value, newest: bool) -> Vec<Other> {
    let Some(entries) = list["extensions"].as_object().filter(|entries| !entries.is_empty()) else {
        return vec![];
    };
    // Unreadable, nothing is known of what may run.
    let Ok(registry) = Registry::read(profile) else {
        return vec![];
    };
    let (history, loaded) = (History::new(profile), registry.outside(project));
    let other = |(cloud_id, said): (&String, &Value)| {
        if cloud_id.starts_with(STORE) || (newest && said["held"].is_null()) {
            return None;
        }
        let id = said["id"].as_str().filter(|id| pm_ext_history::extension_id(id))?;
        let tree = ObjectId::from_hex(said["tree"].as_str()?.as_bytes()).ok()?;
        let library = registry.library_folder(registry.workspace(project), cloud_id);
        let copy = profile.join(PROJECT).join(project).join(cloud_id).join(id);
        let outside = loaded.iter().find(|found| found.cloud_id == *cloud_id);
        let place = |folder: PathBuf| (pm_ext_history::key(&folder, id), folder);
        // The first that is there is what loads; one that came inside the
        // project's file has no folder.
        let folders = outside.map(|found| found.folder.clone()).into_iter().chain(library);
        let mut places: Vec<_> = folders.map(place).chain([(format!("{cloud_id}~{id}"), copy.clone())]).collect();
        let is = places.iter().find_map(|(key, _)| history.head(key).ok()?);
        if is.is_some_and(|is| is.tree == tree) {
            return None;
        }
        // What only another branch holds.
        places.push(place(copy));
        let here = |key: &str| history.lacks(key, &[tree]).is_ok_and(|lacks| lacks.is_empty());
        let key = places.into_iter().find(|(key, folder)| here(key) && !registry.is_version_blocked(folder, tree));
        let provides = said["provides"].as_array().into_iter().flatten();
        let provides = provides.filter_map(|one| Some(one.as_str()?.to_owned())).collect();
        Some(Other { id: id.to_owned(), tree, provides, key: key.map(|(key, _)| key) })
    };
    entries.iter().filter_map(other).collect()
}

impl Other {
    /// Its name and version, and whether that can be drawn.
    pub(crate) fn says(&self) -> String {
        format!("{} {} {}", self.id, self.tree, self.key.is_some())
    }
    fn starts(&self, profile: &Path) -> Option<Vec<DefinitionSnapshot>> {
        let folder = tempfile::tempdir().ok()?;
        History::new(profile).write_tree(self.key.as_ref()?, self.tree, folder.path()).ok()?;
        let started = crate::extension_authoring::started_confined(&self.id, folder.path(), Runs::Unaccepted);
        started.inspect_err(|why| eprintln!("[versions] {} as it was: {why}", self.id)).ok()
    }
}
impl Started {
    /// `loaded` with `others` in the place of what they are versions of, and
    /// the ids of those that aren't there as the version has them.
    pub(crate) fn put(&self, profile: &Path, loaded: Resources, others: &[Other]) -> (Resources, Vec<String>) {
        if others.is_empty() {
            return (loaded, vec![]);
        }
        let (mut now, mut not) = ((*loaded).clone(), vec![]);
        for other in others {
            let known = self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&other.tree).cloned();
            let found = match (known, &other.key) {
                (_, None) => None,
                (Some(known), _) => known,
                (None, Some(_)) => {
                    let found = other.starts(profile).map(Arc::new);
                    self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(other.tree, found.clone());
                    found
                }
            };
            let Some(found) = found else {
                not.push(other.id.clone());
                continue;
            };
            now.definitions.retain(|one| {
                !other.provides.contains(one.id.as_str())
                    && found.iter().all(|new| (new.kind, &new.id) != (one.kind, &one.id))
            });
            now.definitions.extend(found.iter().cloned());
        }
        (Arc::new(now), not)
    }
}
