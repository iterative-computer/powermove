//! Writes to an extension folder that a crash can't leave half done. The new
//! folder is staged beside the live one under a name of its own, the two
//! trade places in one step (so a reader sees the old folder or the new one,
//! never neither), and a small journal under the profile names each step:
//! staged, swapped, committed. A write cut off anywhere is finished or undone
//! on the next launch ([`recover`]), before anything reads the folders. The
//! folder it replaces goes to the archive, never away, and so does a new
//! folder that was live and changed since it was staged (someone may have
//! saved in it): only an untouched one is removed when a write is undone.
//!
//! Every writer holds the profile's history lock
//! ([`pm_ext_history::History::lock`]) from its first read of the folder to
//! the end of the write: Store installs, updates and uninstalls, fork
//! updates, Restore, publishing's manifest write and the recorder.
use crate::StoreAuthority;
use pm_ext_history::{Author, History, Lock, ObjectId};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Inside the history folder, beside the lock (dot names are no history).
const JOURNAL: &str = ".journal";

/// What makes a write count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Commit {
    /// The swap itself (Restore, a fork following its built-in, a local
    /// extension's delete).
    Swap,
    /// The kernel's Store record naming this release, after the swap.
    Release(String),
    /// The kernel's Store record with nothing active, after the folder left.
    Removed,
}

/// Who a version recorded after a write is by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Store,
    Person,
    App,
}
impl Who {
    fn author(self) -> Author {
        match self {
            Self::Store => Author::store(),
            Self::Person => Author::person(None),
            Self::App => Author::app(),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Person => "person",
            Self::App => "app",
        }
    }
    fn from_name(name: &str) -> Self {
        match name {
            "store" => Self::Store,
            "app" => Self::App,
            _ => Self::Person,
        }
    }
}

/// The history a write finishes with once it counts. Each step is safe to
/// repeat, so a write finished on the next launch does it once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct After {
    pub key: String,
    /// `refs/tags/<version>` for a release.
    pub tag: Option<(String, ObjectId)>,
    /// The Store's newest release (only ever forward).
    pub remote: Option<ObjectId>,
    /// The shipped built-in a fork follows.
    pub builtin: Option<ObjectId>,
    pub version: Option<Version>,
}
/// The newest version after a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Version {
    /// The folder as it now is (a folder that's gone records as removed).
    Folder {
        who: Who,
        message: String,
        always: bool,
    },
    /// While `main` is still `from` (what the write was planned against),
    /// `main` moves on to `commit` when it descends from `main`; otherwise
    /// this version of `tree` with `parents` (`from` first) is made.
    Release {
        commit: ObjectId,
        tree: ObjectId,
        parents: Vec<ObjectId>,
        from: Option<ObjectId>,
        who: Who,
        message: String,
    },
}

