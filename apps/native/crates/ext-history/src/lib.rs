//! Local history for every extension folder, recording only. Each extension
//! (owner + id) has its own repository in
//! `<profile>/extension-history/<owner>~<id>`, with the extension folder as its
//! work tree. This crate only reads extension folders and writes only inside
//! `extension-history/`: it never creates, changes, moves or deletes anything
//! in an extension folder, so Store uploads, `.pmv` bundles and the hot-reload
//! watcher never see it. A developer's own `.git` is ignored like
//! `node_modules`: never read, written or committed to.
//!
//! Only objects, trees, commits and one branch are used (no index, no checkout,
//! no network). People never see these words: the app says "history",
//! "version" and "undo".
pub use gix::ObjectId;
use gix::{
    bstr::{BString, ByteSlice},
    objs::tree::{Entry, EntryKind},
};
use std::{
    collections::BTreeMap,
    fs,
    os::fd::AsRawFd,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod merge;

/// The profile folder that holds every extension's history.
pub const FOLDER: &str = "extension-history";
/// A Store install's marker, whose `repoId` names the extension's owner.
pub const STORE_MARKER: &str = ".powermove-store.json";
const BRANCH: &str = "refs/heads/main";
/// Files larger than this are build or media output, not source.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// An extension bigger than this is not recorded (it is still loaded).
const MAX_TOTAL: u64 = 256 * 1024 * 1024;
/// Files an extension may have and still be recorded.
const MAX_FILES: usize = 20_000;

/// Names that are never recorded and never touched, at any depth: a
/// developer's own repository, installed packages and Finder litter. Compared
/// ignoring case, as this Mac's filesystem does (`.GIT` is `.git`).
pub fn ignored(name: &str) -> bool {
    [".git", "node_modules", ".ds_store"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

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
        Self(e.to_string())
    }
}
/// History storage errors never reach people or agents in its own words.
fn fail(_: impl std::fmt::Display) -> Error {
    Error("The extension's history couldn't be read or saved. Nothing was changed.".into())
}
pub type Result<T> = std::result::Result<T, Error>;

/// Held while a history is written: one per profile, across every process
/// (the app, a headless host) and thread, so two recorders never interleave.
pub struct Lock(#[allow(dead_code)] fs::File);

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
            email: "agent@local.powermove".into(),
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

/// One source file of an extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub data: Vec<u8>,
    pub executable: bool,
}
/// An extension's source files by relative path.
pub type Files = BTreeMap<String, File>;

/// Runs a history step so that nothing in it, not even a panic, reaches the
/// change it observes. History is best effort; the change always wins.
pub fn quietly<T>(step: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(step)).ok()
}

