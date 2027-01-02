//! The versions of extensions each branch of a project has: the copies the
//! project keeps of its own. There is one folder of each here, whose history
//! has every branch's, and it holds what the branch this Mac is on says.
use pm_environment::words::HERE;
use super::{
    Answers, Loaded, Shared,
    ask::{Conflicts, Extension},
    lines::fetch_tree,
    lock::{EXTENSIONS, Entry, Lock},
    lock_value,
};
use crate::{
    Error, Result,
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid},
};
use pm_ext_history::{Choice, Choices, Clash, File, ObjectId, Sides, registry::Registry};
use pm_project_history::BranchId;

impl Shared<'_> {
    /// Has the branch this Mac is on say which versions of its copies it has
    /// now, before it is left: what was edited in one is this branch's.
    pub(super) fn keep_copies(&self) -> Result<()> {
        let Some(head) = self.history.head()? else {
            return Ok(());
        };
        let Some(lock) = self.copies_since(head)? else {
            return Ok(());
        };
        let mut files = self.history.files(head)?;
        files.insert(EXTENSIONS.into(), lock.bytes());
        match self.history.commit(Some(head), files, &self.author(), "Extensions and fonts") {
            Err(pm_project_history::Error::Moved) => self.keep_copies(),
            made => Ok(made.map(|_| ())?),
        }
    }
    /// The list of `version`, this Mac's newest, with its copies as they are
    /// now; `None` when it says so already.
    pub(super) fn copies_since(&self, version: ObjectId) -> Result<Option<Lock>> {
        let before = lock_value(self.history.file(version, EXTENSIONS)?.as_deref());
        let was = Lock::of(&before)?;
        if self.registry()?.own_copies(self.id()).next().is_none()
            && was.entries.values().all(|entry| entry.hold.is_none())
        {
            return Ok(None);
        }
        let uses = self.mac.uses(&before).map_err(Error::Here)?;
        let mut now = Lock::of(&uses.lock)?;
        self.note_holds(&mut now, &was, &uses, false, self.link()?.as_ref())?;
        let (registry, mut lock) = (self.registry()?, was.clone());
        for (id, entry) in now.entries {
            let had = was.entries.get(&id);
            let held = had.is_some_and(|had| had.hold.is_some());
            // What follows the library is no branch's own.
            if had.is_some_and(|had| (had.tree, had.hold) == (entry.tree, entry.hold)) || !(held || entry.hold.is_some()) {
                continue;
            }
            let own = registry.copy(self.id(), id.as_str()).is_some();
            let loaded = uses.loaded.iter().any(|loaded| loaded.cloud_id == id.as_str());
            if loaded && (own || held && self.in_library(&registry, &id, &entry.id)) {
                lock.entries.insert(id, entry);
            }
        }
        Ok((lock != was).then_some(lock))
    }

    /// Brings here the versions `branch` holds that aren't, as far as the
    /// cloud can give them now. What it can't is said once this Mac is there.
    pub(super) fn bring_copies(&self, branch: &BranchId) -> Result<()> {
        let lock = self.lock_of(self.history.newest_on(branch)?)?;
        let (registry, history) = (self.registry()?, self.extensions());
        let mut lacking = vec![];
        for (id, entry) in lock.entries.iter().filter(|(_, entry)| entry.hold.is_some()) {
            let at = self.own_copy(id, &entry.id)?;
            if !self.brought(&registry, id) && !history.lacks(&at.key, &[entry.tree.0])?.is_empty() {
                lacking.push((id, entry, at));
            }
        }
        let Some(link) = self.link()?.filter(|_| self.signed_in() && !lacking.is_empty()) else {
            return Ok(());
        };
        let there = self.history.branches()?.iter().any(|known| known.id == *branch && known.cloud.is_some());
        let bring = || -> Result<()> {
            let refs = self.transfer.ask(|_| match Uuid::new(branch.as_str()).filter(|_| there) {
                Some(branch) => self.cloud.branch_refs(&link.project, &branch),
                None => self.cloud.refs(&link.project),
            })?;
            for (id, entry, at) in lacking {
                let (tree, base) = (entry.tree.0, entry.hold.and_then(|hold| hold.base));
                let line = format!("branch-{branch}");
                let whose = (&link.project).into();
                fetch_tree(self.cloud, whose, &history, &at.key, &line, tree, base.map(|base| base.0), self.transfer)?;
                let known = refs.held.iter().find(|version| version.id == *id && version.tree == entry.tree);
                let accepted = known.is_some_and(|version| version.guests.trusted_by(&self.account.id));
                self.change_registry(|registry| registry.note_arrival(self.id(), id.as_str(), tree, accepted))?;
            }
            Ok(())
        };
        if let Err(error) = bring() {
            eprintln!("[cloud] the branch's extensions aren't here yet: {error}");
        }
        Ok(())
    }

    /// What a copy `one` and `other` changed apart since `was` is for a merge
    /// of two that both go on from the two of them. A file that is still to be
    /// decided is neither's, so that whoever goes on from there is asked.
    /// `None`: not every version of it is here.
    pub(super) fn both_copies(
        &self,
        id: &ExtensionCloudId,
        was: Option<&Entry>,
        one: &Entry,
        other: &Entry,
    ) -> Result<Option<Entry>> {
        let (history, key) = (self.extensions(), self.own_copy(id, &one.id)?.key);
        let here = |tree: Sha1| Ok::<_, Error>(history.lacks(&key, &[tree.0])?.is_empty());
        if !here(one.tree)? || !here(other.tree)? {
            return Ok(None);
        }
        let was = match was {
            Some(was) if here(was.tree)? => Some(was.tree.0),
            _ => None,
        };
        let merge = |choices: &Choices| history.merge(&key, was, one.tree.0, other.tree.0, Sides::People, choices);
        let mut merged = merge(&Choices::new())?;
        if merged.tree.is_none() {
            let open = |clash: Clash| {
                // The two of them with a byte between that no text has: that
                // is never merged by its lines.
                let data = |file: Option<File>| file.map(|file| file.data).unwrap_or_default();
                let data = [data(clash.ours), data(clash.theirs)].join(&0);
                (clash.id, Choice::File(Some(File { data, executable: false })))
            };
            merged = merge(&merged.clashes.into_iter().map(open).collect())?;
        }
        Ok(merged.tree.map(|tree| {
            let mut both = one.clone();
            both.set_tree(Sha1(tree));
            both
        }))
    }

    /// Merges the copies both sides of `lock` changed since `was`.
    pub(super) fn merge_copies(
        &self,
        was: &Lock,
        ours: &Lock,
        theirs: &Lock,
        lock: &mut Lock,
        answers: &Answers,
        conflicts: &mut Conflicts,
    ) -> Result<()> {
        let (registry, history) = (self.registry()?, self.extensions());
        for (id, entry) in &mut lock.entries {
            let held = |lock: &Lock| lock.entries.get(id).filter(|entry| entry.hold.is_some()).cloned();
            let (Some(ours), Some(theirs)) = (held(ours), held(theirs)) else {
                continue;
            };
            let base = was.entries.get(id).map(|entry| entry.tree);
            if ours.tree == theirs.tree || base == Some(theirs.tree) || self.brought(&registry, id) {
                entry.set_tree(ours.tree);
                continue;
            }
            if base == Some(ours.tree) {
                entry.set_tree(theirs.tree);
                continue;
            }
            let at = self.own_copy(id, &entry.id)?;
            let here = |id: ObjectId| Ok::<_, Error>(history.lacks(&at.key, &[id])?.is_empty());
            if !here(ours.tree.0)? || !here(theirs.tree.0)? {
                return Err(Error::Here(format!(
                    "Both branches changed “{}”, and one of its versions isn’t on {HERE}. Go online, then merge again.",
                    entry.id
                )));
            }
            // The one they went apart from, or that both were made from.
            let made_from = |entry: &Entry| entry.hold.and_then(|hold| hold.base);
            let both = made_from(&ours).filter(|base| made_from(&theirs) == Some(*base));
            let mut base = None;
            for known in [was.entries.get(id).map(|entry| entry.tree), both].into_iter().flatten() {
                if base.is_none() && here(known.0)? {
                    base = Some(known.0);
                }
            }
            let merged = history.merge(&at.key, base, ours.tree.0, theirs.tree.0, Sides::People, &answers.extensions)?;
            let Some(tree) = merged.tree else {
                let extension = Extension { cloud_id: id.clone(), id: entry.id.clone(), tree: theirs.tree };
                conflicts.extensions.push((extension, merged.clashes));
                continue;
            };
            entry.set_tree(Sha1(tree));
            // Of a version nobody accepted, it is one itself.
            self.change_registry(|registry| {
                let doubted = |tree: Sha1| match registry.known_copy(self.id(), id.as_str()) {
                    Some(copy) => history.unaccepted(&at.key, tree.0, copy),
                    None => Ok(false),
                };
                if doubted(ours.tree)? || doubted(theirs.tree)? {
                    registry.note_arrival(self.id(), id.as_str(), tree, false)?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Those of `lock` the project can't load now: their version isn't here.
    pub(super) fn not_here(&self, lock: &Lock) -> Result<Vec<ExtensionId>> {
        let registry = self.registry()?;
        let mut out = vec![];
        for (id, entry) in &lock.entries {
            let here = match registry.copy(self.id(), id.as_str()) {
                Some(_) => self.own_copy(id, &entry.id)?.folder.is_dir(),
                None => {
                    self.in_library(&registry, id, &entry.id)
                        || self.brought(&registry, id)
                        || registry.came_inside(self.id(), id.as_str())
                }
            };
            if !here {
                out.push(entry.id.clone());
            }
        }
        Ok(out)
    }

    /// The workspace's line, for a copy that follows it: a guest's.
    pub(super) fn line_of(&self, registry: &Registry, at: &Loaded) -> Result<Option<ObjectId>> {
        let line = registry.workspace(self.id()).map(|workspace| self.extensions().line(&at.key, workspace));
        Ok(line.transpose()?.flatten())
    }
    /// Whether this Mac has what the project's workspace calls `id`.
    pub(super) fn in_library(&self, registry: &Registry, id: &ExtensionCloudId, name: &ExtensionId) -> bool {
        let workspace = registry.workspace(self.id());
        registry.library_folder(workspace, id.as_str()).is_some()
            || workspace.is_some_and(|workspace| {
                registry.team(workspace, id.as_str()).is_some()
                    && registry.shelf(workspace, id.as_str(), name.as_str()).is_ok_and(|folder| folder.is_dir())
            })
    }
    /// Whether it is one of the person's own that they brought to another's
    /// project: that loads it from their Library.
    pub(super) fn brought(&self, registry: &Registry, id: &ExtensionCloudId) -> bool {
        registry.copy(self.id(), id.as_str()).is_none()
            && registry.library_folder(registry.workspace(self.id()), id.as_str()).is_none()
            && registry.library_folder(None, id.as_str()).is_some()
    }
}
