//! Workspace lines: the shared history of an extension in one workspace, as
//! commits of its own beside the Store's (`refs/remotes/ws/<id>/main`). A
//! line starts from the files as they are, without a parent, so versions
//! from before it never leave this Mac, and it only ever names commits of
//! its own.
//!
//! Fetching moves only the line's name ([`History::import_line`]). Taking
//! what it brought in ([`History::incoming`], then the folder and the version
//! that joins the two) and having a push accepted
//! ([`History::line_accepted`]) each give the newest version the line's
//! commit as a parent, so the next merge starts from the last version both
//! sides had. A folder can be on several lines (a person's own and one
//! team's): each has its own name and its own commits, and what comes in on
//! one goes out on the other as a change like any other.
use super::*;

/// What a push says when the workspace has changes this Mac hasn't taken.
pub const LINE_MOVED: &str = "Someone changed this extension first. Pull, then push again.";
/// What a push says when the folder is no longer what it was asked to send.
pub const LINE_SAVED: &str = "This extension was saved while it was being sent. Push again.";

/// The line, here alone, of the versions a project holds in place of a
/// workspace's: the cloud has each, on no line of its own.
pub const HELD: &str = "held";

/// One change of an extension across the versions a push sends.
#[derive(Clone, Debug)]
pub struct LineChange {
    /// The extension's files after it, a tree this history has.
    pub tree: ObjectId,
    /// The line's commit this change merged in, when it did.
    pub merged: Option<ObjectId>,
}
/// Who, when and what every line commit says (the workspace takes no other,
/// `LINE_IDENTITY` in packages/registry/src/wire/sync.ts). Guests are sent
/// them, so they name nobody and nothing: who made a version, and when, comes
/// from the workspace's own record.
const LINE_NAME: &str = "Powermove";
const LINE_EMAIL: &str = "library@users.trypowermove.com";
const LINE_MESSAGE: &str = "Version";
pub(crate) fn line_commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: &[ObjectId],
    message: &str,
) -> Result<ObjectId> {
    repo.find_tree(tree).map_err(fail)?;
    let who = gix::actor::Signature {
        name: LINE_NAME.into(),
        email: LINE_EMAIL.into(),
        time: gix::date::Time::new(0, 0),
    };
    let commit = gix::objs::Commit {
        tree,
        parents: parents.iter().copied().collect(),
        author: who.clone(),
        committer: who,
        encoding: None,
        message: message.into(),
        extra_headers: vec![],
    };
    Ok(repo.write_object(&commit).map_err(fail)?.detach())
}

/// What a line has that the newest version doesn't ([`History::incoming`]).
#[derive(Clone, Debug)]
pub struct Incoming {
    /// The newest version here, which must hold the folder's files. `None`:
    /// the extension is new to this Mac.
    pub ours: Option<ObjectId>,
    /// The line's newest commit.
    pub theirs: ObjectId,
    pub merge: Merge,
}
impl Incoming {
    /// The parents of the version that takes it in.
    pub fn parents(&self) -> Vec<ObjectId> {
        self.ours.into_iter().chain([self.theirs]).collect()
    }
}

/// Every line this Mac has seen.
pub(crate) const LINES: &str = "refs/remotes/ws/";
/// `refs/<space>/ws/<workspace>/main`.
fn name(space: &str, workspace: &str) -> Result<String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    if workspace.is_empty() || workspace.len() > 80 || !workspace.bytes().all(plain) {
        return Err(fail("not a workspace id"));
    }
    Ok(format!("refs/{space}/ws/{workspace}/main"))
}
/// The line's newest commit this Mac has seen.
pub(crate) fn seen(workspace: &str) -> Result<String> {
    name("remotes", workspace)
}
/// The newest commit this Mac offered to the line, taken or not.
fn offered(workspace: &str) -> Result<String> {
    name("offered", workspace)
}

