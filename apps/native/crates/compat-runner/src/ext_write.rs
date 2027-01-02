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
//! Several folders can change as one ([`Group`]): all of them, or none.
//!
//! Every writer holds the profile's history lock
//! ([`pm_ext_history::History::lock`]) from its first read of the folder to
//! the end of the write: Store installs, updates and uninstalls, fork
//! updates, Restore, agents' publications and their Undo, publishing's
//! manifest write and the recorder.
use pm_environment::here;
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    Store,
    Person,
    App,
    /// An agent, by its name ("Claude").
    Agent(String),
}
impl Who {
    fn author(&self) -> Author {
        match self {
            Self::Store => Author::store(),
            Self::Person => Author::person(None),
            Self::App => Author::app(),
            Self::Agent(name) => Author::agent(name),
        }
    }
    fn json(&self) -> Value {
        match self {
            Self::Store => json!("store"),
            Self::Person => json!("person"),
            Self::App => json!("app"),
            Self::Agent(name) => json!({"agent": name}),
        }
    }
    fn read(value: &Value) -> Self {
        match value.as_str() {
            Some("store") => Self::Store,
            Some("app") => Self::App,
            _ => match value["agent"].as_str() {
                Some(name) => Self::Agent(name.to_owned()),
                None => Self::Person,
            },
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
/// Lets a write move things in and out of `folder`. What came from the shipped
/// app is kept read-only until something changes it.
fn open(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    match fs::symlink_metadata(folder) {
        Ok(meta) if meta.is_dir() && meta.permissions().mode() & 0o200 == 0 => {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
        }
        _ => Ok(()),
    }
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
/// The names trade places, or the target must not be there.
#[cfg(target_os = "macos")]
const RENAMES: (libc::c_uint, libc::c_uint) = (libc::RENAME_SWAP, libc::RENAME_EXCL);
#[cfg(target_os = "linux")]
const RENAMES: (libc::c_uint, libc::c_uint) = (libc::RENAME_EXCHANGE, libc::RENAME_NOREPLACE);
const SWAP: libc::c_uint = RENAMES.0;
const EXCLUSIVE: libc::c_uint = RENAMES.1;
fn rename_with(from: &Path, to: &Path, flags: libc::c_uint) -> std::io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both are NUL-terminated paths that outlive the call.
    #[cfg(target_os = "macos")]
    let done = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flags) };
    #[cfg(target_os = "linux")]
    let done = unsafe {
        libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), flags)
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
/// The two trade names in one step: nobody sees either name missing. The one
/// a person sees goes first, or GNOME Files takes it for moved away.
pub(crate) fn exchange(seen: &Path, private: &Path) -> std::io::Result<()> {
    rename_with(seen, private, SWAP)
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
    pub(super) fn here(step: &str) -> bool {
        AT.with(|at| *at.borrow() == Some(step))
    }
}
#[cfg(test)]
fn killed(step: &str) -> bool {
    crash::here(step)
}
#[cfg(not(test))]
fn killed(_: &str) -> bool {
    false
}
/// Stands for a process killed mid-write (tests only).
pub(crate) const KILLED: &str = "killed mid-write";
fn was_killed(error: &pm_runtime_v8::Error) -> bool {
    cfg!(test) && matches!(error, pm_runtime_v8::Error::Host(m) if m == KILLED)
}

/// One folder of a change: where each of its versions is.
struct Place {
    root: PathBuf,
    id: String,
    staged: Option<PathBuf>,
    displaced: PathBuf,
    new: Option<(u64, u64)>,
    old: Option<(u64, u64)>,
    /// [`pm_ext_history::stamp`] of the staged folder as filled: a new
    /// folder that still has it holds nobody's saves.
    stamp: Option<u64>,
    after: Option<After>,
}
/// Fills an empty folder with an extension's new files.
pub type Fill<'f> = &'f dyn Fn(&Path) -> std::io::Result<()>;
/// One folder a [`Group`] changes.
pub struct Folder<'f> {
    pub id: String,
    /// The folder it is in, when that isn't the group's.
    pub root: Option<PathBuf>,
    /// Its new files; `None` removes it.
    pub fill: Option<Fill<'f>>,
    /// Where the folder it replaces goes (`None`: the archive), on the same
    /// volume and named by nothing yet.
    pub displaced: Option<PathBuf>,
    pub after: Option<After>,
}
/// Changes to several extension folders in progress as one, journaled: once
/// it counts all of them are in place, and until then a failure or a crash
/// puts every one back.
pub struct Group<'a> {
    history: &'a History,
    journal: PathBuf,
    folders: Vec<Place>,
    /// A file or folder prepared for the change, and the name it takes when
    /// the change counts. It goes when the change doesn't.
    keep: Option<(PathBuf, PathBuf)>,
    commit: Commit,
    phase: &'static str,
}
/// One write to `<root>/<id>` in progress: a [`Group`] of one.
pub struct Write<'a>(Group<'a>);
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
    here!("Its files on this Mac couldn’t be changed, so it was left as it was. Try again.");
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

