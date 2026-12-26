//! `extensions.lock` as a push and a pull read it: which extensions a
//! version of the project uses, and which of them it holds a version of its
//! own of. Never merged as text.
use super::media::fonts;
use crate::{
    Error, Result,
    wire::{ExtensionCloudId, ExtensionId, Sha1, sync::Refs},
};
use pm_model::{
    json::{parse_bytes, to_canonical_string},
    shared_tree::Files,
};
use pm_text::project_fonts;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const EXTENSIONS: &str = "extensions.lock";
pub const FONTS: &str = "fonts.lock";

/// The version a project keeps in place of its library's, and the line's
/// commit it was made from (`None`: never on the line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    pub base: Option<Sha1>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: ExtensionId,
    pub tree: Sha1,
    pub hold: Option<Hold>,
    pub provides: BTreeSet<String>,
    /// All it says, with what a newer app wrote.
    said: Map<String, Value>,
}
/// A Store extension the project needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FromStore {
    pub repo: String,
    pub id: String,
    pub version: Option<String>,
    pub publisher: Option<String>,
    pub release: Option<String>,
    /// It was edited on the Mac that saved this: this one gets the Store's.
    pub edited: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lock {
    pub entries: BTreeMap<ExtensionCloudId, Entry>,
    /// By `store:<repoId>`, as written.
    store: BTreeMap<String, Value>,
}

