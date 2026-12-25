//! The small copies of a shared project's footage: what the others play while
//! the whole file is on its way to them, or stays on a drive. Each is a file
//! of its own that a version names beside the original.
use crate::{ProjectHistory, Result, storage, write_whole};
use pm_model::{Value, shared_tree::{self, Facts, Media}};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmallCopy {
    pub sha256: String,
    pub length: u64,
    pub path: PathBuf,
}

/// What a small copy is known by here: the hash of its original, for a
/// sequence that of its frames together.
pub fn known_as(media: &Media) -> String {
    match media {
        Media::Bytes { sha256, .. } => sha256.clone(),
        Media::Sequence(sequence) => {
            let mut all = Sha256::new();
            all.update(format!("{:?}", sequence.rate));
            for (number, sha256, _) in &sequence.frames {
                all.update(format!("{number} {sha256}\n"));
            }
            format!("{:x}", all.finalize())
        }
    }
}

impl ProjectHistory {
    /// By [`known_as`]. `None` for footage that gets none; one that is its own
    /// says nowhere where it is.
    pub fn small_copies(&self) -> BTreeMap<String, Option<SmallCopy>> {
        let bytes = std::fs::read(self.dir().join("small.json")).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    /// Notes that `path` is the small copy of `of`, kept from now on until a
    /// push has sent it; or that there is none to be had. The project's next
    /// version names it.
    pub fn note_small(&self, of: &str, path: Option<&Path>) -> Result<()> {
        let _saving = self.pending_media().saving()?;
        let copy = match path {
            Some(path) => {
                let pinned = self.pending_media().pin_new(&[path.to_owned()])?;
                let (sha256, length) = (pinned.into_iter().flatten().next())
                    .ok_or_else(|| storage("a small copy for a project nobody shares"))?;
                Some(SmallCopy { sha256, length, path: path.to_owned() })
            }
            None => None,
        };
        self.note_copy(of, copy)
    }
    /// Notes that the file `of`, `length` long, is as small as its copy would
    /// be: the project's next version names it as its own.
    pub fn note_small_itself(&self, of: &str, length: u64) -> Result<()> {
        let _saving = self.pending_media().saving()?;
        self.note_copy(of, Some(SmallCopy { sha256: of.to_owned(), length, path: PathBuf::new() }))
    }
    fn note_copy(&self, of: &str, copy: Option<SmallCopy>) -> Result<()> {
        let mut all = self.small_copies();
        all.insert(of.to_owned(), copy);
        write_whole(
            &self.dir().join("small.json"),
            &serde_json::to_vec(&all).map_err(storage)?,
        )
    }
    /// The small copies made for footage of the newest version that it doesn't
    /// name yet.
    pub(crate) fn small_to_name(&self) -> Result<Vec<String>> {
        let all = self.small_copies();
        let Some(head) = self.head()?.filter(|_| !all.is_empty()) else {
            return Ok(vec![]);
        };
        let files = self.files(head)?;
        let named = shared_tree::proxies(&files).map_err(storage)?;
        let footage = shared_tree::media(&files).map_err(storage)?.into_iter();
        let copy = |(id, media)| {
            let copy = all.get(&known_as(&media))?.as_ref()?;
            let named = named.get(&id).is_some_and(|(sha256, _)| *sha256 == copy.sha256);
            (!named).then(|| copy.sha256.clone())
        };
        Ok(footage.filter_map(copy).collect())
    }
}

/// Says in `facts` which small copy each asset of `project` has.
pub(crate) fn name(history: &ProjectHistory, project: &Value, facts: &mut Facts) {
    let all = history.small_copies();
    if all.is_empty() {
        return;
    }
    let assets = project.get("assets").and_then(Value::as_object);
    for id in assets.into_iter().flat_map(|assets| assets.keys()).filter_map(|id| id.as_str()) {
        let version = || {
            let version = shared_tree::version_of(project, id)?;
            let record = project.get("nativeMediaVersions")?.get("originals")?.get(version)?;
            Some(record.get("sha256")?.as_str()?.to_owned())
        };
        let of = facts.assets.get(id).map(known_as).or_else(version);
        if let Some(Some(copy)) = of.and_then(|of| all.get(&of)) {
            facts.proxies.insert(id.to_owned(), (copy.sha256.clone(), copy.length));
        }
    }
}
