//! Originals of a shared project that no push has confirmed yet. A linked
//! original lives on the person's disk, where they can replace or delete it;
//! a version that names it would then have nothing to send. So the bytes are
//! kept here until the cloud has them. A project that isn't shared keeps
//! none: its originals stay where they are and cost nothing.
use crate::{Error, ProjectHistory, Result, storage};
use pm_ext_history::{ObjectId, repo::Repo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// A project's `pending-media/` folder.
pub struct PendingMedia<'a>(pub(crate) &'a ProjectHistory);

/// What keeping an original did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pinned {
    /// Kept now. `shared`: the disk holds the bytes once (a clone).
    Kept { shared: bool },
    /// Kept already.
    Already,
    /// The project isn't shared: nothing is kept.
    NotShared,
}

/// Held from before a save keeps an original until its version names it.
pub(crate) struct Saving(#[allow(dead_code)] fs::File);

/// How long a push waits for the saves being made into versions before it
/// leaves every original to the next push.
const SAVES: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 10 });

pub(crate) fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl PendingMedia<'_> {
    fn dir(&self) -> PathBuf {
        self.0.dir().join("pending-media")
    }
    /// The kept copy of the original whose SHA-256 is `sha256`.
    pub fn path(&self, sha256: &str) -> Option<PathBuf> {
        let path = self.dir().join(sha256);
        (is_hash(sha256) && path.is_file()).then_some(path)
    }
    /// Keeps the bytes of `source`, which must hash to `sha256`. The copy is
    /// a clone where the disk can share it, and is what gets hashed, so an
    /// original changed meanwhile is never kept under a hash it hasn't.
    pub fn pin(&self, sha256: &str, source: &Path) -> Result<Pinned> {
        self.keep(sha256, |to| bring(source, to))
    }
    /// The SHA-256 and length of each of `sources`, linked originals no
    /// version has named yet, whose bytes are kept as [`PendingMedia::pin`]
    /// keeps them. A file unchanged since it was last read here is not read
    /// again. `None` when the project isn't shared.
    pub fn pin_new(&self, sources: &[PathBuf]) -> Result<Option<Vec<(String, u64)>>> {
        if self.0.sidecar()?.cloud_project.is_none() {
            return Ok(None);
        }
        let mut known = self.hashed();
        let mut out = vec![];
        let mut read = false;
        let pinned = sources.iter().try_for_each(|source| {
            let stamp = Stamp::of(source)?;
            let size = stamp.size;
            let sha256 = match known.get(source).filter(|(at, _)| *at == stamp) {
                Some((_, sha256)) => {
                    self.pin(sha256, source)?;
                    sha256.clone()
                }
                None => {
                    let sha256 = self.bring_new(source, &stamp)?;
                    known.insert(source.clone(), (stamp, sha256.clone()));
                    read = true;
                    sha256
                }
            };
            out.push((sha256, size));
            Ok(())
        });
        if read {
            let list = serde_json::to_vec(&known).map_err(storage)?;
            crate::write_whole(&self.hashed_list(), &list)?;
        }
        pinned.map(|()| Some(out))
    }
    /// Copies `source`, still as `stamp` says, in under its hash.
    fn bring_new(&self, source: &Path, stamp: &Stamp) -> Result<String> {
        fs::create_dir_all(self.dir())?;
        let bringing = bringing(&self.dir(), "new");
        let kept = (|| -> Result<String> {
            bring(source, &bringing)?;
            let sha256 = hash(&bringing)?;
            // Changed while it was read: these bytes are nobody's file.
            if Stamp::of(source)? != *stamp {
                return Err(Error::MediaChanged);
            }
            fs::File::open(&bringing)?.sync_all()?;
            fs::rename(&bringing, self.dir().join(&sha256))?;
            Ok(sha256)
        })();
        if kept.is_err() {
            let _ = fs::remove_file(&bringing);
        }
        kept
    }
    fn hashed_list(&self) -> PathBuf {
        self.0.dir().join("hashed.json")
    }
    /// The linked originals read here, as they were then.
    fn hashed(&self) -> BTreeMap<PathBuf, (Stamp, String)> {
        let bytes = fs::read(self.hashed_list()).unwrap_or_default();
        serde_json::from_slice(&bytes).unwrap_or_default()
    }
    /// The person's own files the project links to or did, by hash: those
    /// still as they were when they were read.
    pub fn linked(&self) -> BTreeMap<String, PathBuf> {
        let unchanged = |(path, (stamp, sha256)): (PathBuf, (Stamp, String))| {
            Stamp::of(&path).is_ok_and(|now| now == stamp).then_some((sha256, path))
        };
        self.hashed().into_iter().filter_map(unchanged).collect()
    }
    /// Keeps `length` bytes at `offset` of the project file `source`: media
    /// inside it that its next save may leave out.
    pub fn pin_embedded(
        &self,
        sha256: &str,
        source: &fs::File,
        offset: u64,
        length: u64,
    ) -> Result<Pinned> {
        self.keep(sha256, |to| cut_out(source, offset, length, to))
    }
    fn keep(
        &self,
        sha256: &str,
        bring: impl FnOnce(&Path) -> std::io::Result<bool>,
    ) -> Result<Pinned> {
        if !is_hash(sha256) {
            return Err(storage("not a hash"));
        }
        if self.0.sidecar()?.cloud_project.is_none() {
            return Ok(Pinned::NotShared);
        }
        keep_in(&self.dir(), sha256, bring)
    }
    fn saves(&self) -> Result<fs::File> {
        let mut open = fs::OpenOptions::new();
        open.create(true).truncate(false).read(true).write(true);
        Ok(open.open(self.0.dir().join(".saving"))?)
    }
    /// Keeps [`PendingMedia::release_sent`], in any process, from taking what
    /// a save keeps before its version names it. `None` when the project
    /// isn't shared.
    pub(crate) fn saving(&self) -> Result<Option<Saving>> {
        if self.0.sidecar()?.cloud_project.is_none() {
            return Ok(None);
        }
        let file = self.saves()?;
        flock(&file, libc::LOCK_SH)?;
        Ok(Some(Saving(file)))
    }
    /// Waits, before anything else is held, until no save is being made into
    /// a version. `None` when one still is.
    fn no_saves(&self) -> Result<Option<fs::File>> {
        let (file, until) = (self.saves()?, Instant::now() + SAVES);
        while !flock(&file, libc::LOCK_EX | libc::LOCK_NB)? {
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Some(file))
    }
    /// Lets go of every original the cloud has: what no version of any branch
    /// since the cloud's newest names. Call it after a push is confirmed
    /// ([`ProjectHistory::set_cloud_head`]). Returns how many went: none while
    /// a save is being made into a version, which the next push makes up for.
    pub fn release_sent(&self) -> Result<usize> {
        if !self.dir().is_dir() {
            return Ok(0);
        }
        let Some(_no_saves) = self.no_saves()? else {
            return Ok(0);
        };
        let _held = self.0.lock()?;
        let kept: Vec<_> = match fs::read_dir(self.dir()) {
            Ok(entries) => entries.flatten().collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e.into()),
        };
        let mut unsent = self.unsent()?;
        unsent.extend(self.0.small_to_name()?);
        let mut gone = 0;
        for entry in kept {
            let name = entry.file_name().to_string_lossy().into_owned();
            // A copy being brought in belongs to whoever is bringing it.
            if is_hash(&name) && !unsent.contains(&name) {
                fs::remove_file(entry.path())?;
                gone += 1;
            }
        }
        Ok(gone)
    }
    /// The originals every version not in the cloud yet names, by hash, on
    /// all branches: what their pushes send.
    pub fn unsent(&self) -> Result<BTreeSet<String>> {
        let (mut out, mut read) = (BTreeSet::new(), HashSet::new());
        for (newest, sent) in self.0.made_here()? {
            named_since(&self.0.existing()?, newest, sent, &mut read, &mut out)?;
        }
        Ok(out)
    }
}

