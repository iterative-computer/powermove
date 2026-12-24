//! What a push and a pull of a shared project need of an extension's history
//! beside its lines: its objects by id, and versions of it that are on no
//! line.
use super::*;
use crate::{
    lines::{LINES, line_commit, seen},
    repo::Repo,
};

/// The tree of no files at all.
pub fn no_files() -> ObjectId {
    ObjectId::empty_tree(gix::hash::Kind::Sha1)
}

impl History {
    /// Those of `ids` that history `key` doesn't have.
    pub fn lacks(&self, key: &str, ids: &[ObjectId]) -> Result<Vec<ObjectId>> {
        Ok(match Repo::open(&self.dir(key))? {
            Some(repo) => ids.iter().copied().filter(|id| !repo.has(*id)).collect(),
            None => ids.to_vec(),
        })
    }
    /// An object as the cloud takes it: a loose Git object.
    pub fn object(&self, key: &str, id: ObjectId) -> Result<Vec<u8>> {
        self.kept(key)?.loose(id)
    }
    /// What `trees` hold: files, then folders, each once.
    pub fn objects_in(&self, key: &str, trees: &[ObjectId]) -> Result<Vec<ObjectId>> {
        self.kept(key)?.objects_in(trees)
    }
    /// The commits in `frames` whose files are neither in them nor here:
    /// versions this person may not read, which came as commits alone.
    pub fn without_files(&self, key: &str, frames: &[u8]) -> Result<HashSet<ObjectId>> {
        let objects = parse_frames(frames)?;
        let mut out = HashSet::new();
        for (&id, (kind, body)) in &objects {
            if *kind == Kind::Commit {
                let tree = gix::objs::CommitRef::from_bytes(body, gix::hash::Kind::Sha1)
                    .map_err(|_| damaged())?
                    .tree();
                if !objects.contains_key(&tree) && !self.lacks(key, &[tree])?.is_empty() {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }
    /// The line's commit that made `tree` the files of this history's newest
    /// version or one before it, when a merge with the line did.
    pub fn merged_by(&self, key: &str, workspace: &str, tree: ObjectId) -> Result<Option<ObjectId>> {
        let (Some(line), Some(head)) = (self.line(key, workspace)?, self.head(key)?) else {
            return Ok(None);
        };
        let repo = self.kept(key)?;
        for id in repo.since_in_order(Some(head.id), None)?.into_iter().rev() {
            if let [_, theirs] = repo.parents(id)?[..]
                && repo.version(id)?.tree == tree
                && repo.contains(line, theirs)?
            {
                return Ok(Some(theirs));
            }
        }
        Ok(None)
    }
    /// Gives history `to` everything up to version `head` of `from`, as the
    /// line `name`. It then goes into a folder like any other line.
    pub fn copy_history(
        &self,
        held: &Lock,
        from: &str,
        head: ObjectId,
        to: &str,
        name: &str,
    ) -> Result<()> {
        let repo = self.kept(from)?;
        let (mut whole, mut without) = (vec![], HashSet::new());
        for id in repo.since(Some(head), None)? {
            // Old versions this person may not read came as commits alone.
            if repo.has(repo.version(id)?.tree) {
                whole.push(id);
            } else {
                without.insert(id);
            }
        }
        let mut objects = self.objects_of(from, &whole)?;
        objects.extend(&without);
        let frames = self.frames(from, &objects)?;
        self.import_commits(held, to, &frames, head, &without)?;
        let any = gix::refs::transaction::PreviousValue::Any;
        let to = self.open(to)?.ok_or_else(|| fail("no history yet"))?;
        set_ref(&to, &seen(name)?, head, any)
    }
    /// A line that shares no version with this history though the two went
    /// through the same files: the newest of those is one they share from now
    /// on, so that what each did since merges.
    pub fn meet(&self, held: &Lock, key: &str, workspace: &str) -> Result<()> {
        let (Some(line), Some(head)) = (self.line(key, workspace)?, self.head(key)?) else {
            return Ok(());
        };
        if self.merge_base(key, head.id, line)?.is_some() {
            return Ok(());
        }
        let repo = self.kept(key)?;
        let mut had = HashSet::new();
        for id in repo.since(Some(head.id), None)? {
            had.insert(repo.version(id)?.tree);
        }
        for id in repo.since(Some(line), None)? {
            if had.contains(&repo.version(id)?.tree) {
                return self.join(held, key, id);
            }
        }
        Ok(())
    }
    /// Whether a commit of the line, as far as this Mac has it, holds `tree`.
    pub fn line_has(&self, key: &str, workspace: &str, tree: ObjectId) -> Result<bool> {
        let Some(line) = self.line(key, workspace)? else {
            return Ok(false);
        };
        let repo = self.kept(key)?;
        for id in repo.since(Some(line), None)? {
            if repo.version(id)?.tree == tree {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Whether the folder's files, `tree`, were made here from a version that
    /// is `blocked`: the last one before them that a workspace has is, and
    /// none saved since is `cleared`. Of one a workspace has, it has said so
    /// itself.
    pub(crate) fn made_from(
        &self,
        key: &str,
        tree: ObjectId,
        blocked: &dyn Fn(&ObjectId) -> bool,
        cleared: &dyn Fn(&ObjectId) -> bool,
    ) -> Result<bool> {
        let Some(repo) = self.open(key)? else {
            return Ok(false);
        };
        let Some(head) = head_id(&repo)? else {
            return Ok(false);
        };
        let mut bases = vec![];
        for line in repo.references().map_err(fail)?.prefixed(LINES).map_err(fail)? {
            let Some(line) = line.map_err(fail)?.target().try_id().map(ToOwned::to_owned) else {
                continue;
            };
            for id in ancestors(&repo, [line])? {
                if version(&repo, id)?.tree == tree {
                    return Ok(false);
                }
            }
            if let Some(base) = self.merge_base(key, head, line)?
                && blocked(&version(&repo, base)?.tree)
            {
                bases.push(base);
            }
        }
        for base in bases {
            let mut let_go = false;
            for id in ancestors(&repo, [head])?.difference(&ancestors(&repo, [base])?) {
                let_go |= cleared(&version(&repo, *id)?.tree);
            }
            if !let_go {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Has the line `name` go on with the files `tree`, in `frames` or here:
    /// for versions only a project's lock names, which are on no line of the
    /// workspace's. It then merges into a folder like any other line.
    /// `base`: the commit the first of them was made from, if it is here.
    pub fn follow_tree(
        &self,
        held: &Lock,
        key: &str,
        name: &str,
        frames: &[u8],
        tree: ObjectId,
        base: Option<ObjectId>,
    ) -> Result<ObjectId> {
        let objects = parse_frames(frames)?;
        let here = self.open(key)?;
        let mut keep = Vec::new();
        needed(here.as_ref(), &objects, tree, Kind::Tree, &mut keep, &mut HashSet::new())?;
        let repo = match here {
            Some(repo) => repo,
            None => self.repo(key, None)?,
        };
        write_objects(&repo, &objects, keep)?;
        let before = self.line(key, name)?;
        if let Some(before) = before
            && version(&repo, before)?.tree == tree
        {
            return Ok(before);
        }
        let base = before.or(base.filter(|base| sound(&repo, *base)));
        let made = line_commit(&repo, tree, base.as_slice(), "Version")?;
        let any = gix::refs::transaction::PreviousValue::Any;
        set_ref(&repo, &seen(name)?, made, any)?;
        let _ = held;
        Ok(made)
    }
}
