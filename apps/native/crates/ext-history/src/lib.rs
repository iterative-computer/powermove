//! Local history for every extension folder. Each extension (owner + id) has
//! its own repository in `<profile>/extension-history/<owner>~<id>`, with the
//! extension folder as its work tree. This crate only reads extension folders
//! and writes only inside `extension-history/` and into an empty staging
//! folder a caller hands it ([`History::write_tree`]): it never creates,
//! changes, moves or deletes anything in an extension folder, so Store
//! uploads, `.pmv` bundles and the hot-reload watcher never see it. A
//! developer's own `.git` is ignored like `node_modules`: never read, written
//! or committed to. The Store install marker is install metadata, not source:
//! it is never kept in a version, and whoever writes a folder adds its own.
//!
//! The Store is each Store extension's origin: its releases arrive as objects
//! ([`History::import`]), its newest release and each version are named
//! (`refs/remotes/store/main`, `refs/tags/<version>`), and edits made here
//! merge with a new release ([`History::merge_base`], [`History::merge`]).
//! A release arrives without its past, so a parent that isn't here ends every
//! walk through history. A workspace that shares an extension keeps a line of
//! its own the same way (`lines.rs`).
//!
//! Only objects, trees, commits and refs are used (no index, no checkout, no
//! network). People never see these words: the app says "history", "version"
//! and "undo".
use pm_environment::here;
pub use gix::ObjectId;
use gix::{
    bstr::{BStr, BString, ByteSlice},
    object::Kind,
    objs::tree::{Entry, EntryKind},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::Write as _,
    os::fd::AsRawFd,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub mod diff;
mod lines;
mod merge;
pub mod origin;
mod pack;
pub mod registry;
pub mod repo;
mod share;

pub use lines::{HELD, Incoming, LINE_MOVED, LINE_SAVED, LineChange};

/// The profile folder that holds every extension's history.
pub const FOLDER: &str = "extension-history";
/// What a version made by hand is called. The histories keep and send it as
/// it is, whatever they are written on; [`said`] is what a person reads.
pub const EDITED: &str = "Edited on this Mac";
/// The same for a manifest somebody saved while it was being published.
pub const SAVED: &str = "Saved on this Mac";
/// The first line of a version's message, as it is shown on this computer.
pub fn said(message: &str) -> &str {
    match message.lines().next().unwrap_or_default() {
        EDITED => here!("Edited on this Mac"),
        SAVED => here!("Saved on this Mac"),
        line => line,
    }
}
/// A Store install's marker, whose `repoId` names the extension's owner. It
/// sits at the top of the folder and is never part of a version.
pub const STORE_MARKER: &str = ".powermove-store.json";
const BRANCH: &str = "refs/heads/main";
/// The Store's newest release this Mac has seen.
const REMOTE: &str = "refs/remotes/store/main";
/// Files larger than this are build or media output, not source.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// An extension bigger than this is not recorded (it is still loaded).
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
/// Files an extension may have and still be recorded.
const MAX_FILES: usize = 20_000;
/// What reading a tree may expand to.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub total: u64,
    pub files: usize,
}
const LIMITS: Limits = Limits {
    total: MAX_TOTAL,
    files: MAX_FILES,
};
/// Folders a path may be nested in; the Store's rules (`treeDepth` in
/// packages/registry/src/store-rules.json) hold publish to it.
pub const MAX_DEPTH: usize = 64;
/// Shipped built-in a fork follows: the version of it merged in last.
const BUILTIN: &str = "refs/remotes/builtin/main";

/// Names that are never recorded and never touched, at any depth: a
/// developer's own repository, installed packages and Finder litter. Compared
/// ignoring case, as this Mac's filesystem does (`.GIT` is `.git`). This is
/// the one rule: publishing leaves these out and Store admission refuses a
/// release that holds one, so checkout never meets one.
pub fn ignored(name: &str) -> bool {
    [".git", "node_modules", ".ds_store"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

/// Paths this Mac's filesystem would take for one another: two spellings
/// of one file or folder that differ only in case (`Lib/b` and `lib/a`
/// share a folder; `Note.ts` and `note.ts` are one file). Every spelling
/// involved is named.
pub fn case_clashes<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen: BTreeMap<String, &'a str> = BTreeMap::new();
    let mut out = BTreeSet::new();
    for path in paths {
        let ends = path
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([path.len()]);
        for end in ends {
            let spelled = &path[..end];
            let folded = spelled.to_lowercase();
            match seen.get(&folded) {
                Some(other) if *other != spelled => {
                    out.insert(other.to_string());
                    out.insert(spelled.to_owned());
                }
                Some(_) => {}
                None => {
                    seen.insert(folded, spelled);
                }
            }
        }
    }
    out.into_iter().collect()
}
pub use merge::{Choice, Choices, Clash, Sides, files as merge_files};
pub use share::no_files;

#[derive(Debug)]
pub struct Error(pub String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        fail(e)
    }
}
/// History storage errors never reach people or agents in its own words:
/// the details go to the log.
fn fail(error: impl std::fmt::Display) -> Error {
    eprintln!("[history] {error}");
    Error("The extension's history couldn't be read or saved. Nothing was changed.".into())
}
fn damaged() -> Error {
    Error("The download was damaged. Nothing was changed.".into())
}
fn too_large() -> Error {
    Error("This extension is too large to keep a history of.".into())
}
pub type Result<T> = std::result::Result<T, Error>;

/// Held while a history or an extension folder is written: one per profile,
/// across every process (the app, a headless host) and thread. Store
/// installs, updates and uninstalls, fork updates, Restore, publishing's
/// manifest write and the recorder all hold it, so none of them ever reads
/// a folder another is swapping. Calls that need it take it as a parameter.
pub struct Lock(#[allow(dead_code)] fs::File);
impl Lock {
    /// Takes the lock of the folder `root` (made if needed), waiting for
    /// another holder. Not re-entrant.
    pub fn take(root: &Path) -> Result<Self> {
        let file = Self::file(root)?;
        while !Self::flock(&file, libc::LOCK_EX)? {}
        Ok(Self(file))
    }
    /// The same, for who can go on without it: `None` when another still
    /// holds it after `within`.
    pub fn take_within(root: &Path, within: Duration) -> Result<Option<Self>> {
        let (file, until) = (Self::file(root)?, Instant::now() + within);
        while !Self::flock(&file, libc::LOCK_EX | libc::LOCK_NB)? {
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Some(Self(file)))
    }
    fn file(root: &Path) -> Result<fs::File> {
        fs::create_dir_all(root)?;
        Ok(fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(".lock"))?)
    }
    /// False when it has to be asked for again.
    fn flock(file: &fs::File, how: i32) -> Result<bool> {
        // SAFETY: flock on a descriptor `file` owns.
        if unsafe { libc::flock(file.as_raw_fd(), how) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock => Ok(false),
            _ => Err(error.into()),
        }
    }
}

