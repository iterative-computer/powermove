//! Whether an extension's files may run on this Mac, and how. Every way of
//! starting one asks here ([`Origin::may_run`]), with the exact bytes that
//! are about to run and where they came from: two places that each decide for
//! themselves sooner or later disagree, and then someone else's code runs as
//! this person's.
use crate::{
    History, ObjectId, Result, ancestors, head_id, key, read_folder, ref_id,
    registry::{self, Blocks, Place, Registry, tree_of},
    version,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt, fs,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

/// How files may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    /// As this person's own: with full access.
    Freely,
    /// Only in the sandbox, with what the person allowed the Store release.
    AsStore,
    /// Only in the sandbox, with nothing allowed: they may hold a guest's
    /// change no member has accepted.
    Unaccepted,
}
/// Why files may not run at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Blocked,
    /// This Mac's record of what came from others can't be read.
    Unknown,
    /// They are no longer what was asked about. Asking again answers.
    Changed,
}
impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blocked => "An owner of its workspace blocked this version. Update the extension to use it again.",
            Self::Unknown => "Powermove can’t read what it knows of shared extensions, so this one stays off.",
            Self::Changed => "It changed while it was being read. Try again.",
        })
    }
}

/// Where the files of one extension folder came from, as this Mac's record
/// has it. Take it **before** reading the files: [`Origin::may_run`] looks
/// again afterwards, so an answer is never about other files than those.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// The extension's folder on this Mac.
    folder: PathBuf,
    /// The files to run, when they are a draft of that folder's.
    draft: Option<PathBuf>,
    /// They were made from files nobody had accepted then.
    unaccepted: bool,
    now: Now,
}
/// What decides, at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Now {
    /// The folder itself: a swap puts another in its place.
    inode: Option<(u64, u64)>,
    marker: Option<Vec<u8>>,
    known: Known,
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Known {
    /// Nobody else's.
    Own,
    Shared {
        key: String,
        blocks: Vec<(String, Blocks)>,
        copy: Option<registry::Copy>,
    },
    Unreadable,
}