/// False when `how` says not to wait and another holds it.
pub(crate) fn flock(file: &fs::File, how: i32) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    loop {
        // SAFETY: a descriptor `file` owns.
        if unsafe { libc::flock(file.as_raw_fd(), how) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            std::io::ErrorKind::Interrupted => {}
            std::io::ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(error),
        }
    }
}

/// Adds every original named by the versions from `head` back to `sent`, but
/// for the files `read` already.
fn named_since(
    repo: &Repo,
    head: ObjectId,
    sent: Option<ObjectId>,
    read: &mut HashSet<ObjectId>,
    out: &mut BTreeSet<String>,
) -> Result<()> {
    for commit in repo.since(Some(head), sent)? {
        for (path, blob) in repo.entries(commit)? {
            if names_media(&path) && read.insert(blob) {
                hashes(&repo.blob(blob)?, out);
            }
        }
    }
    Ok(())
}
/// Whether a shared file can name an original.
fn names_media(path: &str) -> bool {
    path.starts_with("assets/") || path.starts_with("comments/") || path == "media-versions.json"
}
/// The hashes a shared file names: every `sha256` member that is one.
pub(crate) fn hashes(json: &[u8], out: &mut BTreeSet<String>) {
    fn walk(value: &serde_json::Value, out: &mut BTreeSet<String>) {
        match value {
            serde_json::Value::Object(members) => {
                for (key, value) in members {
                    match value.as_str() {
                        Some(hash) if key == "sha256" && is_hash(hash) => {
                            out.insert(hash.to_owned());
                        }
                        _ => walk(value, out),
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    if let Ok(value) = serde_json::from_slice(json) {
        walk(&value, out);
    }
}

/// What tells that a file wasn't changed since it was read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    fn of(path: &Path) -> std::io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            size: meta.size(),
            inode: meta.ino(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

/// A name in `dir` for a copy being made: one per process and thread, since
/// two saves may keep the same file.
fn bringing(dir: &Path, of: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!(".{of}.{}-{n}", std::process::id()))
}
/// Keeps in `dir`, under its hash, the file `bring` writes where it is told:
/// whole and hashing to `sha256`, or not at all.
pub(crate) fn keep_in(
    dir: &Path,
    sha256: &str,
    bring: impl FnOnce(&Path) -> std::io::Result<bool>,
) -> Result<Pinned> {
    let to = dir.join(sha256);
    if to.is_file() {
        return Ok(Pinned::Already);
    }
    fs::create_dir_all(dir)?;
    let bringing = bringing(dir, sha256);
    let kept = (|| {
        let shared = bring(&bringing)?;
        if hash(&bringing)? != sha256 {
            return Err(Error::MediaChanged);
        }
        fs::File::open(&bringing)?.sync_all()?;
        fs::rename(&bringing, &to)?;
        Ok(Pinned::Kept { shared })
    })();
    if kept.is_err() {
        let _ = fs::remove_file(&bringing);
    }
    kept
}
/// Writes `length` bytes at `offset` of `source` to `to`. Never shared.
pub(crate) fn cut_out(
    source: &fs::File,
    offset: u64,
    length: u64,
    to: &Path,
) -> std::io::Result<bool> {
    use std::os::unix::fs::FileExt;
    let mut out = fs::File::create(to)?;
    let mut buffer = vec![0; 1 << 20];
    let mut done = 0;
    while done < length {
        let n = buffer.len().min((length - done) as usize);
        source.read_exact_at(&mut buffer[..n], offset + done)?;
        std::io::Write::write_all(&mut out, &buffer[..n])?;
        done += n as u64;
    }
    Ok(false)
}

/// Copies `from` to `to`, sharing the bytes where the disk can. Whether it
/// did.
pub(crate) fn bring(from: &Path, to: &Path) -> std::io::Result<bool> {
    let shared = clone(from, to)?;
    if !shared {
        fs::copy(from, to)?;
    }
    Ok(shared)
}
/// Clones `from` to `to` so both share their bytes. False where the disk
/// can't.
#[cfg(target_os = "macos")]
fn clone(from: &Path, to: &Path) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes());
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: two NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EXDEV | libc::ENOTSUP) => Ok(false),
        _ => Err(error),
    }
}
/// Clones `from` to `to` so both share their bytes. False where the disk
/// can't (ext4), with nothing left at `to`.
#[cfg(not(target_os = "macos"))]
fn clone(from: &Path, to: &Path) -> std::io::Result<bool> {
    use std::os::fd::AsRawFd;
    let source = fs::File::open(from)?;
    let copy = fs::File::create_new(to)?;
    // SAFETY: two open files that outlive the call.
    if unsafe { libc::ioctl(copy.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } == 0 {
        fs::set_permissions(to, source.metadata()?.permissions())?;
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    fs::remove_file(to)?;
    match error.raw_os_error() {
        Some(libc::EXDEV | libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL) => Ok(false),
        _ => Err(error),
    }
}
pub(crate) fn hash(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            n => hasher.update(&buffer[..n]),
        }
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