static NEXT: AtomicU64 = AtomicU64::new(1);
/// A name no other write uses, beside `<root>/<id>`.
fn unique(root: &Path, id: &str, what: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    root.join(format!(
        ".{id}.{what}-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
/// Where the live folder goes: `<root>/.archive/<id>-<seconds>[-n]` (the
/// archive folder itself is made when something goes in).
fn archive_place(root: &Path, id: &str) -> std::io::Result<PathBuf> {
    let archive = root.join(".archive");
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut place = archive.join(format!("{id}-{seconds}"));
    let mut n = 1;
    while fs::symlink_metadata(&place).is_ok() {
        place = archive.join(format!("{id}-{seconds}-{n}"));
        n += 1;
    }
    Ok(place)
}
/// A folder's identity on disk (device, inode), whatever it is named.
fn identity(path: &Path) -> Option<(u64, u64)> {
    fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_dir())
        .map(|m| (m.dev(), m.ino()))
}
fn sync_dir(path: &Path) {
    if let Ok(dir) = fs::File::open(path) {
        let _ = dir.sync_all();
    }
}
fn c_path(path: &Path) -> std::io::Result<std::ffi::CString> {
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("a path holds a NUL"))
}
/// `a` and `b` trade names in one step: nobody sees either name missing.
pub(crate) fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let (a, b) = (c_path(a)?, c_path(b)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Where a test stops a write as a crash would: nothing after it runs, not
/// even the undo, so the next launch's [`recover`] has to settle it.
#[cfg(test)]
pub(crate) mod crash {
    use std::cell::RefCell;
    thread_local!(static AT: RefCell<Option<&'static str>> = const { RefCell::new(None) });
    pub fn at(step: Option<&'static str>) {
        AT.with(|at| *at.borrow_mut() = step);
    }
    pub(super) fn here(step: &'static str) -> bool {
        AT.with(|at| *at.borrow() == Some(step))
    }
}
#[cfg(test)]
fn killed(step: &'static str) -> bool {
    crash::here(step)
}
#[cfg(not(test))]
fn killed(_: &'static str) -> bool {
    false
}
/// Stands for a process killed mid-write (tests only).
pub(crate) const KILLED: &str = "killed mid-write";
fn was_killed(error: &pm_runtime_v8::Error) -> bool {
    cfg!(test) && matches!(error, pm_runtime_v8::Error::Host(m) if m == KILLED)
}

/// One write to `<root>/<id>` in progress, journaled.
pub struct Write<'a> {
    history: &'a History,
    journal: PathBuf,
    root: PathBuf,
    id: String,
    staged: Option<PathBuf>,
    displaced: PathBuf,
    commit: Commit,
    new: Option<(u64, u64)>,
    old: Option<(u64, u64)>,
    /// [`pm_ext_history::stamp`] of the staged folder as filled: a new
    /// folder that still has it holds nobody's saves.
    stamp: Option<u64>,
    phase: &'static str,
    after: Option<After>,
}
/// A file-system failure while an extension's folder changes: the details
/// go to the log, and the person reads what it means for them.
pub fn unchanged(error: impl std::fmt::Display) -> pm_runtime_v8::Error {
    let error = error.to_string();
    if cfg!(test) && error == KILLED {
        return pm_runtime_v8::Error::Host(error);
    }
    eprintln!("[extensions] folder change failed: {error}");
    pm_runtime_v8::Error::Host(FILES_UNCHANGED.into())
}
pub const FILES_UNCHANGED: &str =
    "Its files on this Mac couldn’t be changed, so it was left as it was. Try again.";
/// How a write that counted ended.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finished {
    /// The folder and its history are what they should be.
    Recorded,
    /// The folder is what it should be, but its history couldn't be
    /// written: the journal stays, and the next launch tries again.
    HistoryPending,
}

/// A new folder for `<root>/<id>`, staged by `fill` in an empty folder of its
/// own, journaled before anything live changes. `None` stages nothing: the
/// folder is removed (uninstall, delete).
pub fn stage<'a>(
    history: &'a History,
    _held: &Lock,
    root: &Path,
    id: &str,
    commit: Commit,
    fill: Option<&dyn Fn(&Path) -> std::io::Result<()>>,
    after: Option<After>,
) -> std::io::Result<Write<'a>> {
    fs::create_dir_all(root)?;
    let target = root.join(id);
    let staged = match fill {
        Some(fill) => {
            let staged = unique(root, id, "stage");
            fs::create_dir(&staged)?;
            if let Err(error) = fill(&staged) {
                let _ = fs::remove_dir_all(&staged);
                return Err(error);
            }
            Some(staged)
        }
        None => None,
    };
    let journal = history.root().join(JOURNAL);
    fs::create_dir_all(&journal)?;
    let write = Write {
        history,
        journal: unique(&journal, id, "write").with_extension("json"),
        new: staged.as_deref().and_then(identity),
        stamp: staged.as_deref().map(pm_ext_history::stamp),
        old: identity(&target),
        root: root.to_owned(),
        id: id.to_owned(),
        staged,
        displaced: archive_place(root, id)?,
        commit,
        phase: "staged",
        after,
    };
    if let Err(error) = write.save() {
        if let Some(staged) = &write.staged {
            let _ = fs::remove_dir_all(staged);
        }
        return Err(error);
    }
    Ok(write)
}