impl Origin {
    /// Of the extension in `folder`, wherever that is.
    pub fn of(folder: &Path) -> Self {
        Self::known(folder, profile_of(folder).map(Registry::read).and_then(Result::ok).as_ref())
    }
    /// The same, by what its profile's registry said a moment ago (`None`:
    /// it couldn't be read).
    pub fn known(folder: &Path, registry: Option<&Registry>) -> Self {
        Self {
            folder: folder.to_owned(),
            draft: None,
            unaccepted: false,
            now: Now::of(folder, registry),
        }
    }
    /// `files` were made from this folder's: whatever holds for those holds
    /// for them. `unaccepted`: also when they are of a version from before
    /// the one that is there.
    pub fn drafted(mut self, files: &Path, unaccepted: bool) -> Self {
        self.draft = Some(files.to_owned());
        self.unaccepted = unaccepted;
        self
    }
    /// The folder the files to run are read from.
    pub fn files(&self) -> &Path {
        self.draft.as_deref().unwrap_or(&self.folder)
    }
    /// Whether the folder is a project's own copy that nobody accepted.
    fn is_unaccepted(&self) -> bool {
        matches!(&self.now.known, Known::Shared { copy: Some(copy), .. } if !copy.trusted)
    }
    /// The one answer to whether these files may run, and how. `about_to_run`
    /// is every file read from [`Origin::files`] that any of it can come
    /// from, by its path there.
    pub fn may_run<'a>(
        &self,
        about_to_run: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> std::result::Result<Runs, Refused> {
        let marker = match &self.draft {
            Some(draft) => fs::read(draft.join(crate::STORE_MARKER)).ok(),
            None => self.now.marker.clone(),
        };
        let mut runs = match (&self.now.known, marker) {
            _ if self.unaccepted || self.is_unaccepted() => Runs::Unaccepted,
            (_, Some(_)) => Runs::AsStore,
            _ => Runs::Freely,
        };
        match &self.now.known {
            Known::Own => {}
            Known::Unreadable => return Err(Refused::Unknown),
            Known::Shared { key, blocks, copy } => {
                let doubted = copy.as_ref().filter(|copy| !copy.unaccepted.is_empty());
                if !blocks.is_empty() || (doubted.is_some() && runs == Runs::Freely) {
                    let tree = self.tree(about_to_run)?;
                    let history = History::new(self.profile().ok_or(Refused::Unknown)?);
                    for (workspace, blocks) in blocks {
                        let from = history.made_from(key, tree, blocks, Some(workspace));
                        if from.map_err(|_| Refused::Unknown)? {
                            return Err(Refused::Blocked);
                        }
                    }
                    if let Some(copy) = doubted.filter(|_| runs == Runs::Freely)
                        && history.unaccepted(key, tree, copy).map_err(|_| Refused::Unknown)?
                    {
                        runs = Runs::Unaccepted;
                    }
                }
            }
        }
        // Other files may have come in since, and this be about those.
        if Self::of(&self.folder).now != self.now {
            return Err(Refused::Changed);
        }
        Ok(runs)
    }
    /// The tree of the files, which must be the ones about to run.
    fn tree<'a>(
        &self,
        about_to_run: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> std::result::Result<ObjectId, Refused> {
        let files = read_folder(self.files()).map_err(|_| Refused::Unknown)?;
        for (path, data) in about_to_run {
            let same = match files.get(path) {
                Some(file) => file.data == data,
                // No version holds it, so it came from nobody else.
                None => fs::read(self.files().join(path)).is_ok_and(|now| now == data),
            };
            if !same {
                return Err(Refused::Changed);
            }
        }
        tree_of(&files).map_err(|_| Refused::Unknown)
    }
    fn profile(&self) -> Option<&Path> {
        profile_of(&self.folder)
    }
}
impl Now {
    fn of(folder: &Path, registry: Option<&Registry>) -> Self {
        let inode = fs::metadata(folder).ok().map(|meta| (meta.dev(), meta.ino()));
        Self {
            inode,
            marker: fs::read(folder.join(crate::STORE_MARKER)).ok(),
            known: Known::of(folder, registry),
        }
    }
}
impl Known {
    fn of(folder: &Path, registry: Option<&Registry>) -> Self {
        let (Some(profile), Some(id)) = (profile_of(folder), folder.file_name()) else {
            return Self::Own;
        };
        let place = registry::outside(folder).map(|(place, _)| place);
        let Some(registry) = registry else {
            let key = key(folder, &id.to_string_lossy());
            return match place {
                // Never on a workspace's line, so nobody else's.
                None if History::new(profile).on_no_line(&key) => Self::Own,
                _ => Self::Unreadable,
            };
        };
        let found = registry.find(folder);
        let copy = match (&place, &found) {
            (Some(Place::Project { project }), Some(found)) => {
                // Files nothing is known of are nobody's to trust.
                Some(registry.copy(project, &found.cloud_id).cloned().unwrap_or_default())
            }
            _ => None,
        };
        match found {
            Some(found) => Self::Shared {
                blocks: registry.blocks(&found),
                key: found.key,
                copy,
            },
            None if place.is_some() => Self::Unreadable,
            None => Self::Own,
        }
    }
}
/// The profile whose Library, shelf or project folder `folder` is in.
fn profile_of(folder: &Path) -> Option<&Path> {
    if registry::outside(folder).is_some() {
        return folder.ancestors().nth(4);
    }
    let root = folder.parent()?;
    let library = registry::LIBRARY.iter().any(|name| root.file_name().is_some_and(|n| n == *name));
    library.then(|| root.parent()).flatten()
}