/// Who made a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub name: String,
    pub email: String,
}
impl Author {
    /// The person at this Mac: their account name when known.
    pub fn person(name: Option<&str>) -> Self {
        Self {
            name: name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or("You")
                .into(),
            email: "you@local.powermove".into(),
        }
    }
    /// An agent, as "Claude via Powermove".
    pub fn agent(agent: &str) -> Self {
        Self {
            name: format!("{agent} via Powermove"),
            email: AGENT.into(),
        }
    }
    /// A release installed from the Store.
    pub fn store() -> Self {
        Self {
            name: "Powermove Store".into(),
            email: "store@local.powermove".into(),
        }
    }
    /// Powermove itself (a built-in's starting point, an automatic update).
    pub fn app() -> Self {
        Self {
            name: "Powermove".into(),
            email: "app@local.powermove".into(),
        }
    }
}

/// The address on what an agent did.
const AGENT: &str = "agent@local.powermove";

/// One source file of an extension.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct File {
    pub data: Vec<u8>,
    pub executable: bool,
}
/// An extension's source files by relative path.
pub type Files = BTreeMap<String, File>;

/// Changes to any history in this process: bumped each time a version is
/// made or a name moved, so a view of History reads it again.
static CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// How many times a history in this process has changed. A view that read
/// History when this said `n` is still current while it says `n`.
pub fn changes() -> u64 {
    CHANGES.load(std::sync::atomic::Ordering::Acquire)
}
fn changed() {
    CHANGES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// Runs a history step so that nothing in it, not even a panic, reaches the
/// change it observes. History is best effort; the change always wins.
pub fn quietly<T>(step: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(step)).ok()
}

/// The source files of `folder`: ignored names, the Store marker, links,
/// special files and oversized files are left out. A missing folder has no
/// files.
pub fn read_folder(folder: &Path) -> Result<Files> {
    fn walk(dir: &Path, prefix: &str, out: &mut Files, total: &mut u64) -> Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = format!("{prefix}{name}");
            if ignored(&name) || path == STORE_MARKER {
                continue;
            }
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                walk(&entry.path(), &format!("{path}/"), out, total)?;
            } else if meta.is_file() && meta.len() <= MAX_FILE {
                *total += meta.len();
                if *total > MAX_TOTAL || out.len() >= MAX_FILES {
                    return Err(too_large());
                }
                let data = fs::read(entry.path())?;
                let executable = meta.permissions().mode() & 0o111 != 0;
                out.insert(path, File { data, executable });
            }
        }
        Ok(())
    }
    let mut out = Files::new();
    match fs::symlink_metadata(folder) {
        Ok(meta) if meta.is_dir() => walk(folder, "", &mut out, &mut 0)?,
        Ok(_) => return Err(Error("The extension folder is not a folder.".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(out)
}

/// A cheap fingerprint of a folder's recorded files (names, sizes, times,
/// modes; no contents), to notice a saved edit without reading every file.
pub fn stamp(folder: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    fn walk(dir: &Path, hasher: &mut std::collections::hash_map::DefaultHasher) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            if ignored(&name.to_string_lossy()) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            name.hash(hasher);
            meta.len().hash(hasher);
            meta.permissions().mode().hash(hasher);
            meta.modified().ok().hash(hasher);
            if meta.is_dir() {
                walk(&entry.path(), hasher);
            }
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    walk(folder, &mut hasher);
    hasher.finish()
}

/// Copies into `staging` what [`read_folder`] leaves out of `live` (a
/// developer's `.git`, installed packages, files over the size limit,
/// links, special names), each at the same place and unchanged, so writing
/// a version in place of a folder never drops them. The Store marker is the
/// caller's. A path the staged version already has is left as staged: those
/// paths (relative to the folder) are returned, as files the staged version
/// replaced.
pub fn carry_untracked(live: &Path, staging: &Path) -> Result<Vec<String>> {
    fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
        let meta = fs::symlink_metadata(from)?;
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        if meta.file_type().is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(from)?, to)
        } else if meta.is_dir() {
            fs::create_dir(to)?;
            fs::set_permissions(to, meta.permissions())?;
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                copy(&entry.path(), &to.join(entry.file_name()))?;
            }
            Ok(())
        } else if meta.is_file() {
            // A clone on APFS: no second copy of the bytes.
            fs::copy(from, to).map(|_| ())
        } else {
            Ok(())
        }
    }
    fn walk(live: &Path, staging: &Path, top: bool, at: &str, kept: &mut Vec<String>) -> Result<()> {
        let entries = match fs::read_dir(live) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if top && name == STORE_MARKER {
                continue;
            }
            let (from, to) = (entry.path(), staging.join(&name));
            let meta = fs::symlink_metadata(&from)?;
            let left_out = name.to_str().is_none_or(ignored)
                || meta.file_type().is_symlink()
                || (meta.is_file() && meta.len() > MAX_FILE)
                || !(meta.is_file() || meta.is_dir());
            let path = format!("{at}{}", name.to_string_lossy());
            if left_out {
                if fs::symlink_metadata(&to).is_err() {
                    copy(&from, &to)?;
                } else {
                    kept.push(path);
                }
            } else if meta.is_dir() {
                walk(&from, &to, false, &format!("{path}/"), kept)?;
            }
        }
        Ok(())
    }
    let mut kept = Vec::new();
    walk(live, staging, true, "", &mut kept)?;
    Ok(kept)
}

/// The Store marker of a Store install's folder.
pub(crate) fn store_marker(folder: &Path) -> Option<serde_json::Value> {
    let bytes = fs::read(folder.join(STORE_MARKER)).ok()?;
    Some(serde_json::from_slice(&bytes).unwrap_or_default())
}
/// The owner + id an extension folder's history is kept under: a Store install
/// belongs to its Store listing, anything else to where it is
/// ([`registry`]): this Mac's Library, a team's shelf or one project.
pub fn key(folder: &Path, id: &str) -> String {
    registry::outside_key(folder, id)
        .or_else(|| Some(store_key(store_marker(folder)?["repoId"].as_str()?, id)))
        .unwrap_or_else(|| format!("local~{id}"))
}
/// The key a Store install of `id` from listing `repo` is kept under, before
/// its folder (and marker) exist.
pub fn store_key(repo: &str, id: &str) -> String {
    format!("store-{}~{id}", safe_repo(repo))
}
fn safe_repo(repo: &str) -> String {
    repo.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(80)
        .collect()
}