impl Write<'_> {
    fn target(&self) -> PathBuf {
        self.root.join(&self.id)
    }
    fn save(&self) -> std::io::Result<()> {
        let ids = |v: &Option<(u64, u64)>| v.map(|(d, i)| json!([d, i]));
        let record = json!({
            "id": self.id, "root": self.root, "staged": self.staged,
            "displaced": self.displaced, "new": ids(&self.new), "old": ids(&self.old),
            "stamp": self.stamp,
            "phase": self.phase, "commit": match &self.commit {
                Commit::Swap => json!("swap"),
                Commit::Release(release) => json!({"release": release}),
                Commit::Removed => json!("removed"),
            },
            "after": self.after.as_ref().map(after_json),
        });
        let temporary = self.journal.with_extension("writing");
        fs::write(&temporary, format!("{record:#}\n"))?;
        fs::File::open(&temporary)?.sync_all()?;
        fs::rename(&temporary, &self.journal)?;
        sync_dir(self.journal.parent().unwrap_or(&self.journal));
        Ok(())
    }
    /// Puts the staged folder in place of the live one in one step (or the
    /// live one in the archive, for a removal). The folder it replaces goes
    /// to the archive with every file it had.
    fn swap(&mut self) -> pm_runtime_v8::Result<()> {
        self.swap_inner().map_err(unchanged)?;
        if killed("swapped") {
            return Err(pm_runtime_v8::Error::Host(KILLED.into()));
        }
        Ok(())
    }
    fn swap_inner(&mut self) -> std::io::Result<()> {
        let target = self.target();
        if self.old.is_some()
            && let Some(archive) = self.displaced.parent()
        {
            fs::create_dir_all(archive)?;
        }
        match (&self.staged, self.old) {
            (Some(staged), Some(_)) => {
                exchange(staged, &target)?;
                if killed("exchanged") {
                    return Err(std::io::Error::other(KILLED));
                }
                fs::rename(staged, &self.displaced)?;
            }
            (Some(staged), None) => fs::rename(staged, &target)?,
            (None, Some(_)) => fs::rename(&target, &self.displaced)?,
            (None, None) => {}
        }
        sync_dir(&self.root);
        self.phase = "swapped";
        self.save()
    }
    /// Swaps, then makes the change count with `commit` (one kernel write, or
    /// nothing for [`Commit::Swap`]), then finishes. `commit` is handed the
    /// folder that was replaced (`None` for a first install), so it can also
    /// refuse when that folder changed since it was read. A failure before
    /// the change counts undoes the swap, so a retry starts from the folder
    /// as it was; once it counts, the write is finished whatever follows.
    pub fn complete(
        mut self,
        held: &Lock,
        commit: impl FnOnce(Option<&Path>) -> pm_runtime_v8::Result<()>,
    ) -> pm_runtime_v8::Result<Finished> {
        let replaced = self.old.map(|_| self.displaced.clone());
        if let Err(error) = self.swap().and_then(|()| commit(replaced.as_deref())) {
            if !was_killed(&error) {
                self.undo();
            }
            return Err(error);
        }
        if let Err(error) = self.committed()
            && was_killed(&error)
        {
            return Err(error);
        }
        Ok(self.finish(held))
    }
    /// The change counts (the kernel took it): from here a crash finishes it.
    fn committed(&mut self) -> pm_runtime_v8::Result<()> {
        self.phase = "committed";
        self.save().map_err(unchanged)?;
        if killed("committed") {
            return Err(pm_runtime_v8::Error::Host(KILLED.into()));
        }
        Ok(())
    }
    /// Records the history the write ends with, then drops the journal.
    /// The write counts whatever happens here: when its history can't be
    /// written, the journal stays so the next launch finishes it.
    fn finish(self, held: &Lock) -> Finished {
        let recorded = self.after.as_ref().is_none_or(|after| {
            !killed("history")
                && pm_ext_history::quietly(|| {
                    finish_after(self.history, held, &self.root, &self.id, after)
                })
                .is_some_and(|done| done.is_ok())
        });
        if !recorded {
            return Finished::HistoryPending;
        }
        let _ = fs::remove_file(&self.journal);
        Finished::Recorded
    }
    /// Undoes the write: the live folder is the one from before again, and
    /// the staged one goes. A crash during the undo is undone on launch.
    fn undo(self) {
        if roll_back(
            &self.root,
            &self.id,
            &self.staged,
            &self.displaced,
            self.new,
            self.old,
            self.stamp,
        )
        .is_ok()
        {
            let _ = fs::remove_file(&self.journal);
        }
    }
}