impl History {
    /// Whether `tree`, in the history `key` of a project's own `copy`, is a
    /// version nobody accepted or was made from one.
    pub fn unaccepted(&self, key: &str, tree: ObjectId, copy: &registry::Copy) -> Result<bool> {
        let blocks = Blocks {
            versions: copy.unaccepted.clone(),
            cleared: copy.accepted.clone(),
        };
        Ok(!blocks.versions.is_empty() && self.made_from(key, tree, &blocks, None)?)
    }
    /// Whether `tree` is one of `blocks`'s blocked versions or was made from
    /// one: back through this Mac's versions from those with these files,
    /// the first that was cleared, or that the cloud has and nobody blocked
    /// (it judged that one), lets it run. Files no version holds yet were
    /// made from the newest, and those put back when they first were. One of
    /// several versions behind a merge is enough; one version with these
    /// files made without any is, too.
    fn made_from(
        &self,
        key: &str,
        tree: ObjectId,
        blocks: &Blocks,
        workspace: Option<&str>,
    ) -> Result<bool> {
        let is = |of: &BTreeSet<String>, tree: ObjectId| of.contains(&tree.to_string());
        if is(&blocks.cleared, tree) || is(&blocks.versions, tree) {
            return Ok(!is(&blocks.cleared, tree));
        }
        let Some(repo) = self.open(key)? else {
            return Ok(false);
        };
        let mut clouds = HashSet::new();
        for line in workspace.into_iter().flat_map(|workspace| [workspace, crate::HELD]) {
            if let Some(newest) = ref_id(&repo, &crate::lines::seen(line)?)? {
                for id in ancestors(&repo, [newest])? {
                    clouds.insert(version(&repo, id)?.tree);
                }
            }
        }
        if clouds.contains(&tree) {
            return Ok(false);
        }
        let head = head_id(&repo)?;
        let mut trees = HashMap::new();
        for id in ancestors(&repo, head)? {
            trees.insert(id, version(&repo, id)?.tree);
        }
        let mut starts: Vec<_> =
            trees.iter().filter(|(_, has)| **has == tree).map(|(id, _)| *id).collect();
        if starts.is_empty() {
            starts.extend(head);
        }
        let mut first = vec![];
        for start in &starts {
            let before = ancestors(&repo, crate::parents(&repo, *start)?)?;
            if !starts.iter().any(|other| before.contains(other)) {
                first.push(*start);
            }
        }
        for start in &first {
            let (mut next, mut seen, mut blocked) = (vec![*start], HashSet::new(), false);
            while let Some(id) = next.pop().filter(|_| !blocked) {
                let at = trees[&id];
                if !seen.insert(id) || is(&blocks.cleared, at) {
                    continue;
                }
                if is(&blocks.versions, at) {
                    blocked = true;
                } else if !clouds.contains(&at) {
                    next.extend(crate::parents(&repo, id)?);
                }
            }
            if !blocked {
                return Ok(false);
            }
        }
        Ok(!first.is_empty())
    }
    /// Whether no workspace's line was ever in history `key`.
    fn on_no_line(&self, key: &str) -> bool {
        match self.open(key) {
            Ok(None) => true,
            Ok(Some(repo)) => repo
                .references()
                .ok()
                .and_then(|all| Some(all.prefixed(crate::lines::LINES).ok()?.next().is_none()))
                .unwrap_or(false),
            Err(_) => false,
        }
    }
}
impl Registry {
    /// Whether the files in `folder` are a version that was blocked, or were
    /// made from one. What can't be told counts as blocked.
    pub fn is_blocked(&self, folder: &Path) -> bool {
        folder.is_dir()
            && matches!(Origin::of(folder).may_run([]), Err(Refused::Blocked | Refused::Unknown))
    }
    /// The same of version `tree` of the extension whose folder is, or would
    /// be, `folder`.
    pub fn is_version_blocked(&self, folder: &Path, tree: ObjectId) -> bool {
        let (Some(found), Some(profile)) = (self.find(folder), profile_of(folder)) else {
            return true;
        };
        let history = History::new(profile);
        (self.blocks(&found).iter()).any(|(workspace, blocks)| {
            history.made_from(&found.key, tree, blocks, Some(workspace)).unwrap_or(true)
        })
    }
}

#[cfg(test)]
#[path = "origin_tests.rs"]
mod tests;