/// One recorded version.
#[derive(Clone, Debug)]
pub struct Version {
    pub id: ObjectId,
    pub tree: ObjectId,
    /// The first parent, when it is here (a release arrives without its past).
    pub parent: Option<ObjectId>,
    pub author: String,
    /// Written on this Mac (the person, an agent, the Store's install,
    /// Powermove), not by a release's publisher.
    pub local: bool,
    /// Written by an agent, for the person whose Mac it was.
    pub agent: bool,
    /// Seconds since 1970.
    pub time: i64,
    pub message: String,
}
impl Version {
    /// A `Name: value` line at the end of the message.
    pub fn trailer(&self, name: &str) -> Option<&str> {
        self.message.lines().rev().find_map(|line| {
            line.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(": "))
                .map(str::trim)
        })
    }
}

/// A profile's extension histories.
#[derive(Clone, Debug)]
pub struct History {
    root: PathBuf,
}
impl History {
    pub fn new(profile: &Path) -> Self {
        Self {
            root: profile.join(FOLDER),
        }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn dir(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
    /// Takes the profile's lock, waiting for another holder. Not re-entrant.
    pub fn lock(&self) -> Result<Lock> {
        Lock::take(&self.root)
    }
    /// [`Lock::take_within`].
    pub fn lock_within(&self, within: Duration) -> Result<Option<Lock>> {
        Lock::take_within(&self.root, within)
    }
    /// Every history this profile has, by key.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.') && n.contains('~'))
            .collect();
        keys.sort();
        keys
    }
    /// Continues history `from` as `to` (a local extension renamed, folder
    /// and id): `to` must have no history yet. Under the profile lock.
    pub fn relink(&self, _held: &Lock, from: &str, to: &str) -> Result<()> {
        if self.open(from)?.is_none() || fs::symlink_metadata(self.dir(to)).is_ok() {
            return Err(fail("history can't be relinked"));
        }
        fs::rename(self.dir(from), self.dir(to))?;
        Ok(())
    }
    fn open(&self, key: &str) -> Result<Option<gix::Repository>> {
        repo::open(&self.dir(key))
    }
    fn existing(&self, key: &str) -> Result<gix::Repository> {
        self.open(key)?
            .ok_or_else(|| Error("This extension has no history.".into()))
    }
    /// Opens the history, making it first if needed, naming `folder` as its
    /// work tree when given. A history made halfway (the app quit during it)
    /// is made again: it is built in a hidden folder and only renamed into
    /// place once whole.
    fn repo(&self, key: &str, folder: Option<&Path>) -> Result<gix::Repository> {
        if let Some(repo) = self.open(key)? {
            if let Some(folder) = folder {
                self.point_at(&repo, folder)?;
            }
            return Ok(repo);
        }
        repo::create(&self.dir(key), folder)
    }
    /// The work tree the history names follows the folder (it moves when a
    /// shipped-app extension is first changed here, or the profile moves).
    fn point_at(&self, repo: &gix::Repository, folder: &Path) -> Result<()> {
        let path = repo.git_dir().join("config");
        let want = config(Some(folder));
        if fs::read_to_string(&path).ok().as_deref() != Some(want.as_str()) {
            let temp = repo.git_dir().join("config.writing");
            fs::write(&temp, want)?;
            fs::rename(temp, path)?;
        }
        Ok(())
    }

    /// The newest version, if any.
    pub fn head(&self, key: &str) -> Result<Option<Version>> {
        let Some(repo) = self.open(key)? else {
            return Ok(None);
        };
        let Some(id) = head_id(&repo)? else {
            return Ok(None);
        };
        version(&repo, id).map(Some)
    }
    /// The version `id`.
    pub fn version(&self, key: &str, id: ObjectId) -> Result<Version> {
        version(&self.existing(key)?, id)
    }
    /// Versions newest first, following each first parent, at most `limit`.
    pub fn log(&self, key: &str, limit: usize) -> Result<Vec<Version>> {
        let Some(repo) = self.open(key)? else {
            return Ok(vec![]);
        };
        repo::log(&repo, head_id(&repo)?, limit)
    }
    /// The files a version's tree holds.
    pub fn files(&self, key: &str, tree: ObjectId) -> Result<Files> {
        let repo = self.existing(key)?;
        let mut out = Files::new();
        read_tree(&repo, tree, "", &mut out)?;
        Ok(out)
    }
    /// Stores `files` and returns their tree, without recording a version.
    pub fn store(&self, key: &str, folder: &Path, files: &Files) -> Result<ObjectId> {
        let repo = self.repo(key, Some(folder))?;
        put_tree(&repo, files)
    }
    /// Records `tree` as the newest version unless it already is (`always`
    /// records it anyway: a publication or Undo names every extension it
    /// touched). Returns the new version's id.
    pub fn commit(
        &self,
        key: &str,
        folder: &Path,
        tree: ObjectId,
        author: &Author,
        message: &str,
        always: bool,
    ) -> Result<Option<ObjectId>> {
        let repo = self.repo(key, Some(folder))?;
        let parent = head_id(&repo)?;
        // Versions recorded before the Store marker left versions still hold
        // it: a folder that differs from one only by the marker is unedited.
        if !always
            && let Some(parent) = parent
            && without_marker(&repo, version(&repo, parent)?.tree)? == tree
        {
            return Ok(None);
        }
        make_commit(&repo, tree, parent.as_slice(), author, message).map(Some)
    }
    /// Records the folder's files as they are now, if they differ from the
    /// newest version. Nothing in the folder is written.
    pub fn record(
        &self,
        key: &str,
        folder: &Path,
        author: &Author,
        message: &str,
    ) -> Result<Option<ObjectId>> {
        let files = read_folder(folder)?;
        let tree = self.store(key, folder, &files)?;
        self.commit(key, folder, tree, author, message, false)
    }
    /// Records `folder` as it is now, as the first version of an extension
    /// without history or an edit made on this Mac. Returns its files' tree.
    pub fn record_folder(&self, key: &str, folder: &Path) -> Result<ObjectId> {
        let tree = self.store(key, folder, &read_folder(folder)?)?;
        let (author, message) = match self.head(key)? {
            None => (Author::app(), "History started"),
            Some(_) => (Author::person(None), EDITED),
        };
        self.commit(key, folder, tree, &author, message, false)?;
        Ok(tree)
    }
}

impl History {
    /// After a change finished on disk, records each named extension as it now
    /// is (`(id, message)`; one that is gone records as removed), under the
    /// profile lock the caller holds. Reads extension folders only.
    pub fn record_extensions(
        &self,
        _held: &Lock,
        roots: &[PathBuf],
        changes: &[(String, String)],
        author: &Author,
        always: bool,
    ) -> Result<()> {
        let found = folders(roots);
        for (id, message) in changes.iter().filter(|(id, _)| extension_id(id)) {
            if let Some(folder) = found.get(id) {
                let key = key(folder, id);
                let tree = self.store(&key, folder, &read_folder(folder)?)?;
                self.commit(&key, folder, tree, author, message, always)?;
                continue;
            }
            // Gone: removed from the history of a folder without the Store's
            // marker (a Store install's removal names its own, below).
            let gone = roots.last().map(|r| r.join(id)).unwrap_or_default();
            self.record_removed(&key(&gone, id), &gone, author, message, always)?;
        }
        Ok(())
    }
    /// Records the extension of history `key`, whose folder `gone` is, as
    /// removed: only that history, not another sharing its id.
    pub fn record_removed(
        &self,
        key: &str,
        gone: &Path,
        author: &Author,
        message: &str,
        always: bool,
    ) -> Result<()> {
        let empty = self.store(key, gone, &Files::new())?;
        if self.head(key)?.is_some_and(|v| v.tree != empty) {
            self.commit(key, gone, empty, author, message, always)?;
        }
        Ok(())
    }
}

/// A Store release [`History::import`] stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    pub commit: ObjectId,
    pub tree: ObjectId,
    /// The parents the release names, which may not be here.
    pub parents: Vec<ObjectId>,
}