fn after_json(after: &After) -> Value {
    let id = |id: &ObjectId| id.to_string();
    json!({
        "key": after.key,
        "tag": after.tag.as_ref().map(|(v, c)| json!([v, id(c)])),
        "remote": after.remote.as_ref().map(id),
        "builtin": after.builtin.as_ref().map(id),
        "version": after.version.as_ref().map(|v| match v {
            Version::Folder { who, message, always } =>
                json!({"folder": {"who": who.name(), "message": message, "always": always}}),
            Version::Release { commit, tree, parents, from, who, message } => json!({"release": {
                "commit": id(commit), "tree": id(tree),
                "parents": parents.iter().map(id).collect::<Vec<_>>(),
                "from": from.as_ref().map(id),
                "who": who.name(), "message": message}}),
        }),
    })
}
fn after_from(value: &Value) -> Option<After> {
    let id = |v: &Value| ObjectId::from_hex(v.as_str()?.as_bytes()).ok();
    let version = &value["version"];
    Some(After {
        key: value["key"].as_str()?.to_owned(),
        tag: value["tag"]
            .as_array()
            .and_then(|t| Some((t.first()?.as_str()?.to_owned(), id(t.get(1)?)?))),
        remote: id(&value["remote"]),
        builtin: id(&value["builtin"]),
        version: if let Some(f) = version.get("folder") {
            Some(Version::Folder {
                who: Who::from_name(f["who"].as_str()?),
                message: f["message"].as_str()?.to_owned(),
                always: f["always"] == true,
            })
        } else if let Some(r) = version.get("release") {
            Some(Version::Release {
                commit: id(&r["commit"])?,
                tree: id(&r["tree"])?,
                parents: r["parents"]
                    .as_array()?
                    .iter()
                    .map(id)
                    .collect::<Option<_>>()?,
                from: id(&r["from"]),
                who: Who::from_name(r["who"].as_str()?),
                message: r["message"].as_str()?.to_owned(),
            })
        } else {
            None
        },
    })
}
fn finish_after(
    history: &History,
    held: &Lock,
    root: &Path,
    id: &str,
    after: &After,
) -> pm_ext_history::Result<()> {
    let key = &after.key;
    if let Some((version, commit)) = &after.tag {
        history.set_tag(key, version, *commit)?;
    }
    if let Some(remote) = after.remote {
        history.set_remote_head(key, remote)?;
    }
    if let Some(builtin) = after.builtin {
        history.set_builtin_head(key, builtin)?;
    }
    match &after.version {
        Some(Version::Folder {
            who,
            message,
            always,
        }) if fs::symlink_metadata(root.join(id)).is_err() => {
            history.record_removed(key, &root.join(id), &who.author(), message, *always)
        }
        Some(Version::Folder {
            who,
            message,
            always,
        }) => history.record_extensions(
            held,
            &[root.to_owned()],
            &[(id.to_owned(), message.clone())],
            &who.author(),
            *always,
        ),
        Some(Version::Release {
            commit,
            tree,
            parents,
            from,
            who,
            message,
        }) => {
            let head = history.head(key)?.map(|v| v.id);
            // Done already (a write finished on launch), or History moved on
            // since: nothing again.
            if head == Some(*commit) || head != *from {
                return Ok(());
            }
            if history.fast_forward(key, *commit)? {
                return Ok(());
            }
            history.commit_with_parents(key, *tree, parents, &who.author(), message)?;
            Ok(())
        }
        None => Ok(()),
    }
}

/// Puts the folder from before back at `<root>/<id>`, wherever the write
/// stopped. The new folder is removed only while it is as it was staged;
/// one that changed (it was live, and someone saved in it) goes to the
/// archive. When the folder from before is nowhere, nothing moves: both
/// states stay as they are, and the write is left for recovery.
fn roll_back(
    root: &Path,
    id: &str,
    staged: &Option<PathBuf>,
    displaced: &Path,
    new: Option<(u64, u64)>,
    old: Option<(u64, u64)>,
    stamp: Option<u64>,
) -> std::io::Result<()> {
    let target = root.join(id);
    let at = |path: &Path| identity(path);
    if new.is_some() && at(&target) == new {
        // Where the old folder is now: beside it (swapped, not yet moved
        // to the archive), in the archive, or nowhere (a first install).
        let old_at = [staged.as_deref(), Some(displaced)]
            .into_iter()
            .flatten()
            .find(|p| old.is_some() && at(p) == old);
        match old_at {
            Some(old_at) => exchange(old_at, &target)?,
            None if old.is_some() => {
                return Err(std::io::Error::other(format!(
                    "the folder {id} replaced is missing; both are kept for recovery"
                )));
            }
            None => set_aside(root, id, &target, stamp)?,
        }
    } else if old.is_some() && at(&target).is_none() && at(displaced) == old {
        fs::rename(displaced, &target)?;
    }
    // The new folder, wherever it ended up, goes (or to the archive).
    for path in [staged.as_deref(), Some(displaced)].into_iter().flatten() {
        if new.is_some() && at(path) == new {
            set_aside(root, id, path, stamp)?;
        }
    }
    sync_dir(root);
    Ok(())
}
/// A new folder that is leaving: removed while it is exactly as staged,
/// otherwise kept in the archive (where it may already be).
fn set_aside(root: &Path, id: &str, folder: &Path, stamp: Option<u64>) -> std::io::Result<()> {
    if stamp.is_some_and(|stamp| pm_ext_history::stamp(folder) == stamp) {
        return fs::remove_dir_all(folder);
    }
    let archive = root.join(".archive");
    if folder.parent() == Some(archive.as_path()) {
        return Ok(());
    }
    fs::create_dir_all(&archive)?;
    fs::rename(folder, archive_place(root, id)?)
}
/// Takes a write that counted the rest of the way: the new folder in place,
/// the old one in the archive.
fn roll_forward(
    root: &Path,
    id: &str,
    staged: &Option<PathBuf>,
    displaced: &Path,
    new: Option<(u64, u64)>,
    old: Option<(u64, u64)>,
) -> std::io::Result<()> {
    let target = root.join(id);
    let at = |path: &Path| identity(path);
    match (staged, new) {
        (Some(staged), Some(_)) if at(&target) != new && at(staged) == new => {
            if at(&target).is_some() {
                exchange(staged, &target)?;
            } else {
                fs::rename(staged, &target)?;
            }
        }
        (None, None) if old.is_some() && at(&target) == old => fs::rename(&target, displaced)?,
        _ => {}
    }
    if let Some(staged) = staged
        && old.is_some()
        && at(staged) == old
    {
        fs::rename(staged, displaced)?;
    }
    sync_dir(root);
    Ok(())
}