impl Lock {
    /// The lock in a version's files; one without any uses none.
    pub fn read(bytes: Option<&[u8]>) -> Result<Self> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        Self::of(&serde_json::from_slice(bytes).map_err(|_| damaged())?)
    }
    pub fn of(lock: &Value) -> Result<Self> {
        let mut out = Self::default();
        for (cloud_id, said) in lock["extensions"].as_object().into_iter().flatten() {
            if cloud_id.starts_with("store:") {
                out.store.insert(cloud_id.clone(), said.clone());
                continue;
            }
            let cloud_id = ExtensionCloudId::new(cloud_id).ok_or_else(damaged)?;
            out.entries.insert(cloud_id, Entry::of(said).ok_or_else(damaged)?);
        }
        Ok(out)
    }
    pub fn value(&self) -> Value {
        let mut all: Map<String, Value> = (self.store.iter())
            .map(|(id, said)| (id.clone(), said.clone()))
            .collect();
        for (cloud_id, entry) in &self.entries {
            all.insert(cloud_id.to_string(), Value::Object(entry.said.clone()));
        }
        json!({ "extensions": all })
    }
    pub fn bytes(&self) -> Vec<u8> {
        canonical(&self.value())
    }
    pub fn store(&self) -> Vec<FromStore> {
        let text = |v: &Value| v.as_str().map(crate::wire::shown);
        (self.store.iter())
            .filter_map(|(repo, said)| {
                Some(FromStore {
                    repo: repo.strip_prefix("store:")?.to_owned(),
                    id: text(&said["id"])?,
                    version: text(&said["version"]),
                    publisher: text(&said["publisher"]),
                    release: text(&said["release"]),
                    edited: said["edited"] == true,
                })
            })
            .collect()
    }
    /// What a guest's push may say: the version they were given, or that the
    /// project holds what they changed or brought.
    pub fn hold_what_a_guest_changed(&mut self, refs: &Refs) {
        for (cloud_id, entry) in &mut self.entries {
            let line = refs.extensions.iter().find(|line| line.id == *cloud_id);
            match line {
                _ if entry.hold.is_some() => {}
                Some(line) if line.tree == entry.tree => {}
                line => entry.set_hold(Some(Hold {
                    base: line.map(|line| line.commit),
                })),
            }
        }
    }

    /// Ours and theirs, given the last one both had: what each extension's
    /// entry is before its files are merged. One somebody stopped using is
    /// gone unless the other side changed it since; held by either side is
    /// held; the Store's newer version is the one a side moved to.
    pub fn merge(base: &Self, ours: &Self, theirs: &Self) -> Self {
        let mut out = Self {
            store: pick(&base.store, &ours.store, &theirs.store, |_, theirs| theirs.clone()),
            entries: pick(&base.entries, &ours.entries, &theirs.entries, |ours, theirs| {
                let mut both = theirs.clone();
                if both.hold.is_none() && ours.hold.is_some() {
                    both = ours.clone();
                }
                both.provide(ours.provides.union(&theirs.provides).cloned().collect());
                both
            }),
        };
        // The same extension under one id only: two people can have brought
        // it at once, and the project loads theirs.
        let mut seen = BTreeMap::new();
        for (cloud_id, entry) in &out.entries {
            let known = theirs.entries.contains_key(cloud_id);
            let first = seen.entry(entry.id.clone()).or_insert((cloud_id.clone(), known));
            if known && !first.1 {
                *first = (cloud_id.clone(), known);
            }
        }
        out.entries.retain(|cloud_id, entry| seen[&entry.id].0 == *cloud_id);
        out
    }
}
/// What a project's lists of extensions and fonts come to as `theirs` is
/// brought into `ours`, to be shown before anything is asked or done: theirs
/// where both sides hold another version, ours where both chose another font.
/// An extension nobody holds is the workspace's newest on either side.
pub fn lists_together([was, ours, theirs]: [&Files; 3]) -> Result<Files> {
    let mut out = Files::new();
    let anywhere = |list: &str| [was, ours, theirs].iter().any(|files| files.contains_key(list));
    if anywhere(EXTENSIONS) {
        let read = |files: &Files| Lock::read(files.get(EXTENSIONS).map(Vec::as_slice));
        let ours = read(ours)?;
        let mut both = Lock::merge(&read(was)?, &ours, &read(theirs)?);
        for (cloud_id, entry) in both.entries.iter_mut().filter(|(_, entry)| entry.hold.is_none()) {
            if let Some(ours) = ours.entries.get(cloud_id).filter(|ours| ours.hold.is_none()) {
                entry.set_tree(ours.tree);
            }
        }
        out.insert(EXTENSIONS.into(), both.bytes());
    }
    if anywhere(FONTS) {
        let (both, _) = project_fonts::merge(&fonts(was)?, &fonts(ours)?, &fonts(theirs)?);
        out.insert(FONTS.into(), canonical(&both.to_value()));
    }
    Ok(out)
}
/// Three sides of a list by key: a side that changed an entry wins over one
/// that didn't, `both` settles the rest.
fn pick<K: Ord + Clone, V: PartialEq + Clone>(
    base: &BTreeMap<K, V>,
    ours: &BTreeMap<K, V>,
    theirs: &BTreeMap<K, V>,
    both: impl Fn(&V, &V) -> V,
) -> BTreeMap<K, V> {
    let keys: BTreeSet<&K> = ours.keys().chain(theirs.keys()).collect();
    (keys.into_iter())
        .filter_map(|key| {
            let (was, ours, theirs) = (base.get(key), ours.get(key), theirs.get(key));
            let now = match (ours, theirs) {
                (ours, theirs) if ours == theirs || theirs == was => ours.cloned(),
                (ours, theirs) if ours == was => theirs.cloned(),
                (Some(ours), Some(theirs)) => Some(both(ours, theirs)),
                (ours, theirs) => ours.or(theirs).cloned(),
            };
            Some((key.clone(), now?))
        })
        .collect()
}
impl Entry {
    pub fn new(id: ExtensionId, tree: Sha1) -> Self {
        let mut new = Self { id, tree, hold: None, provides: BTreeSet::new(), said: Map::new() };
        new.said.insert("id".into(), json!(new.id));
        new.set_tree(tree);
        new
    }
    fn of(said: &Value) -> Option<Self> {
        let sha = |v: &Value| serde_json::from_value::<Sha1>(v.clone()).ok();
        let hold = match said.get("held") {
            None | Some(Value::Null) => None,
            Some(held) => Some(Hold {
                base: match held.get("base") {
                    None | Some(Value::Null) => None,
                    Some(base) => Some(sha(base)?),
                },
            }),
        };
        let provides = said["provides"].as_array().into_iter().flatten();
        Some(Self {
            id: ExtensionId::new(said["id"].as_str()?)?,
            tree: sha(&said["tree"])?,
            hold,
            provides: provides.filter_map(|v| Some(v.as_str()?.to_owned())).collect(),
            said: said.as_object()?.clone(),
        })
    }
    pub fn set_tree(&mut self, tree: Sha1) {
        self.tree = tree;
        self.said.insert("tree".into(), json!(tree));
    }
    pub fn set_hold(&mut self, hold: Option<Hold>) {
        self.hold = hold;
        match hold {
            Some(hold) => self.said.insert("held".into(), json!({ "base": hold.base })),
            None => self.said.remove("held"),
        };
    }
    fn provide(&mut self, provides: BTreeSet<String>) {
        if !provides.is_empty() {
            self.said.insert("provides".into(), json!(provides));
        }
        self.provides = provides;
    }
}
fn damaged() -> Error {
    Error::Here("The project’s list of extensions can’t be read.".into())
}
/// One line of canonical JSON, as every other file of a shared project.
pub(crate) fn canonical(value: &Value) -> Vec<u8> {
    let value = parse_bytes(value.to_string().as_bytes()).expect("JSON just written");
    let mut text = to_canonical_string(&value);
    text.push('\n');
    text.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOW: &str = "ext_0b7d9ad2-58a5-4b9c-8f1a-000000000001";
    const RIG: &str = "ext_0b7d9ad2-58a5-4b9c-8f1a-000000000002";
    fn tree(n: u8) -> String {
        format!("{n:040x}")
    }
    fn lock(entries: Value) -> Lock {
        Lock::of(&json!({ "extensions": entries })).unwrap()
    }
    #[test]
    fn each_side_keeps_what_it_changed() {
        let base = lock(json!({ GLOW: { "id": "glow", "tree": tree(1) }, RIG: { "id": "rig", "tree": tree(1) } }));
        let ours = lock(json!({ GLOW: { "id": "glow", "tree": tree(2), "provides": ["a"] } }));
        let held = json!({ "id": "glow", "tree": tree(3), "held": { "base": null }, "provides": ["b"], "new": 1 });
        let theirs = lock(json!({ GLOW: held, RIG: { "id": "rig", "tree": tree(1) }, "store:r1": { "id": "blur", "version": "2.0.0" } }));
        let merged = Lock::merge(&base, &ours, &theirs);
        // Ours stopped using Rig, which nobody changed; Glow is held.
        assert_eq!(merged.entries.len(), 1);
        let glow = merged.entries.values().next().unwrap();
        assert_eq!(glow.hold, Some(Hold { base: None }));
        assert_eq!(glow.provides.len(), 2);
        assert_eq!(glow.said["new"], 1);
        assert_eq!(merged.store()[0].repo, "r1");
        // The same both ways, but for the files, which are merged apart.
        let other = Lock::merge(&base, &theirs, &ours);
        assert_eq!(other.entries.keys().collect::<Vec<_>>(), merged.entries.keys().collect::<Vec<_>>());
        assert!(other.entries.values().all(|entry| entry.hold.is_some()));
        assert_eq!(Lock::read(Some(&merged.bytes())).unwrap(), merged);
    }
    #[test]
    fn one_extension_brought_twice_is_the_one_they_had_first() {
        let ours = lock(json!({ GLOW: { "id": "glow", "tree": tree(1) } }));
        let theirs = lock(json!({ RIG: { "id": "glow", "tree": tree(2) } }));
        let merged = Lock::merge(&Lock::default(), &ours, &theirs);
        assert_eq!(merged.entries.keys().map(|id| id.as_str()).collect::<Vec<_>>(), [RIG]);
    }
    #[test]
    fn a_version_only_one_side_holds_is_what_comes_in() {
        let entry = |n, held: bool| {
            let mut said = json!({ "id": "glow", "tree": tree(n) });
            if held {
                said["held"] = json!({ "base": tree(1) });
            }
            Files::from([(EXTENSIONS.to_owned(), lock(json!({ GLOW: said })).bytes())])
        };
        let come = |was: &Files, ours: &Files, theirs: &Files| lists_together([was, ours, theirs]).unwrap();
        let was = entry(1, false);
        assert_eq!(come(&was, &was, &entry(2, true)), entry(2, true));
        assert_eq!(come(&was, &entry(3, true), &entry(2, true)), entry(2, true));
        assert_eq!(come(&was, &entry(2, true), &was), entry(2, true));
        assert_eq!(come(&entry(2, true), &entry(2, true), &was), was, "it was let go there");
        // The newest is the newest whichever branch was saved with it.
        assert_eq!(come(&was, &was, &entry(2, false)), was);
        assert_eq!(come(&Files::new(), &Files::new(), &Files::new()), Files::new());
    }
    #[test]
    fn a_lock_that_names_a_path_or_no_hash_is_refused() {
        for entry in [json!({ "id": "../x", "tree": tree(1) }), json!({ "id": "x", "tree": "main" })] {
            assert!(Lock::of(&json!({ "extensions": { GLOW: entry } })).is_err());
        }
        assert!(Lock::of(&json!({ "extensions": { "../../x": { "id": "x", "tree": tree(1) } } })).is_err());
    }
}