/// What [`History::link`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Linked {
    /// There was no history and the folder is the release: the release is
    /// the newest version.
    Adopted,
    /// There was no history and the folder differs from the release: this
    /// version on top of the release holds the folder.
    Started(ObjectId),
    /// The release is already part of the history; nothing changed.
    Already,
    /// This version joins the history and the release, holding the folder.
    Merged(ObjectId),
}

/// The outcome of [`History::merge`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merge {
    /// The merged files' tree, stored in the history, when nothing clashed.
    pub tree: Option<ObjectId>,
    /// Paths both sides changed in ways that can't be combined.
    pub clashes: Vec<Clash>,
}

/// The Store as origin: fetched releases, the names they're kept under, and
/// merging them with edits made here. Hold [`History::lock`] around all of
/// them, as around [`History::commit`]; [`History::import`] and
/// [`History::link`] take it as a parameter.
impl History {
    /// Stores a release's objects as the Store sends them: frames of
    /// `[20-byte sha1][u32 big-endian length][loose object]`. Each object is
    /// inflated within the recording limits and hashed again; there must be
    /// exactly one commit, and its whole tree must be in the frames or
    /// already here (an object already here is hashed again before it is
    /// relied on). Nothing is stored unless all of that holds.
    pub fn import(&self, _held: &Lock, key: &str, frames: &[u8]) -> Result<Imported> {
        let objects = parse_frames(frames)?;
        let release = the_commit(&objects)?;
        self.keep(key, &objects, release)
    }
    /// Stores a [`Release`] already read and checked, as [`History::import`]
    /// does.
    pub fn import_release(&self, _held: &Lock, key: &str, release: &Release) -> Result<Imported> {
        self.keep(key, &release.objects, release.imported.clone())
    }
    fn keep(&self, key: &str, objects: &Objects, release: Imported) -> Result<Imported> {
        let Imported { commit, tree, .. } = release;
        let here = self.open(key)?;
        let mut keep = Vec::new();
        let mut seen = HashSet::new();
        needed(
            here.as_ref(),
            objects,
            tree,
            Kind::Tree,
            &mut keep,
            &mut seen,
        )?;
        let repo = match here {
            Some(repo) => repo,
            None => self.repo(key, None)?,
        };
        // Files and folders before the commit: a commit is never here
        // without its tree.
        write_objects(&repo, objects, keep.into_iter().chain([commit]))?;
        Ok(release)
    }
    /// Names `commit` the Store's newest release this Mac has seen, only
    /// ever forward: when the release named now isn't in `commit`'s past (an
    /// older release fetched late), the name stays. True when `commit` is
    /// the name's release afterwards.
    pub fn set_remote_head(&self, key: &str, commit: ObjectId) -> Result<bool> {
        forward(&self.existing(key)?, REMOTE, commit)
    }
    /// Whether `ancestor` is `of` or in its past.
    pub fn contains(&self, key: &str, of: ObjectId, ancestor: ObjectId) -> Result<bool> {
        let Some(repo) = self.open(key)? else {
            return Ok(false);
        };
        Ok(repo.has_object(of) && ancestors(&repo, [of])?.contains(&ancestor))
    }
    /// Names `commit` the shipped built-in a fork follows.
    pub fn set_builtin_head(&self, key: &str, commit: ObjectId) -> Result<()> {
        self.name_commit(key, BUILTIN, commit)
    }
    /// The shipped built-in a fork follows, as merged in last.
    pub fn builtin_head(&self, key: &str) -> Result<Option<ObjectId>> {
        self.named(key, BUILTIN)
    }
    /// Stores a version of `tree` with `parents` without making it the
    /// newest (a shipped built-in's files, which a fork follows).
    pub fn commit_aside(
        &self,
        key: &str,
        folder: &Path,
        tree: ObjectId,
        parents: &[ObjectId],
        author: &Author,
        message: &str,
    ) -> Result<ObjectId> {
        let repo = self.repo(key, Some(folder))?;
        repo::commit(&repo, tree, parents, author, message)
    }
    /// The Store's newest release this Mac has seen.
    pub fn remote_head(&self, key: &str) -> Result<Option<ObjectId>> {
        self.named(key, REMOTE)
    }
    /// Names `commit` as release `version`.
    pub fn set_tag(&self, key: &str, version: &str, commit: ObjectId) -> Result<()> {
        self.name_commit(key, &format!("refs/tags/{version}"), commit)
    }
    /// The release named `version`.
    pub fn tag(&self, key: &str, version: &str) -> Result<Option<ObjectId>> {
        self.named(key, &format!("refs/tags/{version}"))
    }
    /// Names `commit` as release `version` of listing `repo`, and that
    /// listing's newest, for a folder published as a fork of the listing it
    /// was installed from: kept apart from that listing's releases (its
    /// tags and the Store's newest), which an update merges against.
    pub fn set_published(&self, key: &str, repo: &str, version: &str, commit: ObjectId) -> Result<()> {
        let repo = safe_repo(repo);
        self.name_commit(key, &format!("refs/published/{repo}/tags/{version}"), commit)?;
        self.name_commit(key, &format!("refs/published/{repo}/main"), commit)
    }
    /// Release `version` of listing `repo` as [`History::set_published`]
    /// named it.
    pub fn published(&self, key: &str, repo: &str, version: &str) -> Result<Option<ObjectId>> {
        self.named(key, &format!("refs/published/{}/tags/{version}", safe_repo(repo)))
    }
    /// Names `commit` as release `version` as installed from its files (an
    /// archive or a signed release), apart from the Store's own commits:
    /// the Store's commit for `version` can still be linked and tagged.
    pub fn set_release_here(&self, key: &str, version: &str, commit: ObjectId) -> Result<()> {
        self.name_commit(key, &format!("refs/releases-here/{version}"), commit)
    }
    /// The release `version`: the Store's commit, else the one made here
    /// from its files.
    pub fn release(&self, key: &str, version: &str) -> Result<Option<ObjectId>> {
        match self.tag(key, version)? {
            Some(tagged) => Ok(Some(tagged)),
            None => self.named(key, &format!("refs/releases-here/{version}")),
        }
    }
    /// Every release's files (their tree), with the release versions that
    /// are exactly those files: the Store's and those made here.
    pub fn release_trees(&self, key: &str) -> Result<BTreeMap<ObjectId, BTreeSet<String>>> {
        let mut out = BTreeMap::<ObjectId, BTreeSet<String>>::new();
        let Some(repo) = self.open(key)? else {
            return Ok(out);
        };
        let platform = repo.references().map_err(fail)?;
        for reference in platform.all().map_err(fail)?.flatten() {
            let name = reference.name().as_bstr().to_string();
            let Some(version) = name
                .strip_prefix("refs/tags/")
                .or_else(|| name.strip_prefix("refs/releases-here/"))
            else {
                continue;
            };
            if let Some(id) = reference.target().try_id() {
                out.entry(tree_of(&repo, id.to_owned())?)
                    .or_default()
                    .insert(version.to_owned());
            }
        }
        Ok(out)
    }
    fn name_commit(&self, key: &str, name: &str, commit: ObjectId) -> Result<()> {
        let repo = self.existing(key)?;
        repo.find_commit(commit).map_err(fail)?;
        set_ref(
            &repo,
            name,
            commit,
            gix::refs::transaction::PreviousValue::Any,
        )
    }
    fn named(&self, key: &str, name: &str) -> Result<Option<ObjectId>> {
        match self.open(key)? {
            Some(repo) => ref_id(&repo, name),
            None => Ok(None),
        }
    }
    /// Ties the history to `commit`, a release already here. With no history
    /// yet, the release becomes the newest version, with a version holding
    /// the folder on top when the folder differs. When the history already
    /// holds the release, nothing changes. Otherwise a version with parents
    /// `[newest, release]` holds the folder as it is now. Takes the profile
    /// lock as a parameter.
    pub fn link(
        &self,
        _held: &Lock,
        key: &str,
        folder: &Path,
        commit: ObjectId,
        author: &Author,
        message: &str,
    ) -> Result<Linked> {
        let repo = self.repo(key, Some(folder))?;
        let release = version(&repo, commit)?.tree;
        let tree = put_tree(&repo, &read_folder(folder)?)?;
        Ok(match head_id(&repo)? {
            None if tree == release => {
                use gix::refs::transaction::PreviousValue;
                set_ref(&repo, BRANCH, commit, PreviousValue::MustNotExist)?;
                Linked::Adopted
            }
            None => Linked::Started(make_commit(&repo, tree, &[commit], author, message)?),
            Some(newest) if ancestors(&repo, [newest])?.contains(&commit) => Linked::Already,
            Some(newest) => Linked::Merged(make_commit(
                &repo,
                tree,
                &[newest, commit],
                author,
                message,
            )?),
        })
    }
    /// Makes `commit` the newest version when there's no history yet or it
    /// descends from the newest version (a new release, no edits here).
    /// False, changing nothing, when the history has versions it lacks.
    pub fn fast_forward(&self, key: &str, commit: ObjectId) -> Result<bool> {
        use gix::refs::{Target, transaction::PreviousValue};
        let repo = self.existing(key)?;
        let expected = match head_id(&repo)? {
            Some(newest) if newest == commit => return Ok(true),
            Some(newest) if ancestors(&repo, [commit])?.contains(&newest) => {
                PreviousValue::MustExistAndMatch(Target::Object(newest))
            }
            Some(_) => return Ok(false),
            None => {
                repo.find_commit(commit).map_err(fail)?;
                PreviousValue::MustNotExist
            }
        };
        set_ref(&repo, BRANCH, commit, expected)?;
        Ok(true)
    }
    /// The newest version both `a` and `b` descend from, if any.
    pub fn merge_base(&self, key: &str, a: ObjectId, b: ObjectId) -> Result<Option<ObjectId>> {
        let repo = self.existing(key)?;
        repo::merge_base(&repo, a, [b])
    }
    /// Merges `ours` and `theirs` (versions or trees) against `base`, the
    /// version they share (`None`: nothing in common). Text files merge line
    /// by line. Lines both sides changed differently, a binary file both
    /// changed, a file one side deleted and the other changed, and a file
    /// both added differently clash, until `choices` settles each. A merge
    /// with nothing left to settle has its tree stored, not yet recorded
    /// ([`History::commit_with_parents`] records it).
    pub fn merge(
        &self,
        key: &str,
        base: Option<ObjectId>,
        ours: ObjectId,
        theirs: ObjectId,
        sides: Sides,
        choices: &Choices,
    ) -> Result<Merge> {
        let repo = self.existing(key)?;
        let files = |id: ObjectId| -> Result<Files> {
            let mut out = Files::new();
            read_tree(&repo, tree_of(&repo, id)?, "", &mut out)?;
            Ok(out)
        };
        let base = base.map(files).transpose()?.unwrap_or_default();
        let merged = merge::files(&base, &files(ours)?, &files(theirs)?, sides, choices);
        Ok(match merged {
            Ok(merged) => Merge {
                tree: Some(put_tree(&repo, &merged)?),
                clashes: vec![],
            },
            Err(clashes) => Merge {
                tree: None,
                clashes,
            },
        })
    }
    /// Records `tree` as the newest version with these `parents`, even if
    /// the newest version holds the same files. The first parent must be the
    /// newest version (none: there's no history yet).
    pub fn commit_with_parents(
        &self,
        key: &str,
        tree: ObjectId,
        parents: &[ObjectId],
        author: &Author,
        message: &str,
    ) -> Result<ObjectId> {
        make_commit(&self.existing(key)?, tree, parents, author, message)
    }
    /// Writes the files of `tree` (or of a version) into `dest`, an empty
    /// folder the caller made for staging. Executable files stay executable.
    /// The Store marker is never written: the caller adds its own. A tree
    /// holding an ignored name, or two paths this Mac would take for one
    /// (`Note.ts` and `note.ts`), is refused, never written in part. Nothing
    /// outside `dest` is touched.
    pub fn write_tree(&self, key: &str, tree: ObjectId, dest: &Path) -> Result<()> {
        let repo = self.existing(key)?;
        if fs::read_dir(dest)?.next().is_some() {
            return Err(Error("The folder to write into isn't empty.".into()));
        }
        let mut files = Files::new();
        read_tree(&repo, tree_of(&repo, tree)?, "", &mut files)?;
        if files.keys().any(|p| p.split('/').any(ignored))
            || !case_clashes(files.keys().map(String::as_str)).is_empty()
        {
            return Err(Error(
                here!("This version has file names this Mac can't keep apart. Nothing was changed.")
                    .into(),
            ));
        }
        for (path, file) in &files {
            let target = dest.join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(if file.executable { 0o755 } else { 0o644 })
                .open(&target)?
                .write_all(&file.data)?;
        }
        Ok(())
    }
}