/// Whether the change a journal describes counts.
fn counted(
    record: &Value,
    kernel: Option<&dyn StoreAuthority>,
    new: Option<(u64, u64)>,
) -> Option<bool> {
    let root = PathBuf::from(record["root"].as_str()?);
    let id = record["id"].as_str()?;
    let target = root.join(id);
    let commit = &record["commit"];
    if record["phase"] == "committed" {
        return Some(true);
    }
    if commit == "swap" {
        let old = (|| Some((record["old"][0].as_u64()?, record["old"][1].as_u64()?)))();
        return Some(if new.is_some() {
            identity(&target) == new
        } else {
            old.is_some() && identity(&target) != old
        });
    }
    // Only the kernel can say; without it, leave the journal for later.
    let kernel = kernel?;
    let active = kernel
        .state()
        .extensions
        .get(id)
        .and_then(|entry| entry.source.get(crate::store_kernel::SLOT))
        .map(|slot| pm_model::json::to_canonical_string(slot))
        .and_then(|slot| serde_json::from_str::<Value>(&slot).ok())
        .map(|slot| slot["active"].clone())
        .unwrap_or(Value::Null);
    if record["phase"] == "staged" {
        return Some(false);
    }
    Some(match commit.get("release").and_then(Value::as_str) {
        Some(release) => active["release_id"] == release,
        None => active.is_null(),
    })
}

/// Finishes or undoes every write a crash interrupted (for `id` only, when
/// given). Writes the kernel decides are left while no kernel is given.
/// Returns the extensions whose writes couldn't be settled (a folder went
/// missing, or their history couldn't be written): their journals stay, to
/// try again. Hold the lock.
pub fn recover(
    history: &History,
    held: &Lock,
    kernel: Option<&dyn StoreAuthority>,
    only: Option<&str>,
) -> Vec<String> {
    let mut unsettled = Vec::new();
    let journal = history.root().join(JOURNAL);
    let Ok(entries) = fs::read_dir(&journal) else {
        return unsettled;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "writing") {
            let _ = fs::remove_file(&path);
            continue;
        }
        let Some(record) = fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            continue;
        };
        let Some(id) = record["id"]
            .as_str()
            .filter(|id| crate::manifest::extension_id(id))
        else {
            continue;
        };
        if only.is_some_and(|only| only != id) {
            continue;
        }
        let ids = |v: &Value| Some((v[0].as_u64()?, v[1].as_u64()?));
        let (new, old) = (ids(&record["new"]), ids(&record["old"]));
        let (Some(root), Some(displaced)) = (
            record["root"].as_str().map(PathBuf::from),
            record["displaced"].as_str().map(PathBuf::from),
        ) else {
            continue;
        };
        let staged = record["staged"].as_str().map(PathBuf::from);
        let stamp = record["stamp"].as_u64();
        let settled = match counted(&record, kernel, new) {
            Some(true) => roll_forward(&root, id, &staged, &displaced, new, old).and_then(|()| {
                let Some(after) = after_from(&record["after"]) else {
                    return Ok(());
                };
                pm_ext_history::quietly(|| finish_after(history, held, &root, id, &after))
                    .ok_or_else(|| std::io::Error::other("history"))?
                    .map_err(|e| std::io::Error::other(e.0))
            }),
            Some(false) => roll_back(&root, id, &staged, &displaced, new, old, stamp),
            None => continue,
        };
        match settled {
            Ok(()) => drop(fs::remove_file(&path)),
            Err(_) => unsettled.push(id.to_owned()),
        }
    }
    unsettled
}