/// The profile's history lock, with whatever a crash cut off settled first
/// (but for writes only the kernel can decide), so the folders read under it
/// are nobody's half-done write.
pub fn hold(history: &History) -> pm_ext_history::Result<Lock> {
    let held = history.lock()?;
    let _ = recover(history, &held, None, None);
    Ok(held)
}

/// A new folder for `<root>/<id>`, staged by `fill` in an empty folder of its
/// own, journaled before anything live changes. `None` stages nothing: the
/// folder is removed (uninstall, delete).
pub fn stage<'a>(
    history: &'a History,
    held: &Lock,
    root: &Path,
    id: &str,
    commit: Commit,
    fill: Option<Fill<'_>>,
    after: Option<After>,
) -> std::io::Result<Write<'a>> {
    let folder = Folder {
        id: id.to_owned(),
        root: None,
        fill,
        displaced: None,
        after,
    };
    Group::new(history, held, root, commit, vec![folder], None).map(Write)
}
/// A new extension folder in the Library, filled by `fill`. False when its
/// name is taken: that folder stays as it is.
pub fn add(profile: &Path, id: &str, fill: Fill<'_>) -> std::io::Result<bool> {
    let other = |e: pm_ext_history::Error| std::io::Error::other(e.0);
    let history = History::new(profile);
    let held = hold(&history).map_err(other)?;
    let root = profile.join("extensions");
    if fs::symlink_metadata(root.join(id)).is_ok() {
        return Ok(false);
    }
    stage(&history, &held, &root, id, Commit::Swap, Some(fill), None)?
        .complete(&held, |_| Ok(()))
        .map(|_| true)
        .map_err(|e| std::io::Error::other(crate::store_install::said(e, FILES_UNCHANGED)))
}
impl Write<'_> {
    /// [`Group::complete`] for the one folder: `commit` is handed the folder
    /// that was replaced (`None` for a first install).
    pub fn complete(
        self,
        held: &Lock,
        commit: impl FnOnce(Option<&Path>) -> pm_runtime_v8::Result<()>,
    ) -> pm_runtime_v8::Result<Finished> {
        self.0.complete(held, |replaced| commit(replaced[0]))
    }
}