impl History {
    /// The newest commit of `workspace`'s line this Mac has seen.
    pub fn line(&self, key: &str, workspace: &str) -> Result<Option<ObjectId>> {
        self.named(key, &seen(workspace)?)
    }
    /// Stores a line's commits up to `head` as they were fetched (`frames` as
    /// for [`History::import`]) and names `head` the line's newest, only ever
    /// forward. Nothing else moves: not the newest version, not the folder.
    /// Every commit between what is here and `head` must be there, and each
    /// with its whole tree but those the workspace said come `without` their
    /// files (old versions this person may not read): of these only the
    /// commit is kept. True when `head` is the line's newest afterwards.
    pub fn import_line(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        frames: &[u8],
        head: ObjectId,
        without: &HashSet<ObjectId>,
    ) -> Result<bool> {
        self.import_commits(held, key, frames, head, without)?;
        forward(&self.existing(key)?, &seen(workspace)?, head)
    }
    /// The commits of [`History::import_line`] without naming any (the base
    /// of an extension held in one project).
    pub fn import_commits(
        &self,
        _held: &Lock,
        key: &str,
        frames: &[u8],
        head: ObjectId,
        without: &HashSet<ObjectId>,
    ) -> Result<()> {
        let objects = parse_frames(frames)?;
        let here = self.open(key)?;
        // Parents before the commits that name them, and files before both:
        // what a crash leaves never looks like the start of a history.
        let (mut keep, mut seen) = (Vec::new(), HashSet::new());
        let mut order = Vec::new();
        let mut done = HashSet::new();
        let mut next = vec![(head, false)];
        while let Some((id, parents_done)) = next.pop() {
            if parents_done {
                order.push(id);
                continue;
            }
            if !done.insert(id) {
                continue;
            }
            match objects.get(&id) {
                Some((Kind::Commit, body)) => {
                    next.push((id, true));
                    next.extend(decoded(body)?.parents().map(|parent| (parent, false)));
                }
                None if here.as_ref().is_some_and(|repo| sound(repo, id)) => {}
                _ => return Err(damaged()),
            }
        }
        // One that came without its files before may be the newest now.
        if order.last() != Some(&head) {
            let repo = here.as_ref().ok_or_else(damaged)?;
            let tree = version(repo, head)?.tree;
            needed(
                here.as_ref(),
                &objects,
                tree,
                Kind::Tree,
                &mut keep,
                &mut seen,
            )?;
        }
        let sent = objects.values().filter(|(kind, _)| *kind == Kind::Commit);
        if sent.count() != order.len() || without.contains(&head) {
            return Err(damaged());
        }
        for id in order {
            if !without.contains(&id) {
                let tree = decoded(&objects[&id].1)?.tree();
                needed(
                    here.as_ref(),
                    &objects,
                    tree,
                    Kind::Tree,
                    &mut keep,
                    &mut seen,
                )?;
            }
            keep.push(id);
        }
        let repo = match here {
            Some(repo) => repo,
            None => self.repo(key, None)?,
        };
        write_objects(&repo, &objects, keep)
    }
    /// What the line has that isn't in the newest version yet, merged with
    /// it; `None` when there is nothing. The folder's own edits must be
    /// recorded first. Changes both sides made in ways that can't be combined
    /// clash until `choices` settles each. The folder then changes through
    /// the app's one writer, ending in a version of the merged tree with
    /// [`Incoming::parents`].
    pub fn incoming(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        choices: &Choices,
    ) -> Result<Option<Incoming>> {
        let Some(theirs) = self.line(key, workspace)? else {
            return Ok(None);
        };
        self.settle(held, key, workspace)?;
        let repo = self.existing(key)?;
        let Some(ours) = head_id(&repo)? else {
            let merge = Merge {
                tree: Some(version(&repo, theirs)?.tree),
                clashes: vec![],
            };
            return Ok(Some(Incoming {
                ours: None,
                theirs,
                merge,
            }));
        };
        self.incoming_on(key, ours, workspace, choices)
    }
    /// [`History::incoming`], but where the newest version still is `undone`,
    /// a change the project took back, the line's files take its place.
    pub fn incoming_over(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        undone: Option<ObjectId>,
        choices: &Choices,
    ) -> Result<Option<Incoming>> {
        if let (Some(undone), Some(theirs), Some(head)) =
            (undone, self.line(key, workspace)?, self.head(key)?)
        {
            let tree = self.version(key, theirs)?.tree;
            if head.tree == undone && tree != undone {
                return Ok(Some(Incoming {
                    ours: Some(head.id),
                    theirs,
                    merge: Merge {
                        tree: Some(tree),
                        clashes: vec![],
                    },
                }));
            }
        }
        self.incoming(held, key, workspace, choices)
    }
    /// [`History::incoming`] for `ours` in place of the newest version.
    pub fn incoming_on(
        &self,
        key: &str,
        ours: ObjectId,
        workspace: &str,
        choices: &Choices,
    ) -> Result<Option<Incoming>> {
        let repo = self.existing(key)?;
        let Some(theirs) = self.line(key, workspace)? else {
            return Ok(None);
        };
        if ancestors(&repo, [ours])?.contains(&theirs) {
            return Ok(None);
        }
        let base = self.shared(&repo, key, ours, theirs)?;
        Ok(Some(Incoming {
            ours: Some(ours),
            theirs,
            merge: self.merge(key, base, ours, theirs, Sides::People, choices)?,
        }))
    }
    /// The version `ours` and the line's `theirs` last shared. A change can
    /// reach this folder by its other line before it comes by this one: when
    /// a version made here since the last one shared has exactly the files of
    /// a newer commit of the line, what was done here since was done on top
    /// of that commit.
    fn shared(
        &self,
        repo: &gix::Repository,
        key: &str,
        ours: ObjectId,
        theirs: ObjectId,
    ) -> Result<Option<ObjectId>> {
        let Some(base) = self.merge_base(key, ours, theirs)? else {
            return Ok(None);
        };
        let before = ancestors(repo, [base])?;
        let mut made: BTreeMap<ObjectId, Vec<ObjectId>> = BTreeMap::new();
        for id in ancestors(repo, [ours])?.difference(&before) {
            for parent in parents(repo, *id)? {
                made.entry(parent).or_default().push(*id);
            }
        }
        // Every version here that descends from the last one shared.
        let (mut had, mut next) = (HashSet::new(), vec![base]);
        while let Some(id) = next.pop() {
            for later in made.remove(&id).unwrap_or_default() {
                had.insert(version(repo, later)?.tree);
                next.push(later);
            }
        }
        // From the line's newest back.
        let mut next = std::collections::VecDeque::from([theirs]);
        let mut looked = HashSet::new();
        while let Some(id) = next.pop_front() {
            if before.contains(&id) || !looked.insert(id) {
                continue;
            }
            if had.contains(&version(repo, id)?.tree) {
                return Ok(Some(id));
            }
            next.extend(parents(repo, id)?);
        }
        Ok(Some(base))
    }
    /// The commits a push adds to the line, oldest first: one for each change
    /// of the extension's files across the versions it sends, a return to an
    /// earlier version included. A new line starts with one commit without a
    /// parent, of the files as they are now. Asking again for the same
    /// changes makes the same commits. The last change must be the files of
    /// `folder` as they are now, or what was checked isn't what is sent
    /// ([`LINE_SAVED`]), and must follow the line's newest ([`LINE_MOVED`]).
    /// Empty when the line already has it all.
    pub fn line_commits(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        folder: &Path,
        changes: &[LineChange],
    ) -> Result<Vec<ObjectId>> {
        self.settle(held, key, workspace)?;
        let repo = self.repo(key, Some(folder))?;
        let Some(last) = changes.last() else {
            return Ok(vec![]);
        };
        if last.tree != put_tree(&repo, &read_folder(folder)?)? {
            return Err(Error(LINE_SAVED.into()));
        }
        let made = match ref_id(&repo, &seen(workspace)?)? {
            Some(newest) => self.follow(&repo, key, newest, changes)?,
            None => vec![line_commit(&repo, last.tree, &[], LINE_MESSAGE)?],
        };
        if let Some(last) = made.last() {
            let any = gix::refs::transaction::PreviousValue::Any;
            set_ref(&repo, &offered(workspace)?, *last, any)?;
        }
        Ok(made)
    }
    /// The commits of `changes` on a line whose newest is `newest`.
    fn follow(
        &self,
        repo: &gix::Repository,
        key: &str,
        newest: ObjectId,
        changes: &[LineChange],
    ) -> Result<Vec<ObjectId>> {
        let has = |of: ObjectId, id| Ok::<_, Error>(ancestors(repo, [of])?.contains(&id));
        // Changes made before this Mac took the line in follow what it had
        // of the line then.
        let mut from = head_id(repo)?;
        if let Some(merged) = changes.iter().find_map(|change| change.merged) {
            for id in ancestors(repo, from)? {
                let parents = parents(repo, id)?;
                if parents.len() == 2 && parents[1] == merged {
                    from = Some(parents[0]);
                }
            }
        }
        let mut tip = match from {
            Some(from) => self.merge_base(key, from, newest)?,
            None => None,
        };
        let mut made = Vec::new();
        for change in changes {
            let parents = match (tip, change.merged) {
                // From before this Mac had anything of the line: nothing on
                // it to follow, and no line starts twice. The change that
                // merged the line in has what came of it.
                (None, None) => continue,
                (Some(tip), None) => vec![tip],
                (_, Some(merged)) if !has(newest, merged)? => {
                    return Err(fail("merged a commit the line doesn't have"));
                }
                (Some(tip), Some(merged)) if has(tip, merged)? => vec![tip],
                // Nothing of this Mac's in between: right after what it
                // merged.
                (Some(tip), Some(merged)) if has(merged, tip)? => vec![merged],
                (Some(tip), Some(merged)) => vec![tip, merged],
                (None, Some(merged)) => vec![merged],
            };
            if let [parent] = parents[..]
                && version(repo, parent)?.tree == change.tree
            {
                tip = Some(parent);
                continue;
            }
            let id = line_commit(repo, change.tree, &parents, LINE_MESSAGE)?;
            made.push(id);
            tip = Some(id);
        }
        match tip {
            Some(tip) if has(tip, newest)? => Ok(made),
            _ => Err(Error(LINE_MOVED.into())),
        }
    }
    /// The one commit a line's history starts again from, holding `tree`.
    /// Once the workspace took it, [`History::line_restarted`].
    pub fn restart_line(&self, key: &str, workspace: &str, tree: ObjectId) -> Result<ObjectId> {
        let before = self
            .line(key, workspace)?
            .ok_or_else(|| fail("no line to start again"))?;
        // Never the very commit the line started from the time before.
        let message = format!("{LINE_MESSAGE}\n\nAfter {before}");
        line_commit(&self.existing(key)?, tree, &[], &message)
    }
    /// The workspace started the line's history again from `head`
    /// ([`History::import_line`] said it doesn't follow what was here): from
    /// now on the line is that commit. A folder that has its files, or edits
    /// made on top of them, goes on from it; any other merges with it as with
    /// a line it never had.
    pub fn line_restarted(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        frames: &[u8],
        head: ObjectId,
    ) -> Result<()> {
        self.import_commits(held, key, frames, head, &HashSet::new())?;
        let repo = self.existing(key)?;
        let tree = version(&repo, head)?.tree;
        for id in ancestors(&repo, head_id(&repo)?)? {
            if version(&repo, id)?.tree == tree {
                self.join(held, key, head)?;
                break;
            }
        }
        let any = gix::refs::transaction::PreviousValue::Any;
        set_ref(&repo, &seen(workspace)?, head, any)
    }
    /// The workspace took a push that ends in `commit`: the line's newest,
    /// and part of the newest version from now on.
    pub fn line_accepted(
        &self,
        held: &Lock,
        key: &str,
        workspace: &str,
        commit: ObjectId,
    ) -> Result<()> {
        forward(&self.existing(key)?, &seen(workspace)?, commit)?;
        self.settle(held, key, workspace)
    }
    /// A push that was taken but never recorded (the app quit, the answer was
    /// lost) is recognised by the line having the commit it offered.
    fn settle(&self, held: &Lock, key: &str, workspace: &str) -> Result<()> {
        let (Some(line), Some(offer)) = (
            self.line(key, workspace)?,
            self.named(key, &offered(workspace)?)?,
        ) else {
            return Ok(());
        };
        if ancestors(&self.existing(key)?, [line])?.contains(&offer) {
            self.join(held, key, offer)?;
        }
        Ok(())
    }
    /// Records that the newest version already has everything of a line's
    /// `commit`: nothing changes in the files.
    pub fn join(&self, _held: &Lock, key: &str, commit: ObjectId) -> Result<()> {
        let repo = self.existing(key)?;
        let Some(newest) = head_id(&repo)? else {
            return Err(fail("no version to join"));
        };
        if ancestors(&repo, [newest])?.contains(&commit) {
            return Ok(());
        }
        let tree = version(&repo, newest)?.tree;
        let message = "Shared with a workspace";
        make_commit(&repo, tree, &[newest, commit], &Author::app(), message)?;
        Ok(())
    }
    /// What `commits` hold: files, then folders, then the commits, each once.
    pub fn objects_of(&self, key: &str, commits: &[ObjectId]) -> Result<Vec<ObjectId>> {
        let repo = self.kept(key)?;
        let trees = commits
            .iter()
            .map(|&id| Ok(repo.version(id)?.tree))
            .collect::<Result<Vec<_>>>()?;
        let mut out = repo.objects_in(&trees)?;
        out.extend(commits);
        Ok(out)
    }
    /// `ids` as [`History::import`] and [`History::import_line`] read them,
    /// each checked against its id.
    pub fn frames(&self, key: &str, ids: &[ObjectId]) -> Result<Vec<u8>> {
        let repo = self.kept(key)?;
        let mut out = Vec::new();
        for &id in ids {
            let loose = repo.loose(id)?;
            out.extend_from_slice(id.as_bytes());
            out.extend_from_slice(&(loose.len() as u32).to_be_bytes());
            out.extend_from_slice(&loose);
        }
        Ok(out)
    }
    pub(crate) fn kept(&self, key: &str) -> Result<repo::Repo> {
        repo::Repo::open(&self.dir(key))?.ok_or_else(|| fail("no history"))
    }
}
fn decoded(body: &[u8]) -> Result<gix::objs::CommitRef<'_>> {
    gix::objs::CommitRef::from_bytes(body, gix::hash::Kind::Sha1).map_err(|_| damaged())
}