/// A release the Store sent, read and checked in memory as
/// [`History::import`] checks one, with its whole tree in the frames. Reading
/// a release this way makes no history (for one that isn't installed).
#[derive(Clone, Debug)]
pub struct Release {
    pub imported: Imported,
    objects: Objects,
}
impl Release {
    pub fn parse(frames: &[u8]) -> Result<Self> {
        let objects = parse_frames(frames)?;
        let imported = the_commit(&objects)?;
        needed(
            None,
            &objects,
            imported.tree,
            Kind::Tree,
            &mut Vec::new(),
            &mut HashSet::new(),
        )?;
        Ok(Self { imported, objects })
    }
    /// The release's files.
    pub fn files(&self) -> Result<Files> {
        let mut out = Files::new();
        walk_tree(
            &|id| {
                self.objects
                    .get(&id)
                    .map(|(kind, body)| (*kind, body.clone()))
                    .ok_or_else(damaged)
            },
            self.imported.tree,
            "",
            &mut out,
            LIMITS,
        )?;
        Ok(out)
    }
}

type Objects = BTreeMap<ObjectId, (Kind, Vec<u8>)>;
/// The one commit among fetched objects.
fn the_commit(objects: &Objects) -> Result<Imported> {
    let mut commits = objects
        .iter()
        .filter(|(_, (kind, _))| *kind == Kind::Commit);
    let (Some((&commit, (_, body))), None) = (commits.next(), commits.next()) else {
        return Err(damaged());
    };
    let decoded =
        gix::objs::CommitRef::from_bytes(body, gix::hash::Kind::Sha1).map_err(|_| damaged())?;
    Ok(Imported {
        commit,
        tree: decoded.tree(),
        parents: decoded.parents().collect(),
    })
}
/// Fetched objects by id, each inflated within the recording limits and
/// hashed again.
fn parse_frames(mut frames: &[u8]) -> Result<Objects> {
    let mut out = BTreeMap::new();
    let mut total = 0;
    while !frames.is_empty() {
        if out.len() >= 2 * MAX_FILES {
            return Err(too_large());
        }
        let (Some(head), Some(len)) = (frames.get(..20), frames.get(20..24)) else {
            return Err(damaged());
        };
        let len = u32::from_be_bytes(len.try_into().expect("four bytes")) as usize;
        let data = frames.get(24..24 + len).ok_or_else(damaged)?;
        frames = &frames[24 + len..];
        let id = ObjectId::from_bytes_or_panic(head);
        let (kind, body) = inflate(data, &mut total)?;
        let hash = gix::objs::compute_hash(gix::hash::Kind::Sha1, kind, &body).map_err(fail)?;
        if hash != id || kind == Kind::Tag {
            return Err(damaged());
        }
        out.insert(id, (kind, body));
    }
    Ok(out)
}
/// One loose object (`zlib("type size\0body")`): its size is checked against
/// the limits before anything that size is made.
fn inflate(data: &[u8], total: &mut u64) -> Result<(Kind, Vec<u8>)> {
    let mut head = [0; 64];
    let (_, _, n) = gix::zlib::Inflate::default()
        .once(data, &mut head)
        .map_err(|_| damaged())?;
    let (kind, size, at) = gix::objs::decode::loose_header(&head[..n]).map_err(|_| damaged())?;
    *total += size;
    if size > MAX_FILE || *total > MAX_TOTAL {
        return Err(too_large());
    }
    let end = at + size as usize;
    let mut out = vec![0; end + 1];
    let (status, used, written) = gix::zlib::Inflate::default()
        .once(data, &mut out)
        .map_err(|_| damaged())?;
    if status != gix::zlib::Status::StreamEnd || used != data.len() || written != end {
        return Err(damaged());
    }
    out.truncate(end);
    out.drain(..at);
    Ok((kind, out))
}
/// Checks that `id` (a `kind`) and, for a tree, everything in it is in the
/// fetched `objects` or already `here`, collecting fetched ones into `keep`
/// with each folder's contents before the folder.
fn needed(
    here: Option<&gix::Repository>,
    objects: &Objects,
    id: ObjectId,
    kind: Kind,
    keep: &mut Vec<ObjectId>,
    seen: &mut HashSet<ObjectId>,
) -> Result<()> {
    if !seen.insert(id) {
        return Ok(());
    }
    match objects.get(&id) {
        Some((found, body)) if *found == kind => {
            if kind == Kind::Tree {
                let tree = gix::objs::TreeRef::from_bytes(body, gix::hash::Kind::Sha1)
                    .map_err(|_| damaged())?;
                for entry in tree.entries {
                    let kind = match entry.mode.kind() {
                        EntryKind::Tree => Kind::Tree,
                        EntryKind::Blob | EntryKind::BlobExecutable | EntryKind::Link => Kind::Blob,
                        EntryKind::Commit => continue,
                    };
                    needed(here, objects, entry.oid.to_owned(), kind, keep, seen)?;
                }
            }
            keep.push(id);
            Ok(())
        }
        None if here.is_some_and(|repo| sound(repo, id)) => Ok(()),
        _ => Err(damaged()),
    }
}
/// Whether the object kept as `id` is here and hashes to `id`.
fn sound(repo: &gix::Repository, id: ObjectId) -> bool {
    repo.try_find_object(id)
        .ok()
        .flatten()
        .is_some_and(|object| {
            gix::objs::compute_hash(gix::hash::Kind::Sha1, object.kind, &object.data)
                .is_ok_and(|hash| hash == id)
        })
}
fn loose_path(repo: &gix::Repository, id: ObjectId) -> PathBuf {
    let hex = id.to_string();
    let objects = repo.git_dir().join("objects");
    objects.join(&hex[..2]).join(&hex[2..])
}
/// Stores checked `objects`, in the order of `ids`. One already here is used
/// only if it is what its id says: anything else at its place (a damaged or
/// planted file) is replaced by the checked bytes that arrived.
fn write_objects(
    repo: &gix::Repository,
    objects: &Objects,
    ids: impl IntoIterator<Item = ObjectId>,
) -> Result<()> {
    use gix::objs::Write as _;
    for id in ids {
        let (kind, body) = &objects[&id];
        if !sound(repo, id) {
            remove_loose(repo, id)?;
            repo.objects
                .write_buf_with_known_id(*kind, body, id)
                .map_err(fail)?;
        }
    }
    Ok(())
}
/// Removes the loose file kept as `id`, if any.
fn remove_loose(repo: &gix::Repository, id: ObjectId) -> Result<()> {
    match fs::remove_file(loose_path(repo, id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// A history made before its extension has a folder (a release fetched
/// first) names no work tree until it is first recorded.
fn config(folder: Option<&Path>) -> String {
    let Some(folder) = folder else {
        return "[core]\n\trepositoryformatversion = 0\n\tbare = true\n\tlogallrefupdates = false\n"
            .into();
    };
    let worktree = folder
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = \"{worktree}\"\n\tlogallrefupdates = false\n"
    )
}
fn signature_of(author: &Author) -> gix::actor::Signature {
    gix::actor::Signature {
        name: author.name.as_str().into(),
        email: author.email.as_str().into(),
        time: gix::date::Time::now_local_or_utc(),
    }
}
fn head_id(repo: &gix::Repository) -> Result<Option<ObjectId>> {
    ref_id(repo, BRANCH)
}
fn ref_id(repo: &gix::Repository, name: &str) -> Result<Option<ObjectId>> {
    Ok(repo
        .try_find_reference(name)
        .map_err(fail)?
        .and_then(|r| r.target().try_id().map(ToOwned::to_owned)))
}
/// Moves `name` on to `commit`, only ever forward: when what it names now
/// isn't in `commit`'s past, it stays. True when it names `commit` afterwards.
fn forward(repo: &gix::Repository, name: &str, commit: ObjectId) -> Result<bool> {
    use gix::refs::{Target, transaction::PreviousValue};
    repo.find_commit(commit).map_err(fail)?;
    let expected = match ref_id(repo, name)? {
        Some(named) if named == commit => return Ok(true),
        Some(named) if !ancestors(repo, [commit])?.contains(&named) => return Ok(false),
        Some(named) => PreviousValue::MustExistAndMatch(Target::Object(named)),
        None => PreviousValue::MustNotExist,
    };
    set_ref(repo, name, commit, expected)?;
    Ok(true)
}
/// Removes the lock a crash left beside the reference `name`, which would
/// refuse every later version. Whoever moves a reference holds this app's own
/// [`Lock`], and that ends with its process, so no one can be using it.
fn clear_lock(repo: &gix::Repository, name: &str) -> Result<()> {
    match fs::remove_file(repo.git_dir().join(format!("{name}.lock"))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Points `name` at `id` if it still holds what was `expected`.
fn set_ref(
    repo: &gix::Repository,
    name: &str,
    id: ObjectId,
    expected: gix::refs::transaction::PreviousValue,
) -> Result<()> {
    use gix::refs::transaction::RefEdit;
    let full = gix::refs::FullName::try_from(name)
        .map_err(|_| Error("That version name can't be kept in the history.".into()))?;
    clear_lock(repo, name)?;
    let app = signature_of(&Author::app());
    let mut c = Default::default();
    repo.edit_references_as(
        Some(RefEdit::update(full, id, expected, "Powermove")),
        Some(app.to_ref(&mut c)),
    )
    .map_err(fail)?;
    changed();
    Ok(())
}
/// Writes a commit of `tree` and makes it the newest version. The first of
/// `parents` must be the newest version (none: there's no history yet).
fn make_commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: &[ObjectId],
    author: &Author,
    message: &str,
) -> Result<ObjectId> {
    let signature = signature_of(author);
    let app = gix::actor::Signature {
        time: signature.time,
        ..signature_of(&Author::app())
    };
    let (mut a, mut c) = (Default::default(), Default::default());
    clear_lock(repo, BRANCH)?;
    let id = repo
        .commit_as(
            app.to_ref(&mut c),
            signature.to_ref(&mut a),
            BRANCH,
            message,
            tree,
            parents.iter().copied(),
        )
        .map_err(fail)?;
    changed();
    Ok(id.detach())
}
/// The parents of a version that are here: one that isn't (a release
/// fetched without its past) is where history begins.
fn parents(repo: &gix::Repository, id: ObjectId) -> Result<Vec<ObjectId>> {
    let commit = repo.find_commit(id).map_err(fail)?;
    Ok(commit
        .parent_ids()
        .map(|p| p.detach())
        .filter(|p| repo.has_object(p))
        .collect())
}
/// `starts` and every version here that they descend from.
fn ancestors(
    repo: &gix::Repository,
    starts: impl IntoIterator<Item = ObjectId>,
) -> Result<HashSet<ObjectId>> {
    let mut seen = HashSet::new();
    let mut next: Vec<ObjectId> = starts.into_iter().collect();
    while let Some(id) = next.pop() {
        if seen.insert(id) {
            next.extend(parents(repo, id)?);
        }
    }
    Ok(seen)
}
/// `tree` without the Store marker at its top (older versions hold it).
fn without_marker(repo: &gix::Repository, tree: ObjectId) -> Result<ObjectId> {
    let object = repo.find_object(tree).map_err(fail)?;
    let decoded =
        gix::objs::TreeRef::from_bytes(&object.data, gix::hash::Kind::Sha1).map_err(fail)?;
    if !decoded.entries.iter().any(|e| e.filename == STORE_MARKER) {
        return Ok(tree);
    }
    let mut owned = gix::objs::Tree::from(decoded);
    owned.entries.retain(|e| e.filename != STORE_MARKER);
    let mut buf = Vec::new();
    gix::objs::WriteTo::write_to(&owned, &mut buf)?;
    gix::objs::compute_hash(gix::hash::Kind::Sha1, Kind::Tree, &buf).map_err(fail)
}
/// The tree of a version, or the tree itself.
fn tree_of(repo: &gix::Repository, id: ObjectId) -> Result<ObjectId> {
    let object = repo.find_object(id).map_err(fail)?;
    Ok(object.peel_to_tree().map_err(fail)?.id)
}
fn version(repo: &gix::Repository, id: ObjectId) -> Result<Version> {
    let commit = repo.find_commit(id).map_err(fail)?;
    let decoded = commit.decode().map_err(fail)?;
    let author = decoded.author().map_err(fail)?;
    Ok(Version {
        id,
        tree: decoded.tree(),
        parent: decoded.parents().next().filter(|p| repo.has_object(p)),
        author: author.name.to_string(),
        local: author.email.ends_with(b"@local.powermove"),
        agent: author.email == AGENT,
        time: author.seconds(),
        message: repo::said(decoded.message).to_str_lossy().into_owned(),
    })
}
/// Stores `files` as a tree. What the history already has is hashed but
/// never compressed or written again.
fn put_tree(repo: &gix::Repository, files: &Files) -> Result<ObjectId> {
    let (tree, new) = tree_objects(repo, files)?;
    pack::loose(repo, &new)?;
    Ok(tree)
}
/// The tree `files` make, with the objects the history doesn't have yet.
fn tree_objects<'a>(
    repo: &'a gix::Repository,
    files: &'a Files,
) -> Result<(ObjectId, Vec<pack::New<'a>>)> {
    #[derive(Default)]
    struct Dir<'a> {
        files: BTreeMap<&'a str, &'a File>,
        dirs: BTreeMap<&'a str, Dir<'a>>,
    }
    let mut top = Dir::default();
    for (path, file) in files {
        let mut parts: Vec<&str> = path.split('/').collect();
        let name = parts.pop().expect("a file name");
        let mut dir = &mut top;
        for part in parts {
            dir = dir.dirs.entry(part).or_default();
        }
        dir.files.insert(name, file);
    }
    struct Objects<'a> {
        repo: &'a gix::Repository,
        seen: HashSet<ObjectId>,
        new: Vec<pack::New<'a>>,
    }
    impl<'a> Objects<'a> {
        fn add(&mut self, kind: gix::object::Kind, data: Cow<'a, [u8]>) -> Result<ObjectId> {
            let id =
                gix::objs::compute_hash(self.repo.object_hash(), kind, &data).map_err(fail)?;
            if self.seen.insert(id) && !self.repo.has_object(id) {
                self.new.push(pack::New { id, kind, data });
            }
            Ok(id)
        }
        fn dir(&mut self, dir: &Dir<'a>) -> Result<ObjectId> {
            let mut tree = gix::objs::Tree::empty();
            for (name, file) in &dir.files {
                let oid = self.add(gix::object::Kind::Blob, Cow::Borrowed(&file.data))?;
                let kind = if file.executable {
                    EntryKind::BlobExecutable
                } else {
                    EntryKind::Blob
                };
                tree.entries.push(Entry {
                    mode: kind.into(),
                    filename: BString::from(*name),
                    oid,
                });
            }
            for (name, sub) in &dir.dirs {
                let oid = self.dir(sub)?;
                tree.entries.push(Entry {
                    mode: EntryKind::Tree.into(),
                    filename: BString::from(*name),
                    oid,
                });
            }
            tree.entries.sort();
            let mut buf = Vec::new();
            gix::objs::WriteTo::write_to(&tree, &mut buf)?;
            self.add(gix::object::Kind::Tree, Cow::Owned(buf))
        }
    }
    let mut objects = Objects {
        repo,
        seen: HashSet::new(),
        new: vec![],
    };
    let tree = objects.dir(&top)?;
    Ok((tree, objects.new))
}
/// The files of a tree. The Store marker older versions hold is left out.
/// Every object read is hashed again: a file that isn't what its id says
/// is never handed on.
fn read_tree(repo: &gix::Repository, id: ObjectId, prefix: &str, out: &mut Files) -> Result<()> {
    read_tree_within(repo, id, prefix, out, LIMITS)
}
fn read_tree_within(
    repo: &gix::Repository,
    id: ObjectId,
    prefix: &str,
    out: &mut Files,
    limits: Limits,
) -> Result<()> {
    walk_tree(&|id| checked(repo, id), id, prefix, out, limits)
}
/// An object, which has to be what its id says.
fn checked(repo: &gix::Repository, id: ObjectId) -> Result<(Kind, Vec<u8>)> {
    let object = repo.find_object(id).map_err(fail)?;
    let hash = gix::objs::compute_hash(gix::hash::Kind::Sha1, object.kind, &object.data).map_err(fail)?;
    if hash != id {
        return Err(fail("damaged object"));
    }
    Ok((object.kind, object.detach().data))
}
/// The files of a tree whose objects `find` gives, within `limits` however often the tree repeats a folder: expanded bytes, paths
/// and depth are all counted.
fn walk_tree(
    find: &dyn Fn(ObjectId) -> Result<(Kind, Vec<u8>)>,
    id: ObjectId,
    prefix: &str,
    out: &mut Files,
    limits: Limits,
) -> Result<()> {
    walk_within(find, id, prefix, 0, out, &mut 0, limits)
}
fn walk_within(
    find: &dyn Fn(ObjectId) -> Result<(Kind, Vec<u8>)>,
    id: ObjectId,
    prefix: &str,
    depth: usize,
    out: &mut Files,
    total: &mut u64,
    limits: Limits,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(too_large());
    }
    let (kind, body) = find(id)?;
    if kind != Kind::Tree {
        return Err(fail("not a folder"));
    }
    let decoded = gix::objs::TreeRef::from_bytes(&body, gix::hash::Kind::Sha1).map_err(fail)?;
    for entry in decoded.entries {
        let name = entry.filename.to_str_lossy();
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(Error("The history holds an invalid file name.".into()));
        }
        let path = format!("{prefix}{name}");
        if path == STORE_MARKER {
            continue;
        }
        match entry.mode.kind() {
            EntryKind::Tree => walk_within(
                find,
                entry.oid.to_owned(),
                &format!("{path}/"),
                depth + 1,
                out,
                total,
                limits,
            )?,
            EntryKind::Blob | EntryKind::BlobExecutable => {
                if out.len() >= limits.files {
                    return Err(too_large());
                }
                let (_, data) = find(entry.oid.to_owned())?;
                *total += data.len() as u64;
                if *total > limits.total {
                    return Err(too_large());
                }
                out.insert(
                    path,
                    File {
                        data,
                        executable: entry.mode.kind() == EntryKind::BlobExecutable,
                    },
                );
            }
            _ => {}
        }
    }
    Ok(())
}

