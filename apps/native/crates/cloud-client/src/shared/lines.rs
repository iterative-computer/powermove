//! The extensions a project uses, between the folders here and the
//! workspace's lines. A version a project holds in place of its line's is on
//! no line of the workspace's; here it follows one called `HELD`, so that
//! what two people do to it merges as on any other.
use super::{
    Loaded, Link, Shared, Step, Take, Taken, Uses,
    ask::Extension,
    lock::{Hold, Lock},
};
use crate::{
    Cloud, Error, Objects, Result,
    transfer::{Transfer, fetch_objects},
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        sync::{HeldExtension, LineMove, Refs, Stamp, blocks},
    },
};
use pm_ext_history::{
    Author, Choices, Clash, History, LineChange, ObjectId,
    registry::{self, Place, Registry},
};
use pm_project_history::Unsent;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

/// What a push adds to one line.
pub(super) struct Outgoing {
    pub extension: Extension,
    pub key: String,
    pub moves: LineMove,
    /// Oldest first; the last is `moves.to`.
    pub commits: Vec<ObjectId>,
}

/// Whoever moved a ref, as a version here says it. Someone this account
/// isn't to know has no name.
pub(crate) fn author(by: &Stamp) -> Author {
    Author::person(Some(by.user.as_ref().map_or("A member", |who| &who.name)))
}

