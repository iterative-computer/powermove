//! The versions of extensions each branch of a project has: the copies the
//! project keeps of its own. There is one folder of each here, whose history
//! has every branch's, and it holds what the branch this Mac is on says.
use super::{
    Answers, Loaded, Put, Shared,
    ask::{Conflicts, Extension},
    lines::fetch_tree,
    lock::{EXTENSIONS, Entry, Lock},
    lock_value,
};
use crate::{
    Error, Result,
    wire::{ExtensionCloudId, ExtensionId, Sha1, Uuid},
};
use pm_ext_history::{Author, HELD, ObjectId, Sides, registry::Registry};
use pm_project_history::BranchId;

impl Shared<'_> {
    /// Has the branch this Mac is on say which versions of its copies it has
    /// now, before it is left: what was edited in one is this branch's.
    pub(super) fn keep_copies(&self) -> Result<()> {
        let Some(head) = self.history.head()? else {
            return Ok(());
        };
        let mut files = self.history.files(head)?;
        let before = lock_value(&files);
        let was = Lock::of(&before)?;
        if self.registry()?.own_copies(self.id()).next().is_none()
            && was.entries.values().all(|entry| entry.hold.is_none())
        {
            return Ok(());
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
        if lock == was {
            return Ok(());
        }
        files.insert(EXTENSIONS.into(), lock.bytes());
        match self.history.commit(Some(head), files, &self.author(), "Extensions and fonts") {
            Err(pm_project_history::Error::Moved) => self.keep_copies(),
            made => Ok(made.map(|_| ())?),
        }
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
                    "Both branches changed “{}”, and one of its versions isn’t on this Mac. Go online, then merge again.",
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

    /// Has the project load the versions `to`, which `branch` is at, says,
    /// where `from` was open before. Finds nothing to do when it was done.
    pub(super) fn use_versions(&self, branch: &BranchId, from: ObjectId, to: ObjectId, label: &str) -> Result<()> {
        let (left, now) = (self.lock_of(Some(from))?, self.lock_of(Some(to))?);
        let sent = self.lock_of(self.history.sent_in(branch, to)?)?;
        let registry = self.registry()?;
        for (id, copy) in registry.own_copies(self.id()) {
            let Some((id, name)) = ExtensionCloudId::new(id).zip(ExtensionId::new(copy.id.as_str())) else {
                continue;
            };
            let ends = match now.entries.get(&id) {
                Some(entry) => entry.hold.is_none() && self.in_library(&registry, &id, &name),
                None => {
                    left.entries.get(&id).is_some_and(|entry| entry.hold.is_some())
                        || now.entries.values().any(|entry| entry.id == name)
                }
            };
            if ends {
                self.record_edits(&self.own_copy(&id, &name)?)?;
                self.change_registry(|registry| Ok(registry.end_copy(self.id(), id.as_str())))?;
            }
        }
        for (id, entry) in &now.entries {
            let at = self.own_copy(id, &entry.id)?;
            let own = registry.copy(self.id(), id.as_str()).is_some();
            let theirs = || Ok::<_, Error>(self.line_of(&registry, &at)?.is_some());
            let here = match entry.hold {
                // The library's, or a guest's own copy of it.
                None => !self.in_library(&registry, id, &entry.id) && (own || theirs()?),
                Some(_) => own || !self.brought(&registry, id),
            };
            if here {
                self.use_version(&registry, &at, id, entry, left.entries.get(id), sent.entries.get(id), label)?;
            }
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn use_version(
        &self,
        registry: &Registry,
        at: &Loaded,
        id: &ExtensionCloudId,
        entry: &Entry,
        left: Option<&Entry>,
        sent: Option<&Entry>,
        label: &str,
    ) -> Result<()> {
        let history = self.extensions();
        // Without one of its own, a guest's project follows the line.
        let line = self.line_of(registry, at)?;
        let files = |entry: &Entry| match line.filter(|_| entry.hold.is_none()) {
            Some(line) => Ok::<_, Error>(history.version(&at.key, line)?.tree),
            None => Ok(entry.tree.0),
        };
        let has = |tree: ObjectId| Ok::<_, Error>(history.lacks(&at.key, &[tree])?.is_empty());
        let (wanted, left) = (files(entry)?, left.map(files).transpose()?);
        let here = has(wanted)?;
        // What the others change next is merged from what they have now.
        let with = match (entry.hold, sent) {
            (None, _) => line,
            (Some(_), Some(sent)) if here && sent.hold.is_some() && has(sent.tree.0)? => {
                let base = sent.hold.and_then(|hold| hold.base).map(|base| base.0);
                Some(history.follow_tree(&history.lock()?, &at.key, HELD, &[], sent.tree.0, base)?)
            }
            _ => None,
        };
        let copy = registry.copy(self.id(), id.as_str());
        let there = self.record_edits(at)?;
        // Edited since it was put there, by a try that got no further.
        let edited = copy.is_some() && there.is_some_and(|there| there != wanted && Some(there) != left) && {
            let log = history.log(&at.key, usize::MAX)?;
            let last = log.iter().find(|version| version.tree == wanted || Some(version.tree) == left);
            last.is_some_and(|version| version.tree == wanted)
        };
        let held = entry.hold.and_then(|hold| hold.base).map(|base| base.to_string());
        if copy.is_none_or(|copy| copy.held != held) || (there != Some(wanted) && !edited) {
            self.change_registry(|registry| registry.put_copy(self.id(), id.as_str(), &at.id, held.as_deref()))?;
        }
        if there == Some(wanted) {
            if let Some(with) = with {
                history.join(&history.lock()?, &at.key, with)?;
            }
        } else if !edited && (here || there.is_some()) {
            let root = at.folder.parent().unwrap_or(&at.folder);
            let put = Put { root, id: &at.id, key: &at.key, tree: here.then_some(wanted), with, message: label };
            self.mac.put(&put).map_err(Error::Here)?;
        }
        let Some(now) = history.head(&at.key)?.filter(|_| here) else {
            return Ok(());
        };
        self.change_registry(|registry| {
            let copy = registry.copy(self.id(), id.as_str());
            if !copy.map_or(Ok(false), |copy| history.unaccepted(&at.key, now.tree, copy))? {
                registry.keep_trust(self.id(), id.as_str(), now.tree)?;
            }
            Ok(())
        })?;
        self.settled(id.as_str(), wanted)
    }
    /// The files in the folder, with what was edited kept as a version.
    fn record_edits(&self, at: &Loaded) -> Result<Option<ObjectId>> {
        if !at.folder.is_dir() {
            return Ok(None);
        }
        let history = self.extensions();
        let held = history.lock()?;
        history.record(&at.key, &at.folder, &Author::person(None), "Edited on this Mac")?;
        drop(held);
        Ok(history.head(&at.key)?.map(|head| head.tree))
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
    fn line_of(&self, registry: &Registry, at: &Loaded) -> Result<Option<ObjectId>> {
        let line = registry.workspace(self.id()).map(|workspace| self.extensions().line(&at.key, workspace));
        Ok(line.transpose()?.flatten())
    }
    /// Whether this Mac has what the project's workspace calls `id`.
    fn in_library(&self, registry: &Registry, id: &ExtensionCloudId, name: &ExtensionId) -> bool {
        let workspace = registry.workspace(self.id());
        registry.library_folder(workspace, id.as_str()).is_some()
            || workspace.is_some_and(|workspace| {
                registry.team(workspace, id.as_str()).is_some()
                    && registry.shelf(workspace, id.as_str(), name.as_str()).is_ok_and(|folder| folder.is_dir())
            })
    }
    /// Whether it is one of the person's own that they brought to another's
    /// project: that loads it from their Library.
    fn brought(&self, registry: &Registry, id: &ExtensionCloudId) -> bool {
        registry.copy(self.id(), id.as_str()).is_none()
            && registry.library_folder(registry.workspace(self.id()), id.as_str()).is_none()
            && registry.library_folder(None, id.as_str()).is_some()
    }
}