/// The source files of `folder`: ignored names, links, special files and
/// oversized files are left out. A missing folder has no files.
pub fn read_folder(folder: &Path) -> Result<Files> {
    fn walk(dir: &Path, prefix: &str, out: &mut Files, total: &mut u64) -> Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if ignored(&name) {
                continue;
            }
            let path = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                walk(&entry.path(), &format!("{path}/"), out, total)?;
            } else if meta.is_file() && meta.len() <= MAX_FILE {
                *total += meta.len();
                if *total > MAX_TOTAL || out.len() >= MAX_FILES {
                    return Err(Error(
                        "This extension is too large to keep a history of.".into(),
                    ));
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

/// The owner + id an extension folder's history is kept under: a Store install
/// belongs to its Store listing, anything else to this Mac.
pub fn key(folder: &Path, id: &str) -> String {
    let owner = fs::read(folder.join(STORE_MARKER))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["repoId"].as_str().map(str::to_owned))
        .map(|repo| {
            let safe: String = repo
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(80)
                .collect();
            format!("store-{safe}")
        })
        .unwrap_or_else(|| "local".into());
    format!("{owner}~{id}")
}

/// One recorded version.
#[derive(Clone, Debug)]
pub struct Version {
    pub id: ObjectId,
    pub tree: ObjectId,
    pub parent: Option<ObjectId>,
    pub author: String,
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
        fs::create_dir_all(&self.root)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.root.join(".lock"))?;
        // SAFETY: flock on a descriptor this function owns.
        while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
        Ok(Lock(file))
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
    fn open(&self, key: &str) -> Result<Option<gix::Repository>> {
        let dir = self.dir(key);
        if !dir.join("HEAD").is_file() {
            return Ok(None);
        }
        gix::open_opts(&dir, gix::open::Options::isolated())
            .map(Some)
            .map_err(fail)
    }
    /// Opens the history, making it first if needed. A history made halfway
    /// (the app quit during it) is made again: it is built in a hidden folder
    /// and only renamed into place once whole.
    fn repo(&self, key: &str, folder: &Path) -> Result<gix::Repository> {
        if let Some(repo) = self.open(key)? {
            self.point_at(&repo, folder)?;
            return Ok(repo);
        }
        let dir = self.dir(key);
        if fs::symlink_metadata(&dir).is_ok() {
            // An existing history is never replaced, whatever state it is in.
            return Err(fail("unreadable history"));
        }
        fs::create_dir_all(&self.root)?;
        let making = self.root.join(format!(".{key}.making"));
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
        fs::rename(&making, &dir)?;
        gix::open_opts(&dir, gix::open::Options::isolated()).map_err(fail)
    }
    /// The work tree the history names follows the folder (it moves when a
    /// shipped-app extension is first changed here, or the profile moves).
    fn point_at(&self, repo: &gix::Repository, folder: &Path) -> Result<()> {
        let path = repo.git_dir().join("config");
        let want = config(folder);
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
    /// Versions newest first, following each first parent, at most `limit`.
    pub fn log(&self, key: &str, limit: usize) -> Result<Vec<Version>> {
        let Some(repo) = self.open(key)? else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        let mut next = head_id(&repo)?;
        while let Some(id) = next {
            if out.len() == limit {
                break;
            }
            let v = version(&repo, id)?;
            next = v.parent;
            out.push(v);
        }
        Ok(out)
    }
    /// The files a version's tree holds.
    pub fn files(&self, key: &str, tree: ObjectId) -> Result<Files> {
        let repo = self
            .open(key)?
            .ok_or_else(|| Error("This extension has no history.".into()))?;
        let mut out = Files::new();
        read_tree(&repo, tree, "", &mut out)?;
        Ok(out)
    }
    /// Stores `files` and returns their tree, without recording a version.
    pub fn store(&self, key: &str, folder: &Path, files: &Files) -> Result<ObjectId> {
        let repo = self.repo(key, folder)?;
        write_tree(&repo, files)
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
        let repo = self.repo(key, folder)?;
        let parent = head_id(&repo)?;
        if !always
            && let Some(parent) = parent
            && version(&repo, parent)?.tree == tree
        {
            return Ok(None);
        }
        let signature = gix::actor::Signature {
            name: author.name.as_str().into(),
            email: author.email.as_str().into(),
            time: gix::date::Time::now_local_or_utc(),
        };
        let app = gix::actor::Signature {
            time: signature.time,
            ..signature_of(&Author::app())
        };
        let (mut a, mut c) = (Default::default(), Default::default());
        let id = repo
            .commit_as(
                app.to_ref(&mut c),
                signature.to_ref(&mut a),
                BRANCH,
                message,
                tree,
                parent,
            )
            .map_err(fail)?;
        Ok(Some(id.detach()))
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
}

impl History {
    /// After a change finished on disk, records each named extension as it now
    /// is (`(id, message)`; one that is gone records as removed), under the
    /// profile lock. Reads extension folders only.
    pub fn record_extensions(
        &self,
        roots: &[PathBuf],
        changes: &[(String, String)],
        author: &Author,
        always: bool,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let found = folders(roots);
        for (id, message) in changes.iter().filter(|(id, _)| extension_id(id)) {
            if let Some(folder) = found.get(id) {
                let key = key(folder, id);
                let tree = self.store(&key, folder, &read_folder(folder)?)?;
                self.commit(&key, folder, tree, author, message, always)?;
                continue;
            }
            let gone = roots.last().map(|r| r.join(id)).unwrap_or_default();
            for key in self.keys() {
                if key.rsplit_once('~').map(|(_, k)| k) != Some(id.as_str()) {
                    continue;
                }
                let empty = self.store(&key, &gone, &Files::new())?;
                if self.head(&key)?.is_some_and(|v| v.tree != empty) {
                    self.commit(&key, &gone, empty, author, message, always)?;
                }
            }
        }
        Ok(())
    }
}

fn config(folder: &Path) -> String {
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
    Ok(repo
        .try_find_reference(BRANCH)
        .map_err(fail)?
        .and_then(|r| r.target().try_id().map(ToOwned::to_owned)))
}
fn version(repo: &gix::Repository, id: ObjectId) -> Result<Version> {
    let commit = repo.find_commit(id).map_err(fail)?;
    let decoded = commit.decode().map_err(fail)?;
    let author = decoded.author().map_err(fail)?;
    Ok(Version {
        id,
        tree: decoded.tree(),
        parent: decoded.parents().next(),
        author: author.name.to_string(),
        time: author.seconds(),
        message: decoded.message.to_str_lossy().into_owned(),
    })
}
/// Stores a blob unless the history already has it (a repeated pass hashes
/// but never compresses or writes again).
fn put(repo: &gix::Repository, data: &[u8]) -> Result<ObjectId> {
    let id =
        gix::objs::compute_hash(repo.object_hash(), gix::object::Kind::Blob, data).map_err(fail)?;
    if !repo.has_object(id) {
        repo.write_blob(data).map_err(fail)?;
    }
    Ok(id)
}
fn write_tree(repo: &gix::Repository, files: &Files) -> Result<ObjectId> {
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
    fn write(repo: &gix::Repository, dir: &Dir<'_>) -> Result<ObjectId> {
        let mut tree = gix::objs::Tree::empty();
        for (name, file) in &dir.files {
            let oid = put(repo, &file.data)?;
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
            let oid = write(repo, sub)?;
            tree.entries.push(Entry {
                mode: EntryKind::Tree.into(),
                filename: BString::from(*name),
                oid,
            });
        }
        tree.entries.sort();
        let mut buf = Vec::new();
        gix::objs::WriteTo::write_to(&tree, &mut buf)?;
        let id = gix::objs::compute_hash(repo.object_hash(), gix::object::Kind::Tree, &buf)
            .map_err(fail)?;
        if !repo.has_object(id) {
            repo.write_object(&tree).map_err(fail)?;
        }
        Ok(id)
    }
    write(repo, &top)
}
fn read_tree(repo: &gix::Repository, id: ObjectId, prefix: &str, out: &mut Files) -> Result<()> {
    let tree = repo.find_tree(id).map_err(fail)?;
    let decoded = tree.decode().map_err(fail)?.to_owned();
    for entry in decoded.entries {
        let name = entry.filename.to_str_lossy();
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            return Err(Error("The history holds an invalid file name.".into()));
        }
        let path = format!("{prefix}{name}");
        match entry.mode.kind() {
            EntryKind::Tree => read_tree(repo, entry.oid, &format!("{path}/"), out)?,
            EntryKind::Blob | EntryKind::BlobExecutable => {
                let blob = repo.find_object(entry.oid).map_err(fail)?;
                out.insert(
                    path,
                    File {
                        data: blob.data.clone(),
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
mod tests;