/// What one pass over a profile's extensions did.
#[derive(Debug, Default)]
pub struct Report {
    pub extensions: usize,
    pub recorded: usize,
    pub failed: Vec<(String, String)>,
    pub elapsed: Duration,
}

/// Extension folders by id across `roots`, later roots winning, as the app
/// loads them. Hidden folders (installs in progress, the archive) are skipped.
pub fn folders(roots: &[PathBuf]) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    for root in roots {
        for entry in fs::read_dir(root).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let is_dir = fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_dir());
            if is_dir && extension_id(&name) {
                out.insert(name, entry.path());
            }
        }
    }
    out
}
/// The extension id rule (a-z, 0-9, -; 2–64 chars).
pub fn extension_id(s: &str) -> bool {
    (2..=64).contains(&s.len())
        && (s.as_bytes()[0].is_ascii_lowercase() || s.as_bytes()[0].is_ascii_digit())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Records every extension in `roots` whose files differ from its newest
/// version: one without history gets its first version as it is (`first`),
/// later differences are the person's (`edit`). Safe to repeat and to
/// interrupt; never writes in a folder.
pub fn sync(
    history: &History,
    roots: &[PathBuf],
    first: (&Author, &str),
    edit: (&Author, &str),
) -> Report {
    let started = Instant::now();
    let mut report = Report::default();
    for (id, folder) in folders(roots) {
        report.extensions += 1;
        let key = key(&folder, &id);
        let _guard = match history.lock() {
            Ok(guard) => guard,
            Err(e) => {
                report.failed.push((id, e.0));
                continue;
            }
        };
        let (author, message) = match history.head(&key) {
            Ok(None) => first,
            _ => edit,
        };
        match history.record(&key, &folder, author, message) {
            Ok(Some(_)) => report.recorded += 1,
            Ok(None) => {}
            Err(e) => report.failed.push((id, e.0)),
        }
    }
    report.elapsed = started.elapsed();
    report
}

#[cfg(test)]
mod lines_tests;
#[cfg(test)]
mod tests;