impl Shared<'_> {
    /// Remembers what the workspace blocked and cleared, for whatever loads
    /// extensions.
    pub(super) fn note_blocked(&self, link: &Link, refs: &Refs) -> Result<()> {
        let covers =
            (refs.extensions.iter().map(|x| &x.id)).chain(refs.held.iter().map(|x| &x.id));
        let blocked = blocks(covers, &refs.blocked, &refs.cleared);
        let workspace = link.workspace.as_str();
        if self.change_registry(|registry| Ok(registry.note_blocked(workspace, blocked)))? {
            // A version blocked just now stops, one let go of starts.
            self.mac.extensions_changed();
        }
        Ok(())
    }
    /// Marks the versions this project holds in place of a line's: a member's
    /// own copy for it, and whatever a guest changed or brought.
    pub(super) fn note_holds(
        &self,
        now: &mut Lock,
        before: &Lock,
        uses: &Uses,
        guest: bool,
        link: Option<&Link>,
    ) -> Result<()> {
        let (registry, history) = (self.registry()?, self.extensions());
        for (id, entry) in &mut now.entries {
            let Some(loaded) = uses.loaded.iter().find(|x| x.cloud_id == id.as_str()) else {
                // Not on this Mac: it stays as others said.
                continue;
            };
            let own = matches!(
                registry.find(&loaded.folder).map(|found| found.place),
                Some(Place::Project { .. })
            );
            if !own && !guest {
                entry.set_hold(None);
                continue;
            }
            let from = registry.copy(self.id(), id.as_str()).and_then(|copy| copy.held.as_deref());
            // A copy of what the library has is held, whichever version it is.
            let kept = own && (from.is_some() || self.in_library(&registry, id, &entry.id));
            if let Some(earlier) = before.entries.get(id)
                && (earlier.hold.is_some() || !kept && earlier.tree == entry.tree)
            {
                entry.set_hold(earlier.hold);
                continue;
            }
            let base = |commit: Option<ObjectId>| Some(Hold { base: commit.map(Sha1) });
            let hold = if let Some(from) = from.filter(|_| own) {
                base(ObjectId::from_hex(from.as_bytes()).ok())
            } else {
                // A guest's follows the workspace's line until they change it.
                let workspace = link.map_or("", |link| link.workspace.as_str());
                let line = if link.is_some() { history.line(&loaded.key, workspace)? } else { None };
                match line {
                    Some(_) if !kept && history.line_has(&loaded.key, workspace, entry.tree.0)? => None,
                    Some(line) => {
                        let head = history.head(&loaded.key)?.map(|head| head.id);
                        base(match head {
                            Some(head) => history.merge_base(&loaded.key, head, line)?,
                            None => None,
                        })
                    }
                    None => base(None),
                }
            };
            entry.set_hold(hold);
        }
        Ok(())
    }
    /// Brings what history `key` lacks of the workspace's line up to `commit`
    /// here. Nothing takes it in yet.
    pub(super) fn fetch_line(&self, link: &Link, key: &str, commit: ObjectId) -> Result<()> {
        let (whose, workspace) = ((&link.project).into(), link.workspace.as_str());
        fetch_line(self.cloud, whose, workspace, &self.extensions(), key, commit, self.transfer)
    }
    /// Brings a version held in this project here, as the newest of `line`.
    pub(super) fn fetch_held(
        &self,
        link: &Link,
        key: &str,
        line: &str,
        version: &HeldExtension,
    ) -> Result<()> {
        let (whose, base) = ((&link.project).into(), version.base.map(|base| base.0));
        fetch_tree(self.cloud, whose, &self.extensions(), key, line, version.tree.0, base, self.transfer)
    }
    /// Takes what is new on a line into `loaded`'s folder. The project's lock
    /// changes for it only if the folder has more than the line does.
    pub(super) fn take_line(
        &self,
        loaded: &Loaded,
        line: &str,
        newest: ObjectId,
        by: &Author,
        choices: &Choices,
    ) -> Step<Option<Vec<Clash>>> {
        self.take_line_over(loaded, line, None, newest, by, choices)
    }
    /// [`Self::take_line`], in place of `undone` ([`Take::undone`]).
    pub(super) fn take_line_over(
        &self,
        loaded: &Loaded,
        line: &str,
        undone: Option<ObjectId>,
        newest: ObjectId,
        by: &Author,
        choices: &Choices,
    ) -> Step<Option<Vec<Clash>>> {
        let root = loaded.folder.parent().unwrap_or(&loaded.folder);
        let taken = self.mac.take(&Take {
            root,
            id: &loaded.id,
            key: &loaded.key,
            line,
            undone,
            choices,
            by,
            message: "Pulled",
        });
        match taken.map_err(crate::Error::Here)? {
            Taken::Nothing => return Ok(None),
            Taken::Clashed(clashes) => return Ok(Some(clashes)),
            Taken::Taken => {}
        }
        let tree = self.extensions().head(&loaded.key)?.map(|head| head.tree);
        if tree == Some(newest) {
            self.settled(&loaded.cloud_id, Some(newest))?;
        }
        self.mac.extensions_changed();
        Ok(None)
    }
    /// The folder of `cloud_id` holds what everyone has: this Mac says
    /// nothing new of it. `None`: it holds something else.
    pub(super) fn settled(&self, cloud_id: &str, tree: Option<ObjectId>) -> Result<()> {
        self.change_registry(|registry| {
            let mut trees = registry.trees(self.id()).cloned().unwrap_or_default();
            match tree {
                Some(tree) => trees.insert(cloud_id.to_owned(), tree.to_string()),
                None => trees.remove(cloud_id),
            };
            registry.set_trees(self.id(), trees)
        })
    }

    /// What this push adds to the lines: every change of an extension's files
    /// across the versions it sends, ending with the folder's now. Only a
    /// member's, and only of extensions the project doesn't hold.
    pub(super) fn outgoing_lines(
        &self,
        workspace: &str,
        refs: &Refs,
        uses: &Uses,
        versions: &[(Unsent, Lock)],
    ) -> Result<Vec<Outgoing>> {
        let now = Lock::of(&uses.lock)?;
        let (history, mut out) = (self.extensions(), vec![]);
        if refs.role.is_guest() {
            return Ok(out);
        }
        for (id, entry) in now.entries.iter().filter(|(_, entry)| entry.hold.is_none()) {
            let Some(loaded) = uses.loaded.iter().find(|x| x.cloud_id == id.as_str()) else {
                continue;
            };
            let line = refs.extensions.iter().find(|line| line.id == *id);
            // One this project hasn't used yet isn't in its refs.
            let known = history.line(&loaded.key, workspace)?.map(Sha1);
            let from = line.map(|line| line.commit).or(known);
            let mut trees = match from {
                Some(_) => changes(id, versions, &self.locks_before(versions)?),
                // A new line has no past.
                None => vec![],
            };
            let there = line.is_some_and(|line| line.tree.0 == loaded.tree);
            if trees.last() != Some(&loaded.tree) && !(trees.is_empty() && there) {
                trees.push(loaded.tree);
            }
            if trees.is_empty() {
                continue;
            }
            let mut with = vec![];
            for tree in trees {
                with.push(LineChange {
                    tree,
                    merged: history.merged_by(&loaded.key, workspace, tree)?,
                });
            }
            let held = history.lock()?;
            let commits =
                history.line_commits(&held, &loaded.key, workspace, &loaded.folder, &with)?;
            let Some(&to) = commits.last() else {
                continue;
            };
            out.push(Outgoing {
                extension: Extension {
                    cloud_id: id.clone(),
                    id: entry.id.clone(),
                    tree: Sha1(loaded.tree),
                },
                key: loaded.key.clone(),
                moves: LineMove {
                    id: id.clone(),
                    extension_id: entry.id.clone(),
                    from,
                    to: Sha1(to),
                },
                commits,
            });
        }
        Ok(out)
    }
    /// The locks of the versions the first outgoing ones came after.
    fn locks_before(&self, versions: &[(Unsent, Lock)]) -> Result<BTreeMap<ObjectId, Lock>> {
        let ours: BTreeSet<_> = versions.iter().map(|(v, _)| v.version.id).collect();
        let before = versions.iter().flat_map(|(v, _)| &v.parents).filter(|id| !ours.contains(*id));
        before.map(|id| Ok((*id, self.lock_of(Some(*id))?))).collect()
    }
    /// Where what `workspace` calls `id` is on this Mac, or will be: the
    /// person's own folder of it, or the workspace's shelf. `None`: one of
    /// the person's own.
    pub(super) fn library(
        &self,
        workspace: Option<&Uuid>,
        id: &ExtensionCloudId,
        name: &ExtensionId,
    ) -> Result<Loaded> {
        self.library_in(&self.registry()?, workspace, id, name)
    }
    pub(super) fn library_in(
        &self,
        registry: &Registry,
        workspace: Option<&Uuid>,
        id: &ExtensionCloudId,
        name: &ExtensionId,
    ) -> Result<Loaded> {
        let workspace = workspace.map(Uuid::as_str);
        let folder = match (registry.library_folder(workspace, id.as_str()), workspace) {
            (Some(folder), _) => folder,
            (None, Some(workspace)) => registry.shelf(workspace, id.as_str(), name.as_str())?,
            (None, None) => {
                return Err(Error::Here("The library doesn’t have this extension.".into()));
            }
        };
        self.at(id, name, folder)
    }
    /// Where this project's own copy is, or will be.
    pub(super) fn own_copy(&self, id: &ExtensionCloudId, name: &ExtensionId) -> Result<Loaded> {
        let folder = self.profile.join(registry::PROJECT).join(self.id());
        self.at(id, name, folder.join(id.as_str()).join(name.as_str()))
    }
    pub(super) fn at(&self, id: &ExtensionCloudId, name: &ExtensionId, folder: PathBuf) -> Result<Loaded> {
        let key = pm_ext_history::key(&folder, name.as_str());
        let tree = match self.extensions().head(&key)? {
            Some(head) => head.tree,
            None => pm_ext_history::no_files(),
        };
        Ok(Loaded {
            cloud_id: id.to_string(),
            id: name.to_string(),
            folder,
            key,
            tree,
        })
    }
    /// The extension folder and history a cloud id has here, whether the
    /// project loads it now or not.
    pub(super) fn key_of(&self, id: &ExtensionCloudId, uses: &Uses) -> Result<Option<String>> {
        if let Some(loaded) = uses.loaded.iter().find(|x| x.cloud_id == id.as_str()) {
            return Ok(Some(loaded.key.clone()));
        }
        let registry = self.registry()?;
        let outside = registry.outside(self.id());
        let folder = (outside.into_iter().find(|x| x.cloud_id == id.as_str()).map(|x| x.folder))
            .or_else(|| registry.library_folder(registry.workspace(self.id()), id.as_str()));
        Ok(folder.and_then(|folder| registry.find(&folder)).map(|found| found.key))
    }
}
/// Brings what history `key` lacks of `workspace`'s line up to `commit` here.
/// Nothing takes it in yet.
pub(crate) fn fetch_line(
    cloud: &Cloud,
    whose: Objects<'_>,
    workspace: &str,
    history: &History,
    key: &str,
    commit: ObjectId,
    transfer: &Transfer,
) -> Result<()> {
    let have = history.line(key, workspace)?;
    if have == Some(commit) {
        return Ok(());
    }
    let frames = fetch_frames(cloud, whose, history, key, commit, have.as_slice(), transfer)?;
    let held = history.lock()?;
    let without = history.without_files(key, &frames)?;
    if !history.import_line(&held, key, workspace, &frames, commit, &without)?
        && let Some(have) = have
        && !history.contains(key, have, commit)?
    {
        history.line_restarted(&held, key, workspace, &frames, commit)?;
    }
    Ok(())
}
/// Brings the files `tree` here, as the newest of `line`; made from `base`.
#[allow(clippy::too_many_arguments)]
pub(super) fn fetch_tree(
    cloud: &Cloud,
    whose: Objects<'_>,
    history: &History,
    key: &str,
    line: &str,
    tree: ObjectId,
    base: Option<ObjectId>,
    transfer: &Transfer,
) -> Result<()> {
    let frames = match history.lacks(key, &[tree])?[..] {
        [] => vec![],
        _ => fetch_frames(cloud, whose, history, key, tree, &[], transfer)?,
    };
    history.follow_tree(&history.lock()?, key, line, &frames, tree, base)?;
    Ok(())
}
fn fetch_frames(
    cloud: &Cloud,
    whose: Objects<'_>,
    history: &History,
    key: &str,
    want: ObjectId,
    have: &[ObjectId],
    transfer: &Transfer,
) -> Result<Vec<u8>> {
    let mut frames = vec![];
    let lacks = |ids: &[ObjectId]| Ok(history.lacks(key, ids)?);
    let mut keep = |more: &[u8]| {
        frames.extend_from_slice(more);
        Ok(())
    };
    fetch_objects(cloud, whose, &[want], have, &lacks, &mut keep, transfer)?;
    Ok(frames)
}
/// The files `id` went through: one for each version that has others than
/// every version it follows.
fn changes(
    id: &ExtensionCloudId,
    versions: &[(Unsent, Lock)],
    before: &BTreeMap<ObjectId, Lock>,
) -> Vec<ObjectId> {
    let of = |lock: &Lock| {
        let entry = lock.entries.get(id).filter(|entry| entry.hold.is_none());
        entry.map(|entry| entry.tree.0)
    };
    let mut known: BTreeMap<ObjectId, Option<ObjectId>> =
        before.iter().map(|(id, lock)| (*id, of(lock))).collect();
    let mut out = vec![];
    for (sent, lock) in versions {
        let tree = of(lock);
        known.insert(sent.version.id, tree);
        if let Some(tree) = tree
            && !sent.parents.iter().any(|parent| known.get(parent) == Some(&Some(tree)))
            // Used again, or for the first time, as the line has it.
            && (sent.parents.is_empty()
                || sent.parents.iter().any(|parent| known.get(parent).is_some_and(Option::is_some)))
        {
            out.push(tree);
        }
    }
    out
}