impl<'a> Group<'a> {
    /// Stages every folder of the change under `root` and journals it before
    /// anything live changes. The swaps themselves make it count. `keep`
    /// belongs to the change from here on, whatever becomes of it.
    pub fn stage(
        history: &'a History,
        held: &Lock,
        root: &Path,
        folders: Vec<Folder<'_>>,
        keep: Option<(PathBuf, PathBuf)>,
    ) -> std::io::Result<Self> {
        Self::new(history, held, root, Commit::Swap, folders, keep)
    }
    fn new(
        history: &'a History,
        _held: &Lock,
        root: &Path,
        commit: Commit,
        folders: Vec<Folder<'_>>,
        keep: Option<(PathBuf, PathBuf)>,
    ) -> std::io::Result<Self> {
        let journal = history.root().join(JOURNAL);
        let first = folders.first().map_or("none", |f| f.id.as_str());
        let mut group = Self {
            history,
            journal: unique(&journal, first, "write").with_extension("json"),
            folders: vec![],
            keep,
            commit,
            phase: "staged",
        };
        let staged = (|| {
            fs::create_dir_all(root)?;
            for folder in folders {
                group.add(root, folder)?;
            }
            fs::create_dir_all(&journal)?;
            group.save()
        })();
        if let Err(error) = staged {
            for staged in group.folders.iter().filter_map(|f| f.staged.as_ref()) {
                let _ = fs::remove_dir_all(staged);
            }
            let _ = group.discard();
            return Err(error);
        }
        Ok(group)
    }
    fn add(&mut self, root: &Path, folder: Folder<'_>) -> std::io::Result<()> {
        let Folder {
            id,
            root: own,
            fill,
            displaced,
            after,
        } = folder;
        let root = own.as_deref().unwrap_or(root);
        if self.folders.iter().any(|f| f.id == id) {
            return Err(std::io::Error::other(format!("{id} is changed twice")));
        }
        for folder in [root, &root.join(&id), &root.join(".archive")] {
            open(folder)?;
        }
        let mut place = Place {
            staged: None,
            displaced: match displaced {
                Some(displaced) => displaced,
                None => archive_place(root, &id)?,
            },
            new: None,
            old: identity(&root.join(&id)),
            stamp: None,
            root: root.to_owned(),
            id,
            after,
        };
        if let Some(fill) = fill {
            let staged = unique(root, &place.id, "stage");
            fs::create_dir(&staged)?;
            if let Err(error) = fill(&staged) {
                let _ = fs::remove_dir_all(&staged);
                return Err(error);
            }
            place.new = identity(&staged);
            place.stamp = Some(pm_ext_history::stamp(&staged));
            place.staged = Some(staged);
        }
        self.folders.push(place);
        Ok(())
    }
    /// The journal. A write of one folder keeps the shape every app version
    /// reads (its fields at the top); an older app leaves a group alone.
    fn save(&self) -> std::io::Result<()> {
        let mut record = json!({
            "phase": self.phase, "commit": match &self.commit {
                Commit::Swap => json!("swap"),
                Commit::Release(release) => json!({"release": release}),
                Commit::Removed => json!("removed"),
            },
        });
        match (self.folders.as_slice(), &self.keep) {
            ([one], None) => {
                let Value::Object(fields) = one.json() else {
                    unreachable!("a folder is an object")
                };
                record.as_object_mut().expect("an object").extend(fields);
            }
            (folders, keep) => {
                record["folders"] = folders.iter().map(Place::json).collect();
                record["keep"] = json!(keep);
            }
        }
        let temporary = self.journal.with_extension("writing");
        fs::write(&temporary, format!("{record:#}\n"))?;
        fs::File::open(&temporary)?.sync_all()?;
        fs::rename(&temporary, &self.journal)?;
        sync_dir(self.journal.parent().unwrap_or(&self.journal));
        Ok(())
    }
    /// A journal read back; `None` when it isn't one.
    fn read(history: &'a History, journal: &Path) -> Option<Self> {
        let record: Value = serde_json::from_slice(&fs::read(journal).ok()?).ok()?;
        let folders = match record["folders"].as_array() {
            Some(folders) => folders.iter().map(Place::read).collect::<Option<_>>()?,
            None => vec![Place::read(&record)?],
        };
        let commit = &record["commit"];
        Some(Self {
            history,
            journal: journal.to_owned(),
            folders,
            keep: match &record["keep"] {
                Value::Null => None,
                keep => Some((keep[0].as_str()?.into(), keep[1].as_str()?.into())),
            },
            commit: if commit == "swap" {
                Commit::Swap
            } else if let Some(release) = commit["release"].as_str() {
                Commit::Release(release.to_owned())
            } else {
                Commit::Removed
            },
            phase: ["staged", "swapped", "committed", "undone"]
                .into_iter()
                .find(|phase| record["phase"] == *phase)?,
        })
    }
    /// Puts each staged folder in place of the live one in one step (or the
    /// live one in the archive, for a removal). The folder it replaces goes
    /// to the archive with every file it had.
    fn swap(&mut self) -> pm_runtime_v8::Result<()> {
        for (n, folder) in self.folders.iter().enumerate() {
            folder.swap().map_err(unchanged)?;
            if killed(&format!("swap {}", n + 1)) {
                return Err(pm_runtime_v8::Error::Host(KILLED.into()));
            }
        }
        self.phase = "swapped";
        self.save().map_err(unchanged)?;
        if killed("swapped") {
            return Err(pm_runtime_v8::Error::Host(KILLED.into()));
        }
        Ok(())
    }
    /// Swaps, then makes the change count with `commit` (one kernel write, or
    /// nothing for [`Commit::Swap`]), then finishes. `commit` is handed the
    /// folder each one replaced, in order (`None` where there was none), so
    /// it can also refuse when one changed since it was read. A failure
    /// before the change counts undoes every swap, so a retry starts from the
    /// folders as they were; once it counts, the change is finished whatever
    /// follows.
    pub fn complete(
        mut self,
        held: &Lock,
        commit: impl FnOnce(&[Option<&Path>]) -> pm_runtime_v8::Result<()>,
    ) -> pm_runtime_v8::Result<Finished> {
        let swapped = self.swap().and_then(|()| {
            let replaced: Vec<_> = self
                .folders
                .iter()
                .map(|f| f.old.map(|_| f.displaced.as_path()))
                .collect();
            commit(&replaced)
        });
        if let Err(error) = swapped {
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
    /// Gives what was kept for the change its name and records the history
    /// each folder ends with, then drops the journal. The change counts
    /// whatever happens here: when a step can't be done, the journal stays so
    /// the next launch finishes it.
    fn finish(&self, held: &Lock) -> Finished {
        let mut done = self.land().is_ok();
        for folder in &self.folders {
            done &= !killed("history") && folder.record(self.history, held);
        }
        if !done {
            return Finished::HistoryPending;
        }
        let _ = fs::remove_file(&self.journal);
        Finished::Recorded
    }
    fn land(&self) -> std::io::Result<()> {
        let Some((from, to)) = &self.keep else {
            return Ok(());
        };
        // Named already (a change finished on launch).
        if fs::symlink_metadata(from).is_err() {
            return Ok(());
        }
        if to.is_dir() {
            fs::remove_dir_all(to)?;
        }
        fs::rename(from, to)?;
        sync_dir(to.parent().unwrap_or(to));
        Ok(())
    }
    /// What was kept for a change that doesn't count goes.
    fn discard(&self) -> std::io::Result<()> {
        match &self.keep {
            Some((from, _)) if from.is_dir() => fs::remove_dir_all(from),
            Some((from, _)) if fs::symlink_metadata(from).is_ok() => fs::remove_file(from),
            _ => Ok(()),
        }
    }
    /// Undoes the change: every live folder is the one from before again, and
    /// the staged ones go. A crash during the undo is undone on launch.
    fn undo(mut self) {
        self.phase = "undone";
        let _ = self.save();
        if self.roll_back().is_ok() {
            let _ = fs::remove_file(&self.journal);
        }
    }
    /// Every folder back as it was. One that can't be doesn't keep the
    /// others from it; what was kept may hold a folder from before, so it
    /// goes only when they all are.
    fn roll_back(&self) -> std::io::Result<()> {
        let mut result = Ok(());
        for folder in self.folders.iter().rev() {
            if let Err(error) = folder.roll_back() {
                result = Err(error);
            }
        }
        result.and_then(|()| self.discard())
    }
    /// Whether the change counts. `None`: only the kernel can say, and it
    /// isn't here.
    fn counted(&self, kernel: Option<&dyn StoreAuthority>) -> Option<bool> {
        match self.phase {
            "committed" => return Some(true),
            "undone" => return Some(false),
            _ => {}
        }
        if self.commit == Commit::Swap {
            return Some(self.folders.iter().all(Place::in_place));
        }
        let kernel = kernel?;
        if self.phase == "staged" {
            return Some(false);
        }
        let active = kernel
            .state()
            .extensions
            .get(&self.folders.first()?.id)
            .and_then(|entry| entry.source.get(crate::store_kernel::SLOT))
            .map(|slot| pm_model::json::to_canonical_string(slot))
            .and_then(|slot| serde_json::from_str::<Value>(&slot).ok())
            .map(|slot| slot["active"].clone())
            .unwrap_or(Value::Null);
        Some(match &self.commit {
            Commit::Release(release) => active["release_id"] == release.as_str(),
            _ => active.is_null(),
        })
    }
}

impl Place {
    fn target(&self) -> PathBuf {
        self.root.join(&self.id)
    }
    fn json(&self) -> Value {
        let ids = |v: &Option<(u64, u64)>| v.map(|(d, i)| json!([d, i]));
        json!({
            "id": self.id, "root": self.root, "staged": self.staged,
            "displaced": self.displaced, "new": ids(&self.new), "old": ids(&self.old),
            "stamp": self.stamp, "after": self.after.as_ref().map(after_json),
        })
    }
    fn read(record: &Value) -> Option<Self> {
        let ids = |v: &Value| Some((v[0].as_u64()?, v[1].as_u64()?));
        let id = record["id"]
            .as_str()
            .filter(|id| crate::manifest::extension_id(id))?;
        Some(Self {
            id: id.to_owned(),
            root: record["root"].as_str()?.into(),
            staged: record["staged"].as_str().map(PathBuf::from),
            displaced: record["displaced"].as_str()?.into(),
            new: ids(&record["new"]),
            old: ids(&record["old"]),
            stamp: record["stamp"].as_u64(),
            after: after_from(&record["after"]),
        })
    }
    fn swap(&self) -> std::io::Result<()> {
        let target = self.target();
        if self.old.is_some()
            && let Some(parent) = self.displaced.parent()
        {
            fs::create_dir_all(parent)?;
        }
        match (&self.staged, self.old) {
            (Some(staged), Some(_)) => {
                exchange(&target, staged)?;
                if killed("exchanged") {
                    return Err(std::io::Error::other(KILLED));
                }
                fs::rename(staged, &self.displaced)?;
            }
            // Never over a folder that arrived since.
            (Some(staged), None) => rename_with(staged, &target, EXCLUSIVE)?,
            (None, Some(_)) => fs::rename(&target, &self.displaced)?,
            (None, None) => {}
        }
        sync_dir(&self.root);
        Ok(())
    }
    /// Whether the folder is what the change makes of it.
    fn in_place(&self) -> bool {
        let now = identity(&self.target());
        match self.new {
            Some(_) => now == self.new,
            None => self.old.is_none() || now != self.old,
        }
    }
    /// The history the folder ends with; false when it couldn't be written.
    fn record(&self, history: &History, held: &Lock) -> bool {
        self.after.as_ref().is_none_or(|after| {
            pm_ext_history::quietly(|| finish_after(history, held, &self.root, &self.id, after))
                .is_some_and(|done| done.is_ok())
        })
    }
    /// Puts the folder from before back at `<root>/<id>`, wherever the write
    /// stopped. The new folder is removed only while it is as it was staged;
    /// one that changed (it was live, and someone saved in it) goes to the
    /// archive. When the folder from before is nowhere, nothing moves: both
    /// states stay as they are, and the write is left for recovery.
    fn roll_back(&self) -> std::io::Result<()> {
        let (target, new, old) = (self.target(), self.new, self.old);
        let places = [self.staged.as_deref(), Some(&*self.displaced)];
        if new.is_some() && identity(&target) == new {
            // Where the old folder is now: beside it (swapped, not yet moved
            // on), displaced, or nowhere (a first install).
            let old_at = places
                .into_iter()
                .flatten()
                .find(|p| old.is_some() && identity(p) == old);
            match old_at {
                Some(old_at) => exchange(&target, old_at)?,
                None if old.is_some() => {
                    return Err(std::io::Error::other(format!(
                        "the folder {} replaced is missing; both are kept for recovery",
                        self.id
                    )));
                }
                None => self.set_aside(&target)?,
            }
        } else if old.is_some() && identity(&target).is_none() && identity(&self.displaced) == old {
            fs::rename(&self.displaced, &target)?;
        }
        // The new folder, wherever it ended up, goes (or to the archive).
        for path in places.into_iter().flatten() {
            if new.is_some() && identity(path) == new {
                self.set_aside(path)?;
            }
        }
        sync_dir(&self.root);
        Ok(())
    }
    /// The new folder leaving: removed while it is exactly as staged,
    /// otherwise kept in the archive (where it may already be).
    fn set_aside(&self, folder: &Path) -> std::io::Result<()> {
        if self
            .stamp
            .is_some_and(|stamp| pm_ext_history::stamp(folder) == stamp)
        {
            return fs::remove_dir_all(folder);
        }
        let archive = self.root.join(".archive");
        if folder.parent() == Some(archive.as_path()) {
            return Ok(());
        }
        fs::create_dir_all(&archive)?;
        fs::rename(folder, archive_place(&self.root, &self.id)?)
    }
    /// Takes a write that counted the rest of the way: the new folder in
    /// place, the old one displaced.
    fn roll_forward(&self) -> std::io::Result<()> {
        let target = self.target();
        match (&self.staged, self.new) {
            (Some(staged), new @ Some(_))
                if identity(&target) != new && identity(staged) == new =>
            {
                if identity(&target).is_some() {
                    exchange(&target, staged)?;
                } else {
                    fs::rename(staged, &target)?;
                }
            }
            (None, None) if self.old.is_some() && identity(&target) == self.old => {
                fs::rename(&target, &self.displaced)?;
            }
            _ => {}
        }
        if let Some(staged) = &self.staged
            && self.old.is_some()
            && identity(staged) == self.old
        {
            fs::rename(staged, &self.displaced)?;
        }
        sync_dir(&self.root);
        Ok(())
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
                json!({"folder": {"who": who.json(), "message": message, "always": always}}),
            Version::Release { commit, tree, parents, from, who, message } => json!({"release": {
                "commit": id(commit), "tree": id(tree),
                "parents": parents.iter().map(id).collect::<Vec<_>>(),
                "from": from.as_ref().map(id),
                "who": who.json(), "message": message}}),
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
                who: Who::read(&f["who"]),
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
                who: Who::read(&r["who"]),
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

/// Finishes or undoes every change a crash interrupted (those touching `id`
/// only, when given). Writes the kernel decides are left while no kernel is
/// given. Returns the extensions whose changes couldn't be settled (a folder
/// went missing, or their history couldn't be written): their journals stay,
/// to try again. Hold the lock.
pub fn recover(
    history: &History,
    held: &Lock,
    kernel: Option<&dyn StoreAuthority>,
    only: Option<&str>,
) -> Vec<String> {
    let mut unsettled = Vec::new();
    let Ok(entries) = fs::read_dir(history.root().join(JOURNAL)) else {
        return unsettled;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "writing") {
            let _ = fs::remove_file(&path);
            continue;
        }
        let Some(group) = Group::read(history, &path) else {
            continue;
        };
        if only.is_some_and(|only| group.folders.iter().all(|f| f.id != only)) {
            continue;
        }
        let settled = match group.counted(kernel) {
            Some(true) => {
                group
                    .folders
                    .iter()
                    .try_for_each(Place::roll_forward)
                    .is_ok()
                    && group.finish(held) == Finished::Recorded
            }
            Some(false) => {
                let undone = group.roll_back().is_ok();
                if undone {
                    let _ = fs::remove_file(&path);
                }
                undone
            }
            None => continue,
        };
        if !settled {
            unsettled.extend(group.folders.into_iter().map(|f| f.id));
        }
    }
    unsettled
}

/// An agent's publication, or its Undo, as one group under `root`.
pub fn publish(
    history: &History,
    held: &Lock,
    root: &Path,
    change: pm_mcp::extensions::Change<'_>,
) -> pm_mcp::Result<()> {
    let who = match change.agent {
        Some(agent) => Who::Agent(agent.to_owned()),
        None => Who::Person,
    };
    let fills: Vec<_> = change
        .folders
        .iter()
        .map(|folder| {
            folder.files.as_ref().map(|files| {
                move |staged: &Path| {
                    pm_mcp::extensions::copy_tree(files, staged)
                        .map_err(|e| std::io::Error::other(e.message))
                }
            })
        })
        .collect();
    let folders = change
        .folders
        .iter()
        .zip(&fills)
        .map(|(folder, fill)| Folder {
            id: folder.id.clone(),
            root: folder.root.clone(),
            fill: fill.as_ref().map(|fill| fill as Fill<'_>),
            displaced: folder.displaced.clone(),
            after: folder.message.as_ref().map(|message| After {
                // Named by where it is, for one outside the Library; else by
                // the marker in the folder it becomes, or in the one that goes.
                key: match (&folder.root, &folder.files) {
                    (Some(root), _) => pm_ext_history::key(&root.join(&folder.id), &folder.id),
                    (None, Some(files)) => pm_ext_history::key(files, &folder.id),
                    (None, None) => pm_ext_history::key(&root.join(&folder.id), &folder.id),
                },
                version: Some(Version::Folder {
                    who: who.clone(),
                    message: message.clone(),
                    always: true,
                }),
                ..After::default()
            }),
        })
        .collect();
    let said = |e| pm_mcp::Error::invalid(crate::store_install::said(e, FILES_UNCHANGED));
    let group =
        Group::stage(history, held, root, folders, change.keep).map_err(|e| said(unchanged(e)))?;
    let mut refused = None;
    group
        .complete(held, |replaced| {
            for (folder, was) in change.folders.iter().zip(replaced) {
                if let Err(error) = (change.unchanged)(&folder.id, *was) {
                    refused = Some(error);
                    return Err(pm_runtime_v8::Error::Host(FILES_UNCHANGED.into()));
                }
            }
            Ok(())
        })
        .map(drop)
        .map_err(|e| refused.unwrap_or_else(|| said(e)))
}
