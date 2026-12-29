//! One history folder: the repository under every extension's history and
//! every project's. [`Repo`] is what another history is built on: files in,
//! versions and named references out, with the same objects, checks and
//! crash rules as extension history.
use crate::*;
use gix::refs::{Target, transaction::PreviousValue};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

/// Files read before, by their ids ([`Repo::files_beside`]).
pub type Read = HashMap<ObjectId, (Kind, Vec<u8>)>;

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
    /// Every name that starts with `prefix`, without it, and what it holds.
    pub fn names_under(&self, prefix: &str) -> Result<Vec<(String, ObjectId)>> {
        let references = self.0.references().map_err(fail)?;
        let mut out = vec![];
        for reference in references.prefixed(prefix).map_err(fail)? {
            let reference = reference.map_err(fail)?;
            if let Some(id) = reference.target().try_id()
                && let Some(name) = reference.name().as_bstr().to_str().ok().and_then(|name| name.strip_prefix(prefix))
            {
                out.push((name.to_owned(), id.to_owned()));
            }
        }
        Ok(out)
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
    /// Takes `name` away if it still holds `expected`. The version stays.
    pub fn unname(&self, name: &str, expected: ObjectId) -> Result<()> {
        use gix::refs::transaction::{Change, RefEdit, RefLog};
        let name = gix::refs::FullName::try_from(name).map_err(fail)?;
        crate::clear_lock(&self.0, name.as_bstr().to_str().map_err(fail)?)?;
        let expected = PreviousValue::MustExistAndMatch(Target::Object(expected));
        let change = Change::Delete { expected, log: RefLog::AndReference };
        self.0.edit_reference(RefEdit { change, name, deref: false }).map_err(fail)?;
        crate::changed();
        Ok(())
    }
    /// Stores `files` and returns their tree, without making a version.
    pub fn store(&self, files: &Files) -> Result<ObjectId> {
        let (tree, new) = tree_objects(&self.0, files)?;
        pack::store(&self.0, &new)?;
        Ok(tree)
    }
    /// Stores a version of `tree` with `parents`. Nothing names it yet
    /// ([`Repo::point`]). `holds`: versions it has everything of that others
    /// can't find by its parents. It says so by their ids. `without`: what it
    /// says it hasn't of what it was made from, in the caller's own words, a
    /// list of ids for each.
    pub fn commit(
        &self,
        tree: ObjectId,
        parents: &[ObjectId],
        author: &Author,
        message: &str,
        holds: &[ObjectId],
        without: &[Vec<ObjectId>],
    ) -> Result<ObjectId> {
        let mut message = message.to_owned();
        let ids = |ids: &[ObjectId], between| ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(between);
        if !without.is_empty() {
            message += WITHOUT;
            message += &without.iter().map(|of| ids(of, "+")).collect::<Vec<_>>().join(" ");
        }
        if !holds.is_empty() {
            message += HOLDS;
            message += &ids(holds, " ");
        }
        commit(&self.0, tree, parents, author, &message)
    }
    /// The versions `id` says it holds beside those it was made from, here or
    /// not.
    pub fn holds(&self, id: ObjectId) -> Result<Vec<ObjectId>> {
        let commit = self.0.find_commit(id).map_err(fail)?;
        let (_, held) = ending(commit.message_raw().map_err(fail)?.as_bstr(), HOLDS);
        Ok(held.into_iter().flatten().collect())
    }
    /// What `id` says it hasn't of what it was made from ([`Repo::commit`]).
    pub fn without(&self, id: ObjectId) -> Result<Vec<Vec<ObjectId>>> {
        let commit = self.0.find_commit(id).map_err(fail)?;
        let (message, _) = ending(commit.message_raw().map_err(fail)?.as_bstr(), HOLDS);
        Ok(ending(message, WITHOUT).1)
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
    /// The same for one who asks for several versions that are much alike:
    /// what `read` has isn't read again, and what it lacks is read by several
    /// threads and added to it.
    pub fn files_beside(&self, id: ObjectId, limits: Limits, read: &mut Read) -> Result<Files> {
        const THREADS: usize = 8;
        /// So few aren't worth a thread.
        const FEW: usize = 64;
        let mut new: Vec<_> = self.entries(id)?.into_iter().map(|(_, id)| id).filter(|id| !read.contains_key(id)).collect();
        new.sort_unstable();
        new.dedup();
        if new.len() > limits.files {
            return Err(too_large());
        }
        let (total, dir) = (AtomicU64::new(0), self.0.path());
        let some = |ids: &[ObjectId]| -> Vec<(ObjectId, (Kind, Vec<u8>))> {
            let Ok(Some(repo)) = open(dir) else { return vec![] };
            // One that can't be read is met again below, which says so.
            let read = ids.iter().filter_map(|id| Some((*id, checked(&repo, *id).ok()?)));
            read.take_while(|(_, (_, data))| total.fetch_add(data.len() as u64, Ordering::Relaxed) <= limits.total).collect()
        };
        std::thread::scope(|scope| {
            let parts = new.chunks(new.len().div_ceil(THREADS).max(FEW));
            let reading: Vec<_> = parts.map(|ids| scope.spawn(|| some(ids))).collect();
            for part in reading {
                read.extend(part.join().unwrap_or_default());
            }
        });
        let mut out = Files::new();
        let find = |id| read.get(&id).cloned().map_or_else(|| checked(&self.0, id), Ok);
        walk_tree(&find, tree_of(&self.0, id)?, "", &mut out, limits)?;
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
    /// Every version here that any reference or one of `newest` leads to, or
    /// that one of those holds.
    pub fn versions(&self, mut newest: Vec<ObjectId>) -> Result<HashSet<ObjectId>> {
        let references = self.0.references().map_err(fail)?;
        for reference in references.all().map_err(fail)? {
            newest.extend(reference.map_err(fail)?.target().try_id().map(|id| id.to_owned()));
        }
        let mut all = HashSet::new();
        while let Some(id) = newest.pop() {
            if all.insert(id) {
                newest.extend(self.parents(id)?);
                newest.extend(self.holds(id)?.into_iter().filter(|id| self.0.has_object(id)));
            }
        }
        Ok(all)
    }
    /// [`Repo::since`], each version after those it descends from.
    pub fn since_in_order(
        &self,
        head: Option<ObjectId>,
        known: Option<ObjectId>,
    ) -> Result<Vec<ObjectId>> {
        let new: HashSet<_> = self.since(head, known)?.into_iter().collect();
        let (mut out, mut done) = (vec![], HashSet::new());
        let mut next: Vec<_> = head.into_iter().map(|id| (id, false)).collect();
        while let Some((id, parents_done)) = next.pop() {
            if parents_done {
                out.push(id);
            } else if new.contains(&id) && done.insert(id) {
                next.push((id, true));
                next.extend(self.parents(id)?.into_iter().map(|p| (p, false)));
            }
        }
        Ok(out)
    }
    /// What the versions from `head` back to `known` hold that `known`'s own
    /// files don't: files, then folders, then versions.
    pub fn new_objects(&self, head: ObjectId, known: Option<ObjectId>) -> Result<Vec<ObjectId>> {
        let mut seen = HashSet::new();
        if let Some(known) = known {
            added(&self.0, tree_of(&self.0, known)?, None, &mut vec![], &mut seen)?;
        }
        let mut out = vec![];
        let commits = self.since_in_order(Some(head), known)?;
        for &commit in &commits {
            added(&self.0, tree_of(&self.0, commit)?, None, &mut out, &mut seen)?;
        }
        out.extend(commits);
        Ok(out)
    }
    /// What `trees` hold: files, then folders, each once.
    pub fn objects_in(&self, trees: &[ObjectId]) -> Result<Vec<ObjectId>> {
        let (mut out, mut seen) = (vec![], HashSet::new());
        for &tree in trees {
            added(&self.0, tree, None, &mut out, &mut seen)?;
        }
        Ok(out)
    }
    /// An object as a loose one (zlib of `type size\0body`), checked against
    /// its id.
    pub fn loose(&self, id: ObjectId) -> Result<Vec<u8>> {
        if !sound(&self.0, id) {
            return Err(fail("damaged object"));
        }
        let object = self.0.find_object(id).map_err(fail)?;
        let mut loose = gix::zlib::stream::deflate::Write::new(
            Vec::new(),
            gix::zlib::Compression::BEST_SPEED,
        );
        let size = object.data.len() as u64;
        loose.write_all(&gix::objs::encode::loose_header(object.kind, size))?;
        loose.write_all(&object.data)?;
        loose.flush()?;
        Ok(loose.into_inner())
    }
    /// Keeps objects as they were fetched (`frames` as for
    /// [`History::import`]), each checked against its id. Nothing names them
    /// yet: before anything does, [`Repo::check`] what they belong to.
    pub fn receive(&self, frames: &[u8]) -> Result<Vec<ObjectId>> {
        let objects = parse_frames(frames)?;
        // What a crash leaves never has a version without its files.
        let rank = |kind| [Kind::Blob, Kind::Tree, Kind::Commit].iter().position(|k| *k == kind);
        let mut ids: Vec<_> = objects.keys().copied().collect();
        ids.sort_by_key(|id| rank(objects[id].0));
        // One at a time, thousands of small files take the disk minutes.
        let mut new = vec![];
        for id in ids.iter().copied().filter(|id| !sound(&self.0, *id)) {
            remove_loose(&self.0, id)?;
            let (kind, data) = &objects[&id];
            new.push(pack::New { id, kind: *kind, data: data.as_slice().into() });
        }
        pack::store(&self.0, &new)?;
        Ok(ids)
    }
    /// Whether everything from `head` back to `known` is here and whole:
    /// every version, every parent and every file.
    pub fn check(&self, head: ObjectId, known: Option<ObjectId>) -> Result<()> {
        let old = ancestors(&self.0, known)?;
        let (mut seen, mut done) = (HashSet::new(), HashSet::new());
        let mut next = vec![head];
        while let Some(id) = next.pop() {
            if old.contains(&id) || !done.insert(id) {
                continue;
            }
            if !sound(&self.0, id) {
                return Err(damaged());
            }
            let object = self.0.find_object(id).map_err(fail)?;
            let commit = gix::objs::CommitRef::from_bytes(&object.data, gix::hash::Kind::Sha1)
                .map_err(|_| damaged())?;
            next.extend(commit.parents());
            self.check_tree(commit.tree(), 0, &mut seen)?;
        }
        Ok(())
    }
    fn check_tree(
        &self,
        id: ObjectId,
        depth: usize,
        seen: &mut HashSet<ObjectId>,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(too_large());
        }
        if !seen.insert(id) {
            return Ok(());
        }
        if !sound(&self.0, id) {
            return Err(damaged());
        }
        let object = self.0.find_object(id).map_err(fail)?;
        let tree = gix::objs::TreeRef::from_bytes(&object.data, gix::hash::Kind::Sha1)
            .map_err(|_| damaged())?;
        for entry in tree.entries {
            let id = entry.oid.to_owned();
            match entry.mode.kind() {
                EntryKind::Tree => self.check_tree(id, depth + 1, seen)?,
                EntryKind::Blob if !seen.insert(id) || sound(&self.0, id) => {}
                _ => return Err(damaged()),
            }
        }
        Ok(())
    }
    /// Whether `id` is kept here, and is what its id says.
    pub fn has(&self, id: ObjectId) -> bool {
        sound(&self.0, id)
    }
    /// Whether `ancestor` is `of` or in its past.
    pub fn contains(&self, of: ObjectId, ancestor: ObjectId) -> Result<bool> {
        Ok(ancestors(&self.0, [of])?.contains(&ancestor))
    }
    /// The newest version both `a` and one of `others` descend from, if any.
    pub fn merge_base(
        &self,
        a: ObjectId,
        others: impl IntoIterator<Item = ObjectId>,
    ) -> Result<Option<ObjectId>> {
        merge_base(&self.0, a, others)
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

/// What a loose object comes to once inflated, as its header says.
pub fn loose_size(loose: &[u8]) -> Result<u64> {
    let mut head = [0; 64];
    let (_, _, n) = gix::zlib::Inflate::default()
        .once(loose, &mut head)
        .map_err(|_| damaged())?;
    let (_, size, _) = gix::objs::decode::loose_header(&head[..n]).map_err(|_| damaged())?;
    Ok(size)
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
/// What starts the end of a message that says which versions it holds, and
/// the part before it that says what it hasn't.
const HOLDS: &str = "\n\nHolds: ";
const WITHOUT: &str = "\n\nWithout: ";
/// `message` up to the part that `starts` so, and the ids in that.
fn ending<'m>(message: &'m BStr, starts: &str) -> (&'m BStr, Vec<Vec<ObjectId>>) {
    if let Some(at) = message.rfind(starts) {
        let of = message[at + starts.len()..].split_str(" ");
        if let Ok(ids) = of.map(|of| of.split_str("+").map(ObjectId::from_hex).collect()).collect() {
            return (&message[..at], ids);
        }
    }
    (message, vec![])
}
/// What somebody said in a version's message.
pub(crate) fn said(message: &BStr) -> &BStr {
    ending(ending(message, HOLDS).0, WITHOUT).0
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
    others: impl IntoIterator<Item = ObjectId>,
) -> Result<Option<ObjectId>> {
    let of_a = ancestors(repo, [a])?;
    let common: BTreeSet<ObjectId> = ancestors(repo, others)?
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
