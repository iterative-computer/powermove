//! One history folder: the repository under every extension's history and
//! every project's. [`Repo`] is what another history is built on: files in,
//! versions and named references out, with the same objects, checks and
//! crash rules as extension history.
use crate::*;
use gix::refs::{Target, transaction::PreviousValue};

/// An open history folder.
#[derive(Debug)]
pub struct Repo(gix::Repository);

impl Repo {
    /// The history kept in `dir`, or `None` when there is none yet.
    pub fn open(dir: &Path) -> Result<Option<Self>> {
        Ok(open(dir)?.map(Self))
    }
    /// Opens the history in `dir`, making it first if needed. One made
    /// halfway (the app quit during it) is made again.
    pub fn open_or_create(dir: &Path) -> Result<Self> {
        match open(dir)? {
            Some(repo) => Ok(Self(repo)),
            None => create(dir, None).map(Self),
        }
    }
    /// The version `name` (a full reference name) points at.
    pub fn named(&self, name: &str) -> Result<Option<ObjectId>> {
        ref_id(&self.0, name)
    }
    /// Points `name` at `id`, a version kept here, if it still holds
    /// `expected` (`None`: it must not exist yet).
    pub fn point(&self, name: &str, id: ObjectId, expected: Option<ObjectId>) -> Result<()> {
        self.0.find_commit(id).map_err(fail)?;
        let expected = match expected {
            Some(held) => PreviousValue::MustExistAndMatch(Target::Object(held)),
            None => PreviousValue::MustNotExist,
        };
        set_ref(&self.0, name, id, expected)
    }
    /// Stores `files` and returns their tree, without making a version.
    pub fn store(&self, files: &Files) -> Result<ObjectId> {
        let (tree, new) = tree_objects(&self.0, files)?;
        pack::store(&self.0, &new)?;
        Ok(tree)
    }
    /// Stores a version of `tree` with `parents`. Nothing names it yet
    /// ([`Repo::point`]).
    pub fn commit(
        &self,
        tree: ObjectId,
        parents: &[ObjectId],
        author: &Author,
        message: &str,
    ) -> Result<ObjectId> {
        commit(&self.0, tree, parents, author, message)
    }
    pub fn version(&self, id: ObjectId) -> Result<Version> {
        version(&self.0, id)
    }
    /// Every parent of a version that is here.
    pub fn parents(&self, id: ObjectId) -> Result<Vec<ObjectId>> {
        parents(&self.0, id)
    }
    /// Versions from `from` back, following each first parent, at most
    /// `limit`.
    pub fn log(&self, from: Option<ObjectId>, limit: usize) -> Result<Vec<Version>> {
        log(&self.0, from, limit)
    }
    /// The files of a version (or of a tree), every object checked against
    /// its id.
    pub fn files(&self, id: ObjectId, limits: Limits) -> Result<Files> {
        let mut out = Files::new();
        read_tree_within(&self.0, tree_of(&self.0, id)?, "", &mut out, limits)?;
        Ok(out)
    }
    /// The paths of a version (or of a tree) and the blob at each, without
    /// reading the files.
    pub fn entries(&self, id: ObjectId) -> Result<Vec<(String, ObjectId)>> {
        fn walk(
            repo: &gix::Repository,
            id: ObjectId,
            prefix: &str,
            depth: usize,
            out: &mut Vec<(String, ObjectId)>,
        ) -> Result<()> {
            if depth > MAX_DEPTH {
                return Err(too_large());
            }
            let object = repo.find_object(id).map_err(fail)?;
            let tree = gix::objs::TreeRef::from_bytes(&object.data, gix::hash::Kind::Sha1)
                .map_err(fail)?;
            for entry in tree.entries {
                let path = format!("{prefix}{}", entry.filename.to_str_lossy());
                if entry.mode.kind() == EntryKind::Tree {
                    let id = entry.oid.to_owned();
                    walk(repo, id, &format!("{path}/"), depth + 1, out)?;
                } else {
                    out.push((path, entry.oid.to_owned()));
                }
            }
            Ok(())
        }
        let mut out = vec![];
        walk(&self.0, tree_of(&self.0, id)?, "", 0, &mut out)?;
        Ok(out)
    }
    /// The file at `path` in a version, if it has one.
    pub fn file(&self, id: ObjectId, path: &str) -> Result<Option<Vec<u8>>> {
        let tree = self.0.find_tree(tree_of(&self.0, id)?).map_err(fail)?;
        match tree.lookup_entry_by_path(path).map_err(fail)? {
            Some(entry) => self.blob(entry.object_id()).map(Some),
            None => Ok(None),
        }
    }
    /// The bytes of one file.
    pub fn blob(&self, id: ObjectId) -> Result<Vec<u8>> {
        Ok(self.0.find_blob(id).map_err(fail)?.data.clone())
    }
    /// Every version `head` descends from that `known` doesn't, `head`
    /// included.
    pub fn since(
        &self,
        head: Option<ObjectId>,
        known: Option<ObjectId>,
    ) -> Result<Vec<ObjectId>> {
        let known = ancestors(&self.0, known)?;
        let mut all: Vec<_> = ancestors(&self.0, head)?.into_iter().collect();
        all.retain(|id| !known.contains(id));
        Ok(all)
    }
    /// Whether `id` is kept here.
    pub fn has(&self, id: ObjectId) -> bool {
        self.0.has_object(id)
    }
    /// Whether `ancestor` is `of` or in its past.
    pub fn contains(&self, of: ObjectId, ancestor: ObjectId) -> Result<bool> {
        Ok(ancestors(&self.0, [of])?.contains(&ancestor))
    }
    /// The newest version both `a` and `b` descend from, if any.
    pub fn merge_base(&self, a: ObjectId, b: ObjectId) -> Result<Option<ObjectId>> {
        merge_base(&self.0, a, b)
    }
    /// Flushes the files and folders of `tree` that `known` (a version or
    /// tree flushed before) doesn't have, and `commit`, to the disk: a name
    /// moved to `commit` afterwards never outlives what it names, even
    /// through a power cut.
    pub fn flush(&self, tree: ObjectId, known: Option<ObjectId>, commit: ObjectId) -> Result<()> {
        let known = known.map(|id| tree_of(&self.0, id)).transpose()?;
        let mut new = vec![commit];
        added(&self.0, tree, known, &mut new, &mut HashSet::new())?;
        for id in new {
            // An object kept in a pack was flushed with it.
            match fs::File::open(loose_path(&self.0, id)) {
                // SAFETY: fsync on a descriptor this function owns.
                Ok(file) => {
                    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
                        return Err(std::io::Error::last_os_error().into());
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        // One full flush of the drive's own cache covers all of them.
        fs::File::open(self.0.git_dir().join("objects"))?.sync_all()?;
        Ok(())
    }
}

/// The objects under `tree` that aren't at the same place in `known`.
fn added(
    repo: &gix::Repository,
    tree: ObjectId,
    known: Option<ObjectId>,
    out: &mut Vec<ObjectId>,
    seen: &mut HashSet<ObjectId>,
) -> Result<()> {
    if known == Some(tree) || !seen.insert(tree) {
        return Ok(());
    }
    let entries = |id: ObjectId| -> Result<BTreeMap<BString, (bool, ObjectId)>> {
        let object = repo.find_object(id).map_err(fail)?;
        Ok(
            gix::objs::TreeRef::from_bytes(&object.data, gix::hash::Kind::Sha1)
                .map_err(fail)?
                .entries
                .iter()
                .map(|e| {
                    let tree = e.mode.kind() == EntryKind::Tree;
                    (e.filename.to_owned(), (tree, e.oid.to_owned()))
                })
                .collect(),
        )
    };
    let old = known.map(entries).transpose()?.unwrap_or_default();
    for (name, (is_tree, id)) in entries(tree)? {
        let before = old.get(&name).copied();
        if before == Some((is_tree, id)) {
            continue;
        }
        if is_tree {
            let known = before.filter(|(tree, _)| *tree).map(|(_, id)| id);
            added(repo, id, known, out, seen)?;
        } else if seen.insert(id) {
            out.push(id);
        }
    }
    out.push(tree);
    Ok(())
}

pub(crate) fn open(dir: &Path) -> Result<Option<gix::Repository>> {
    if !dir.join("HEAD").is_file() {
        return Ok(None);
    }
    gix::open_opts(dir, gix::open::Options::isolated())
        .map(Some)
        .map_err(fail)
}
/// Makes the history `dir`: built in a hidden folder beside it and only
/// renamed into place once whole.
pub(crate) fn create(dir: &Path, folder: Option<&Path>) -> Result<gix::Repository> {
    if fs::symlink_metadata(dir).is_ok() {
        // An existing history is never replaced, whatever state it is in.
        return Err(fail("unreadable history"));
    }
    let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(fail("a history needs a folder"));
    };
    fs::create_dir_all(root)?;
    let making = root.join(format!(".{}.making", name.to_string_lossy()));
    if making.exists() {
        fs::remove_dir_all(&making)?;
    }
    gix::ThreadSafeRepository::init_opts(
        &making,
        gix::create::Kind::Bare,
        gix::create::Options::default(),
        gix::open::Options::isolated(),
    )
    .map_err(fail)?;
    fs::write(making.join("HEAD"), format!("ref: {BRANCH}\n"))?;
    fs::write(making.join("config"), config(folder))?;
    fs::create_dir_all(making.join("info"))?;
    fs::write(
        making.join("info/exclude"),
        ".git\nnode_modules/\n.DS_Store\n",
    )?;
    fs::File::open(&making)?.sync_all()?;
    fs::rename(&making, dir)?;
    gix::open_opts(dir, gix::open::Options::isolated()).map_err(fail)
}
pub(crate) fn log(
    repo: &gix::Repository,
    mut next: Option<ObjectId>,
    limit: usize,
) -> Result<Vec<Version>> {
    let mut out = vec![];
    while let Some(id) = next {
        if out.len() == limit {
            break;
        }
        let v = version(repo, id)?;
        next = v.parent;
        out.push(v);
    }
    Ok(out)
}
pub(crate) fn merge_base(
    repo: &gix::Repository,
    a: ObjectId,
    b: ObjectId,
) -> Result<Option<ObjectId>> {
    let of_a = ancestors(repo, [a])?;
    let common: BTreeSet<ObjectId> = ancestors(repo, [b])?
        .into_iter()
        .filter(|id| of_a.contains(id))
        .collect();
    // Only the common versions no other common version descends from.
    let mut older = Vec::new();
    for &id in &common {
        older.extend(parents(repo, id)?);
    }
    let older = ancestors(repo, older)?;
    let mut best = None;
    for &id in common.iter().filter(|id| !older.contains(*id)) {
        let time = version(repo, id)?.time;
        if best.is_none_or(|(newest, _)| time > newest) {
            best = Some((time, id));
        }
    }
    Ok(best.map(|(_, id)| id))
}
/// Stores a commit without naming it.
pub(crate) fn commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: &[ObjectId],
    author: &Author,
    message: &str,
) -> Result<ObjectId> {
    let author = signature_of(author);
    let committer = gix::actor::Signature {
        time: author.time,
        ..signature_of(&Author::app())
    };
    let commit = gix::objs::Commit {
        tree,
        parents: parents.iter().copied().collect(),
        author,
        committer,
        encoding: None,
        message: message.into(),
        extra_headers: vec![],
    };
    Ok(repo.write_object(&commit).map_err(fail)?.detach())
}
