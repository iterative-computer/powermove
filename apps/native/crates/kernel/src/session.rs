//! Small shell surface. Drive it through KernelHandle::shell (async).
use crate::error::HERE;
use crate::{
    Kernel, KernelFailure, OpenInfo, OpenSource,
    journal::{Recovered, Recovery},
    library::LibraryStore,
    locks::{self, CopyReason, FileLock, OpenDecision},
    persistence::{DiskFormat, LibraryWriter},
    project_io::{self, OpenOptions, SaveTarget},
};
use pm_model::json::{Map, Value};
use pm_model::{Op, Patch};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHandle {
    pub project: String,
    pub generation: String,
}
#[derive(Clone, Debug)]
pub enum SessionSource {
    Library { profile: PathBuf, project: String },
    File(PathBuf),
    /// A blank project Home leaves out until it is saved or edited.
    New(Value),
    /// A new project an agent asked for: kept from the start, blank or not,
    /// so the open's own save is the only one it needs.
    Created(Value),
}
#[derive(Debug)]
pub enum ShellCall {
    AttachLibrary {
        profile: PathBuf,
        format: DiskFormat,
        electron_profile: Option<PathBuf>,
    },
    Open {
        id: String,
        source: SessionSource,
        electron_profile: Option<PathBuf>,
    },
    /// Prepare without publishing recovered work. Resolve only this ticket.
    PrepareOpen {
        id: String,
        source: SessionSource,
        electron_profile: Option<PathBuf>,
    },
    /// Abandon a prepared question, releasing its lock without choosing edits.
    CancelRecovery { ticket: String },
    DecideRecovery {
        ticket: String,
        decision: RecoveryDecision,
    },
    /// The person cancelled the Recover question: the open it prepared goes,
    /// its project lock with it; nothing is recovered or copied, the journal
    /// is kept, and the next open asks again.
    ForgetRecovery {
        ticket: String,
    },
    /// Library copies holding work for the file this session has open in
    /// place that the person has not been told about yet (see
    /// `Kernel::unoffered_copies`). Replies `Copies`.
    CopiesOf(SessionHandle),
    /// Files kept beside this session's project file that the person has
    /// not seen a notice about yet: a version that arrived during a save,
    /// what a save that was cut short left, a retained version found
    /// changed. They are read from the saves' own records beside the file
    /// (written before each file was kept, so a crash loses none). A record
    /// that does not know the file now open (it was changed since by
    /// another program) is told as `earlier`. Replies `Kept`; nothing is
    /// forgotten until `KeptSeen`.
    KeptBeside(SessionHandle),
    /// The person was shown, and answered, the notices about the kept
    /// files `paths` (and, with `restored`, the ones about no file: that
    /// the last saved version was put back). Exactly those are not reported
    /// again; with `other`, the session's own rows about them go too.
    KeptSeen {
        session: SessionHandle,
        paths: Vec<PathBuf>,
        restored: bool,
        other: bool,
    },
    /// The files a save of the project file at this path left when it was
    /// cut short and recovery would not choose between (their bytes are
    /// not what the save's record says, or more than one save was cut
    /// short). Moves nothing. Replies `Leftovers`.
    Leftovers(PathBuf),
    /// The person chose `leftover` (a path `Leftovers` listed) to be the
    /// project file at `path`, whose name holds nothing: it takes that name
    /// (never over a file that landed there since), and the other files
    /// that save left get names the person finds. Replies `Kept` with them.
    UseLeftover {
        path: PathBuf,
        leftover: PathBuf,
        /// The file is not one `Leftovers` listed as `proven`, and the
        /// person, told so, chose it all the same.
        unproven: bool,
    },
    Save(SessionHandle),
    SaveAs {
        session: SessionHandle,
        path: PathBuf,
        /// The save panel asked; the displaced file is kept as a backup.
        replace: bool,
    },
    Close(SessionHandle),
    /// Leave journal recoverable, without saving the base.
    DeferClose(SessionHandle),
    /// Archive rejected work, release the session, and leave its base untouched.
    DiscardClose(SessionHandle),
    /// All earlier acknowledged writes and checkpoints are fsynced on success.
    DurabilityBarrier,
    /// Compaction and durability barrier; refuses any in-flight save/open entry.
    /// External files are never written: their unsaved work stays in the
    /// journal and the next open asks the person about it.
    PrepareQuit,
    /// The last call of a quit: flush and unlock the library. A session
    /// still open is closed as `DeferClose` closes it. Later library calls
    /// fail.
    ReleaseLibrary,
    AbortSave {
        session: SessionHandle,
        ticket: String,
    },
    Recent,
    /// Every journal into its library slot or file (the restore build's
    /// rollback step, plan §6).
    CompactAll,
    Trash(String),
    Restore(String),
    /// Delete Forever / Empty Trash: these Trash rows (all of them when
    /// `None`) leave Home for `projectArchive`; their slots stay on disk.
    /// Replies `Changed(true)` when any row moved.
    Archive(Option<Vec<String>>),
    /// Archives Trash rows deleted before this Unix-ms time (Home's
    /// two-week Trash). Replies `Changed(true)` when any row moved.
    ExpireTrash(f64),
    /// The rows Home leaves out (`unsavedNew`) of projects no session has
    /// open and whose journals hold no work. Replies `Recent`.
    HiddenRows,
    /// Home shows these of the `HiddenRows` from now on, each in its place
    /// with its date. Replies `Changed(true)` when any was still one.
    ShowHidden(Vec<String>),
    Duplicate {
        project: String,
        id: String,
        name: String,
    },
    /// Renames a library project no window has open (Home's Rename): its
    /// saved name and its row. Refused, with [`ShellReply::HasUnsavedWork`],
    /// while it has work from a session that ended without saving, which its
    /// next open offers to recover; refused with `AlreadyOpen` when it is
    /// open (a window renames it as an edit).
    Rename {
        project: String,
        name: String,
    },
    /// The library's takes (v1's `takes` store), newest first.
    Takes,
    /// Replaces the takes only while they still equal `expected` (what the
    /// caller read), so a take saved elsewhere meanwhile is never lost.
    /// Replies `Changed(false)` when they no longer match.
    ReplaceTakes {
        expected: Vec<Value>,
        next: Vec<Value>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDecision {
    Recover,
    OpenAsCopy,
    Discard,
    /// Only for an unrecoverable journal: it is kept, set aside, and the saved
    /// project opens. Recoverable edits can't be walked past with this.
    OpenSavedVersion,
}

#[derive(Clone, Debug)]
pub struct SessionMetadata {
    pub handle: SessionHandle,
    pub destination: SessionDestination,
    pub metadata: std::sync::Arc<Value>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionDestination {
    Library(String),
    File(PathBuf),
}

pub(crate) struct PendingRecovery {
    id: String,
    source: SessionSource,
    electron_profile: Option<PathBuf>,
    stamp: String,
    /// What the prompt was prepared from, reused by the decision while
    /// `fresh` still describes the disk (so a large project isn't read twice).
    prepared: Option<Box<Prepared>>,
    fresh: Freshness,
}
/// An open read up to its recovery decision.
pub(crate) struct Prepared {
    id: String,
    source: OpenSource,
    destination: Destination,
    lock: Option<FileLock>,
    decision: OpenDecision,
    meta: Value,
    rejected_history: Option<Value>,
    base: String,
    recovered: Recovery,
    recovery_file: Option<project_io::ProjectFile>,
    /// `recovered` is another file entry's work (its id), offered to this
    /// file: see [`RecoveryResult::FromOtherFile`].
    from_other: Option<String>,
}
/// Sizes and modification times of the files an open read.
type Freshness = Vec<(PathBuf, Option<(u64, std::time::SystemTime)>)>;
fn freshness(paths: impl IntoIterator<Item = PathBuf>) -> Freshness {
    paths
        .into_iter()
        .map(|path| {
            let seen = std::fs::metadata(&path)
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)));
            (path, seen)
        })
        .collect()
}
impl Prepared {
    /// The file, slot and journal files this preparation read.
    fn inputs(&self, journals: Option<PathBuf>, library: Option<&std::path::Path>) -> Vec<PathBuf> {
        let mut paths: Vec<_> = self
            .recovery_file
            .as_ref()
            .and_then(|f| f.path.clone())
            .into_iter()
            .collect();
        if let (Destination::Library(slot), Some(store)) = (&self.destination, library) {
            paths.push(store.join(format!("project.{slot}.json")));
        }
        if let Some(journals) = journals {
            paths.extend(journal_inputs(&journals));
        }
        paths.sort();
        paths
    }
}
fn journal_inputs(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for session in crate::journal::sessions(dir) {
        paths.push(session.clone());
        paths.extend(
            std::fs::read_dir(&session)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path()),
        );
    }
    paths.sort();
    paths
}

enum RecoveryMode {
    Legacy,
    Ask,
    Decide(RecoveryDecision, String),
}
pub(crate) struct PendingSave {
    ticket: String,
    path: Option<PathBuf>,
    lock: Option<FileLock>,
    revision: u64,
    /// What it writes, for the keeper of its history.
    why: crate::project_files::Seen,
    /// The project this was before the save.
    was: Option<crate::project_files::Was>,
}
/// Run on a worker, then send the completion to KernelHandle::finish_save.
/// Dropping a handoff requires AbortSave after its plan has been dropped.
pub struct SessionSave {
    pub session: SessionHandle,
    pub ticket: String,
    pub plan: crate::SavePlan,
}
pub struct SessionSaveCompletion {
    session: SessionHandle,
    ticket: String,
    result: Result<crate::SaveReceipt, crate::ProjectIoError>,
    /// The file a failed save put back under the project's name as a copy
    /// ([`crate::ProjectIoError::PutBack`]), read by the worker.
    put_back: Option<project_io::FileVersion>,
}
impl SessionSaveCompletion {
    pub(crate) fn project(&self) -> &str {
        &self.session.project
    }
}
impl SessionSave {
    /// **Blocking**: the save's disk work, and after a save that put the
    /// last saved version back as a copy, that copy read whole.
    pub fn run(self) -> SessionSaveCompletion {
        let destination = self.plan.destination.clone();
        let result = self.plan.run();
        let put_back = matches!(result, Err(crate::ProjectIoError::PutBack(_)))
            .then(|| project_io::FileVersion::read(&destination).ok().flatten())
            .flatten();
        SessionSaveCompletion {
            session: self.session,
            ticket: self.ticket,
            result,
            put_back,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryResult {
    None,
    Recovered {
        truncated: bool,
    },
    OfferCopy {
        project: String,
        truncated: bool,
    },
    Unrecoverable {
        reason: String,
        /// What the session held: kept on disk, said to the person.
        lost: crate::journal::LostWork,
    },
    /// Unsaved work left for another file (`name`, no longer where it was)
    /// whose saved content is exactly this file's. It may be this file
    /// (moved across volumes, restored from a backup) or a duplicate of it:
    /// the person decides. Until they choose Recover nothing of that work
    /// is touched, and `Discard` leaves it where it is.
    FromOtherFile {
        name: String,
        truncated: bool,
    },
}
#[derive(Clone, Debug)]
pub enum ShellReply {
    Library(OpenDecision),
    RecoveryCancelled,
    RecoveryRequired {
        ticket: String,
        recovery: RecoveryResult,
    },
    Opened {
        session: SessionHandle,
        info: OpenInfo,
        decision: OpenDecision,
        recovery: RecoveryResult,
    },
    Compacted {
        projects: usize,
        recovery_copies: Vec<String>,
    },
    Saved {
        session: SessionHandle,
        recovery_copy: Option<String>,
        /// Another version of the file arrived while it was being saved:
        /// the save is published and that version is kept beside it here.
        displaced: Option<PathBuf>,
    },
    Closed {
        recovery_copy: Option<String>,
    },
    Durable,
    Recent(Vec<Value>),
    /// Library rows (`id`, `name`, `at`) of copies of a file.
    Copies(Vec<Value>),
    /// Rows (`why`, and `path` unless `why` is `restored`) of files kept
    /// beside a project file. `why`: `arrived` (another version, taken from
    /// the path by a save that stands), `restored` (a save was cut short and
    /// the last saved version is back under the project's name), `other`
    /// (the file such a save had moved aside, where the path holds a file),
    /// `unfinished` (the finished file of the save that was cut short),
    /// `undecided` (a file such a save left that recovery would not move),
    /// `unconfirmed` (the copy kept on this machine of the last save to a
    /// volume that could not prove it durable, when the file read is not
    /// that save).
    Kept(Vec<Value>),
    /// Rows of files a cut-short save left that the person has to choose
    /// between: `path`, `role` (`previous`: the file that was under the
    /// project's name; `saving`: the file the save had finished; `record`:
    /// a save's record that cannot be read), `why` (`unknown`, `several`,
    /// `unreadable`; `active`: the save is going on right now in another
    /// copy of the app on this Mac, and nothing can be chosen; `elsewhere`:
    /// it was begun on another computer on a shared volume, which may have
    /// crashed or may still be at it), `size`, and who was saving and when
    /// (`computer`, `user`, `at` in milliseconds) where the record says.
    Leftovers(Vec<Value>),
    Changed(bool),
    /// [`ShellCall::Rename`] of a project with work a session left without
    /// saving: open it to recover that work first.
    HasUnsavedWork,
}
pub(crate) enum Destination {
    Library(String),
    File(PathBuf),
}
pub(crate) struct Session {
    pub handle: SessionHandle,
    pub destination: Destination,
    pub lock: Option<FileLock>,
    pub meta: std::sync::Arc<Value>,
    pub rejected_history: Option<Value>,
    pub pending_save: Option<PendingSave>,
    /// A save whose file was installed but whose folder did not sync after
    /// it ([`crate::ProjectIoError::Finalize`]): adopted by the next save of
    /// that file once the folder syncs, so that save expects the file that
    /// is there.
    pub unfinalized: Option<Unfinalized>,
    /// True when this session originated from `SessionSource::New` and has not
    /// been explicitly saved yet (so Home Recents hides the blank stub).
    pub unsaved_new: bool,
    /// The project whose history the session's file belongs to
    /// ([`Kernel::file_project`]).
    pub file_project: Option<String>,
    /// The document revision last read from or written to its file.
    pub saved_revision: u64,
    /// The journal folder of a session saving to a library slot, chosen at
    /// open and kept: the slot when that slot is what opened, otherwise the
    /// id it opened under (a copy made by the open), where the next open of
    /// that project looks for its unsaved work (PM-360).
    pub journal_id: String,
    /// The backing file association of the library slot this session
    /// opened and saves back to, when the open did not take that file up
    /// (it was away): kept named on every save to that slot until a save
    /// takes media from a file, whatever the session id and whether the
    /// file is back meanwhile, so its media connect again at a later open
    /// (Sol review of PM-421).
    pub kept_file: Option<Value>,
}
/// A save that installed its file and could not sync the folder, whole:
/// what it wrote, and for a Save As where to and the lock taken there. All
/// of it is adopted together or none of it.
pub struct Unfinalized {
    receipt: Box<crate::SaveReceipt>,
    path: Option<PathBuf>,
    lock: Option<FileLock>,
}
/// Whether a save to `path` (`None`: in place) adopts `ticket`, the save
/// that could not sync its folder: a save in place does, and so does a
/// Save As again to the file that save wrote.
fn adopts(ticket: Option<&Unfinalized>, path: Option<&std::path::Path>) -> bool {
    ticket.is_some_and(|t| path.is_none() || (t.path.is_some() && t.path.as_deref() == path))
}
/// What a save or a recovery needs from the kernel besides the files, owned,
/// so a worker can run it.
#[derive(Clone)]
struct OwnedHost {
    hooks: project_io::PublishHooks,
    coordinator: Option<project_io::SharedWriteCoordinator>,
    profile: Option<PathBuf>,
}
impl OwnedHost {
    fn host(&self) -> project_io::Host<'_> {
        project_io::Host {
            hooks: &self.hooks,
            coordinator: self.coordinator.as_ref(),
            profile: self.profile.as_deref(),
            backups: None,
            backup: None,
            unconfirmed: None,
        }
    }
}

/// The disk work of opening a project file, apart from the kernel: the
/// lock, what a save that was cut short left (read whole, hashed, moved),
/// and the file itself (read whole, hashed, parsed). A large project or a
/// slow disk makes this long, so the actor hands it to a worker and goes on
/// answering every other project; a direct caller runs it in place.
pub struct OpenJob {
    path: PathBuf,
    /// The open names the library entry that stands for this file: it is
    /// the file's only if the file is there or a save of it was cut short.
    entry: bool,
    electron_profile: Option<PathBuf>,
    barrier: Option<Box<dyn FnOnce() -> std::io::Result<()> + Send>>,
    journal_dir: Option<PathBuf>,
    lock_root: PathBuf,
    host: OwnedHost,
}
/// What an [`OpenJob`] found and did.
pub struct OpenPrelude {
    pub(crate) path: PathBuf,
    /// `false`: the entry's file is gone and nothing of it waits beside
    /// where it was. The open is the library entry's own.
    file_route: bool,
    decision: OpenDecision,
    lock: Option<FileLock>,
    settled: project_io::Settled,
    durability: Result<(), String>,
    recovery: Option<FileRecovery>,
    opened: Option<Result<project_io::OpenedProject, crate::ProjectIoError>>,
}
struct FileRecovery {
    dir: PathBuf,
    inputs: Freshness,
    workspace: Value,
    result: Recovery,
}

impl OpenJob {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    /// **Blocking**: whole-file reads on the project's disk.
    pub fn run(self) -> OpenPrelude {
        let path = self.path;
        let mut pre = OpenPrelude {
            path: path.clone(),
            file_route: true,
            decision: OpenDecision::Writable,
            lock: None,
            settled: project_io::Settled::default(),
            opened: None,
            durability: self
                .barrier
                .map_or(Ok(()), |barrier| barrier().map_err(|e| e.to_string())),
            recovery: None,
        };
        if pre.durability.is_err() {
            return pre;
        }
        if self.entry && !(path.is_file() || project_io::pending(&path)) {
            pre.file_route = false;
            return pre;
        }
        pre.decision = locks::open_decision(&path, self.electron_profile.as_deref());
        if pre.decision == OpenDecision::Writable {
            match locks::lock_project(&self.lock_root, &path) {
                Ok(lock) => {
                    pre.lock = Some(lock);
                    // Staging files a save cut short by Quit Now left.
                    crate::project_io::remove_abandoned_temps(&path);
                    // What a save that was cut short left is settled from
                    // its record: the version it moved aside and never got
                    // to replace is the file again.
                    pre.settled = project_io::settle(&path, &self.host.host());
                }
                Err(e) => {
                    pre.decision =
                        OpenDecision::AsCopy(if e.kind() == std::io::ErrorKind::WouldBlock {
                            CopyReason::Locked
                        } else {
                            CopyReason::UncertainLock
                        })
                }
            }
        }
        // The file itself, where the open is certain to read it: in place,
        // or as a copy (no lock to take, nothing settled).
        if (pre.decision != OpenDecision::Writable || pre.settled.unsynced.is_none())
            && path.is_file()
        {
            pre.opened = Some(project_io::open_project_deferred(&path, OpenOptions::default()));
            if let Some(Ok(opened)) = &mut pre.opened
                && let Some(dir) = self.journal_dir
            {
                let inputs = freshness(journal_inputs(&dir));
                if !inputs.is_empty() {
                    let hash = opened.document.canonical_hash().unwrap_or_default();
                    opened.ensure_history();
                    let ws = opened
                        .file
                        .envelope
                        .workspace
                        .clone()
                        .unwrap_or(Value::Null);
                    let result = crate::journal::recover_from(
                        &dir,
                        Some(&hash),
                        Some(crate::journal::Base {
                            stored: &hash,
                            document: &opened.document,
                            history: opened.history.as_ref(),
                            workspace: Some(&ws),
                        }),
                    );
                    if let Recovery::Recovered(found)
                    | Recovery::Copy {
                        recovered: found, ..
                    } = &result
                    {
                        // The actor uses this to verify a recovery decision.
                        found.document.canonical_hash();
                    }
                    pre.recovery = Some(FileRecovery {
                        dir,
                        inputs,
                        workspace: ws,
                        result,
                    });
                }
            }
        }
        pre
    }
}

/// The disk work of a choice after a failed open, apart from the kernel:
/// finding the versions a save's record proves (each read whole), or
/// putting the chosen one under the project's name (read again, perhaps
/// copied) under the project's lock. The actor hands it to a worker; a
/// direct caller runs it in place.
pub struct DiskJob {
    /// The project file it changes, reserved while it runs.
    path: Option<PathBuf>,
    work: Box<dyn FnOnce() -> Result<ShellReply, KernelFailure> + Send>,
}
impl DiskJob {
    pub fn path(&self) -> Option<&std::path::Path> {
        self.path.as_deref()
    }
    /// **Blocking**: whole-file reads (and perhaps a copy) on the
    /// project's disk.
    pub fn run(self) -> Result<ShellReply, KernelFailure> {
        (self.work)()
    }
}

/// What a save does before the kernel freezes what it writes, apart from
/// the kernel: what the save works out about a long undo history
/// ([`crate::DocumentStore::save_warmup`]), and for a save in place the
/// disk work: the folder of a save that could not sync it is synced again,
/// what an earlier save of the file left is settled, and a file that was
/// renamed since is proven to be the same one (a whole-file read). The
/// actor hands it to a worker; a direct caller runs each step in place.
pub struct SaveJob {
    project: String,
    /// The file a save in place writes.
    path: Option<PathBuf>,
    version: Option<std::sync::Arc<project_io::FileVersion>>,
    unsynced: Option<PathBuf>,
    /// The file the save that could not sync its folder installed: proven
    /// here to be still that save's (a whole-file read when its times
    /// moved), for the save in place to adopt.
    ticket: Option<std::sync::Arc<project_io::FileVersion>>,
    snapshot: Option<(
        std::sync::Arc<pm_model::Document>,
        crate::history::HistorySnapshot,
    )>,
    warm: Box<dyn FnOnce() + Send>,
    host: OwnedHost,
}
/// Recovery information read from the same immutable state as the save.
pub(crate) struct SaveRecoveryProof {
    edition: u64,
    history_steps: crate::history::SavedSteps,
    pub(crate) stripped: std::sync::Arc<pm_model::Document>,
    pub(crate) hash: String,
    pub(crate) history: String,
    pub(crate) rekeyed: bool,
}

impl SaveRecoveryProof {
    pub(crate) fn matches(&self, store: &crate::DocumentStore) -> bool {
        self.edition == store.current().edition()
            && self.history_steps == store.history().saved_steps()
    }
}

/// What a [`SaveJob`] found and did.
pub struct SavePrelude {
    pub(crate) proof: Option<SaveRecoveryProof>,
    pub(crate) project: String,
    path: Option<PathBuf>,
    settled: project_io::Settled,
    /// The folder of the save that could not sync it, and how it went now.
    synced: Option<(PathBuf, Result<(), String>)>,
    /// Whether the file of that save was proven to be still its version:
    /// the stat that proof covers (the same before and after it), or
    /// `None` when it was not proven.
    ticket: Option<Option<project_io::FileStat>>,
}
impl SaveJob {
    pub fn project(&self) -> &str {
        &self.project
    }
    /// **Blocking**: whole-file reads on the project's disk, and seconds
    /// of work on a long undo history.
    pub fn run(self) -> SavePrelude {
        let synced = self.unsynced.map(|dir| {
            let synced = project_io::folder_sync_now(&dir, &self.host.hooks);
            (dir, synced.map_err(|e| e.to_string()))
        });
        let settled = match &self.path {
            Some(path) => project_io::settle(path, &self.host.host()),
            None => project_io::Settled::default(),
        };
        // The proof covers the file only if the name led to the same file,
        // unchanged, before and after it: that stat goes with the proof.
        let ticket = self.ticket.map(|version| {
            let before = project_io::lstat_file(&version.path).ok().flatten();
            let unchanged = version.is_unchanged().unwrap_or(false);
            if let Some(hook) = &self.host.hooks.after_proof {
                hook(&version.path);
            }
            let after = project_io::lstat_file(&version.path).ok().flatten();
            after.filter(|after| unchanged && before.as_ref() == Some(after))
        });
        // Proven once per state of the file: the kernel's own look at it
        // then finds the proof and reads nothing.
        if let (Some(_), Some(version)) = (&self.path, &self.version) {
            let _ = version.moved();
        }
        // Found once and kept where the save looks for it.
        (self.warm)();
        let proof = self.snapshot.map(|(document, history)| {
            let stripped = crate::model::without_derived_key_ids(&document);
            let reopened = crate::model::hash_reopened_stripped(&stripped);
            let actual = document.canonical_hash().unwrap_or_default();
            SaveRecoveryProof {
                edition: document.edition(),
                history_steps: history.saved_steps(),
                stripped,
                rekeyed: reopened.as_ref().is_some_and(|hash| hash != &actual),
                hash: reopened.unwrap_or(actual),
                history: history.identity(),
            }
        });
        SavePrelude {
            proof,
            project: self.project,
            path: self.path,
            settled,
            synced,
            ticket,
        }
    }
}

/// The session metadata member that lists files kept beside the project
/// file which the person has not been told about.
const KEPT_BESIDE: &str = "keptBeside";
fn kept_row(why: &str, path: Option<&std::path::Path>) -> Value {
    let mut m = Map::new();
    m.insert("why", Value::from(why));
    if let Some(path) = path {
        m.insert("path", Value::from(path.to_string_lossy().into_owned()));
    }
    Value::Object(m)
}
fn left_row(left: &project_io::LeftAside) -> Value {
    use project_io::LeftAside::*;
    match left {
        Restored => kept_row("restored", None),
        Kept(path) => kept_row("other", Some(path)),
        Unfinished(path) => kept_row("unfinished", Some(path)),
    }
}
fn leftover_row(left: &project_io::Leftover) -> Value {
    let mut m = Map::new();
    m.insert(
        "path",
        Value::from(left.path.to_string_lossy().into_owned()),
    );
    m.insert("role", Value::from(left.role));
    m.insert(
        "why",
        Value::from(match left.why {
            project_io::Undecided::Unknown => "unknown",
            project_io::Undecided::Several => "several",
            project_io::Undecided::Unreadable => "unreadable",
            project_io::Undecided::Active => "active",
            project_io::Undecided::Elsewhere => "elsewhere",
            project_io::Undecided::Proven => "proven",
        }),
    );
    m.insert("size", Value::from(left.size as f64));
    m.insert("proven", Value::Bool(left.proven));
    if let Some(owner) = &left.owner {
        m.insert("computer", Value::from(owner.computer.as_str()));
        m.insert("user", Value::from(owner.user.as_str()));
        m.insert("at", Value::from(left.at as f64));
    }
    Value::Object(m)
}
fn push_kept(meta: &mut Map, rows: impl IntoIterator<Item = Value>) {
    let mut rows = rows.into_iter().peekable();
    if rows.peek().is_none() {
        return;
    }
    let mut kept = match meta.remove(KEPT_BESIDE) {
        Some(Value::Array(kept)) => kept,
        _ => Vec::new(),
    };
    kept.extend(rows);
    meta.insert(KEPT_BESIDE, Value::Array(kept));
}
fn failure(e: impl std::fmt::Display) -> KernelFailure {
    KernelFailure::Storage(e.to_string())
}
fn realize(k: &Kernel, id: &str) -> Result<Value, KernelFailure> {
    k.refuse_faulted(id)?;
    let store = k
        .project(id)
        .ok_or_else(|| KernelFailure::NoProject(id.into()))?
        .store();
    Ok(pm_model::canonical::realize_project(
        store.snapshot().document.to_value().unwrap_or(Value::Null),
    ))
}
fn with_identity(mut v: Value, id: &str, name: Option<&str>) -> Value {
    if let Value::Object(m) = &mut v {
        m.insert("id", Value::from(id));
        if let Some(name) = name {
            m.insert("name", Value::from(name));
        }
    }
    v
}
/// What recovery replays onto: the opened project's document, history and
/// workspace. A library project's is the state its open begins from (its
/// journals name the stored one); a file's journals name the exact state
/// they began from, so its document is the file's.
fn opened_state(source: &mut OpenSource) -> (pm_model::Document, Option<(crate::History, Value)>) {
    let document = source_document(source);
    let saved = saved_state(source);
    let library = matches!(
        source,
        OpenSource::Library(_) | OpenSource::LibraryWithFile { .. }
    );
    match saved {
        Some((history, workspace)) if library => {
            let (document, history) =
                crate::commands::scene3d::upgrade_document_history(document, history);
            (document, Some((history, workspace)))
        }
        saved => (document, saved),
    }
}
/// The id the opened project has where it is stored.
fn opened_id(source: &OpenSource) -> Option<String> {
    match source {
        OpenSource::File(opened) => crate::model::str_of(opened.document.root()?.get("id")?),
        OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. } => {
            lib.project.get("id")?.as_str()
        }
        _ => None,
    }
    .map(str::to_owned)
}
/// The opened project's canonical document. A file's is shared, not copied.
fn source_document(source: &OpenSource) -> pm_model::Document {
    let value = match source {
        OpenSource::File(opened) => return opened.document.clone(),
        OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. } => {
            project_io::canonical_with_vectors(lib.project.clone())
        }
        OpenSource::Untitled(value) => crate::model::to_canonical(value.clone()),
        _ => crate::model::to_canonical(Value::Null),
    };
    pm_model::Document::new(Some(value), 1)
}
// A durable rebase checkpoint after a clean close contains no unsaved work.
// Compare history and workspace too; document equality alone would hide edits.
fn saved_state(source: &mut OpenSource) -> Option<(crate::History, Value)> {
    match source {
        OpenSource::File(opened) => {
            // A renamed file can acquire its journal after preflight.
            opened.ensure_history();
            Some((
                opened.history.clone().unwrap_or_default(),
                opened.file.envelope.workspace.clone().unwrap_or(Value::Null),
            ))
        }
        OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. } => {
            let canonical = crate::model::to_canonical(lib.project.clone());
            let history = lib.history.as_ref().and_then(|h| {
                crate::History::import(h, canonical.get("compId").and_then(Value::as_str)).ok()
            });
            Some((
                history.unwrap_or_default(),
                lib.workspace
                    .clone()
                    .or_else(|| {
                        lib.session
                            .as_ref()
                            .and_then(|s| s.get("workspace"))
                            .cloned()
                    })
                    .unwrap_or(Value::Null),
            ))
        }
        _ => None,
    }
}

impl Kernel {
    pub fn shell(&mut self, call: ShellCall) -> Result<ShellReply, KernelFailure> {
        let reply = self.shell_call(call);
        self.open_prelude = None;
        self.tell_strays();
        reply
    }
    fn shell_call(&mut self, call: ShellCall) -> Result<ShellReply, KernelFailure> {
        match call {
            ShellCall::AttachLibrary {
                profile,
                format,
                electron_profile,
            } => {
                if self.library.is_some() || !self.sessions.is_empty() {
                    return Err(failure("Library is already attached or sessions are open"));
                }
                // Beta never writes the source Electron profile, even after it quits.
                if electron_profile.as_ref().is_some_and(|p| {
                    p == &profile
                        || (p.canonicalize().ok().is_some()
                            && p.canonicalize().ok() == profile.canonicalize().ok())
                }) {
                    return Ok(ShellReply::Library(OpenDecision::AsCopy(
                        CopyReason::ForeignLibrary,
                    )));
                }
                match LibraryWriter::open(&profile, format, electron_profile.as_deref()) {
                    Ok(writer) => {
                        self.state =
                            crate::state::StateSnapshot::load(writer.store()).map_err(failure)?;
                        let record = profile.join("kernel-state.json");
                        let applied = profile.join("kernel-state.applied");
                        let old = self.state.clone();
                        let mut record_exists = false;
                        let mut apply_record = false;
                        match std::fs::read_to_string(&record) {
                            Ok(text) => {
                                record_exists = true;
                                let modified = std::fs::metadata(&record)
                                    .and_then(|meta| meta.modified()).map_err(failure)?;
                                apply_record = match std::fs::metadata(&applied) {
                                    Ok(marker) => marker.modified().map_err(failure)? < modified,
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                                    Err(e) => return Err(failure(e)),
                                };
                                if apply_record {
                                    let value = pm_model::json::parse(&text).map_err(failure)?;
                                    self.state.restore_durable(&value).map_err(failure)?;
                                } else if !profile.join("kernel-state.pre-agent-storage.json")
                                    .try_exists().map_err(failure)?
                                {
                                    // Current library settings win. Only Agent keys can be
                                    // recovered from the snapshot already applied in .23.
                                    let value = pm_model::json::parse(&text).map_err(failure)?;
                                    self.restore_legacy_agent_settings(&value);
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => return Err(failure(e)),
                        }
                        self.migrate_agent_storage(&profile, record_exists).map_err(failure)?;
                        let next = &self.state;
                        let mut writes: Vec<_> = old
                            .settings
                            .keys()
                            .chain(next.settings.keys())
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .filter_map(|key| {
                                let after = next.settings.get(key);
                                (after != old.settings.get(key))
                                    .then(|| (key.clone(), after.cloned()))
                            })
                            .collect();
                        writes.extend(next.durable_extensions_since(&old));
                        writer.write_settings(writes).map_err(failure)?;
                        if apply_record {
                            crate::persistence::atomic_write(&applied, b"").map_err(failure)?;
                            std::fs::File::open(&profile)
                                .and_then(|dir| dir.sync_all())
                                .map_err(failure)?;
                        }
                        if profile
                            .join("kernel-state.pre-agent-storage.json")
                            .try_exists()
                            .map_err(failure)?
                        {
                            match std::fs::remove_file(&record) {
                                Ok(()) => {}
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                Err(e) => return Err(failure(e)),
                            }
                            let _ = std::fs::remove_file(&applied);
                            std::fs::File::open(&profile)
                                .and_then(|dir| dir.sync_all())
                                .map_err(failure)?;
                        }
                        if let Some(files) = self.project_files() {
                            files.0.attached(writer.store());
                        }
                        self.library = Some(writer);
                        // Telemetry waits for this: Settings' sharing value,
                        // read from the library that just loaded.
                        pm_telemetry::set_sharing(crate::kernel::share_usage(
                            self.state.settings.get(crate::kernel::SHARE_USAGE),
                        ));
                        Ok(ShellReply::Library(OpenDecision::Writable))
                    }
                    Err(decision) => Ok(ShellReply::Library(decision)),
                }
            }
            ShellCall::Open {
                id,
                source,
                electron_profile,
            } => self.open_session(id, source, electron_profile),
            ShellCall::PrepareOpen {
                id,
                source,
                electron_profile,
            } => self.open_session_mode(id, source, electron_profile, RecoveryMode::Ask),
            ShellCall::CopiesOf(handle) => {
                self.check_session(&handle)?;
                Ok(ShellReply::Copies(self.unoffered_copies(&handle.project)))
            }
            ShellCall::KeptBeside(handle) => {
                self.check_session(&handle)?;
                let mut rows = Vec::new();
                if let Some(Destination::File(path)) =
                    self.sessions.get(&handle.project).map(|s| &s.destination)
                {
                    let path = path.clone();
                    let hash = self
                        .project(&handle.project)
                        .and_then(|p| p.store().file().version.clone())
                        .map(|v| v.hash.clone());
                    rows.extend(
                        project_io::kept_notices(&path, hash.as_deref())
                            .iter()
                            .map(|(why, kept)| kept_row(why, kept.as_deref())),
                    );
                }
                if let Some(Value::Array(more)) = self
                    .state
                    .ui
                    .get(&handle.project)
                    .and_then(|ui| ui.session.get(KEPT_BESIDE))
                {
                    rows.extend(more.iter().cloned());
                }
                Ok(ShellReply::Kept(rows))
            }
            ShellCall::KeptSeen {
                session,
                paths,
                restored,
                other,
            } => {
                self.check_session(&session)?;
                if let Some(Destination::File(path)) =
                    self.sessions.get(&session.project).map(|s| &s.destination)
                {
                    project_io::kept_seen(path, &paths, restored);
                }
                // The session's own rows: exactly the ones that were shown.
                let shown = |row: &Value| match row.get("path").and_then(Value::as_str) {
                    Some(path) => paths.iter().any(|p| p.as_os_str() == path),
                    None => restored,
                };
                let rows = std::sync::Arc::make_mut(&mut self.state.ui)
                    .get_mut(&session.project)
                    .and_then(|ui| std::sync::Arc::make_mut(&mut ui.session).as_object_mut());
                if other
                    && let Some(meta) = rows
                    && let Some(Value::Array(mut kept)) = meta.remove(KEPT_BESIDE)
                {
                    let before = kept.len();
                    kept.retain(|row| !shown(row));
                    let changed = kept.len() != before;
                    if !kept.is_empty() {
                        meta.insert(KEPT_BESIDE, Value::Array(kept));
                    }
                    if changed {
                        self.save_session_meta(&session.project)?;
                    }
                }
                Ok(ShellReply::Kept(Vec::new()))
            }
            call @ (ShellCall::Leftovers(_) | ShellCall::UseLeftover { .. }) => {
                match self.disk_job(&call)? {
                    Some(job) => job.run(),
                    None => Err(failure("Nothing to do")),
                }
            }
            ShellCall::CancelRecovery { ticket } => {
                // Prepared recovery owns only a read result and file lock.
                // Dropping it neither applies nor rejects the journal's work.
                self.pending_recovery.remove(&ticket);
                Ok(ShellReply::RecoveryCancelled)
            }
            ShellCall::ForgetRecovery { ticket } => {
                self.pending_recovery.remove(&ticket);
                Ok(ShellReply::Kept(Vec::new()))
            }
            ShellCall::DecideRecovery { ticket, decision } => {
                let mut pending = self
                    .pending_recovery
                    .remove(&ticket)
                    .ok_or_else(|| failure("Recovery choice expired; prepare the open again"))?;
                if let Some(prepared) = pending.prepared.take() {
                    let journals =
                        self.project_dir(match (&prepared.from_other, &prepared.destination) {
                            (Some(other), _) => other,
                            (None, Destination::Library(slot)) => slot,
                            _ => &prepared.id,
                        });
                    let library = self.library.as_ref().map(|w| w.store().dir().to_path_buf());
                    if freshness(prepared.inputs(journals, library.as_deref())) == pending.fresh {
                        return self.settle_open(*prepared, Some(decision));
                    }
                }
                self.open_session_mode(
                    pending.id,
                    pending.source,
                    pending.electron_profile,
                    RecoveryMode::Decide(decision, pending.stamp),
                )
            }
            ShellCall::AbortSave { session, ticket } => {
                self.check_session(&session)?;
                let s = &self.sessions[&session.project];
                if s.pending_save.as_ref().is_none_or(|p| p.ticket != ticket)
                    || self.project(&session.project).unwrap().store().is_saving()
                {
                    return Err(failure("Save is still in flight or ticket expired"));
                }
                let pending = self
                    .sessions
                    .get_mut(&session.project)
                    .unwrap()
                    .pending_save
                    .take();
                if let Some(pending) = pending {
                    self.file_save_failed(&session.project, pending.was);
                }
                Ok(ShellReply::Changed(true))
            }
            ShellCall::DeferClose(handle) => {
                self.ensure_closable(&handle)?;
                self.flush_project(&handle.project)?;
                self.remove_closed_project(&handle.project);
                Ok(ShellReply::Closed {
                    recovery_copy: None,
                })
            }
            ShellCall::DiscardClose(handle) => {
                self.ensure_closable(&handle)?;
                self.archive_journal(&handle.project)?;
                self.remove_closed_project(&handle.project);
                Ok(ShellReply::Closed {
                    recovery_copy: None,
                })
            }
            ShellCall::DurabilityBarrier => {
                self.durability_barrier()?;
                Ok(ShellReply::Durable)
            }
            ShellCall::PrepareQuit => {
                // A stopped project is never compacted: its journal is the work.
                for session in self.sessions.values() {
                    if self.fault(&session.handle.project).is_none() {
                        self.ensure_idle(&session.handle)?;
                    }
                }
                self.compacting = true;
                let result = self.compact_all(false);
                self.compacting = false;
                let result = result?;
                self.durability_barrier()?;
                Ok(result)
            }
            ShellCall::ReleaseLibrary => {
                // A quit closed every project a window shows before this. One
                // still open has no window to ask in (an agent's project
                // nobody showed, an open nothing adopted): it leaves as a
                // deferred close leaves it, its acknowledged edits durable in
                // its journal for the next open to offer, its file as saved.
                // Refusing here refused every later quit as well.
                let unshown: Vec<String> = self.sessions.keys().cloned().collect();
                for project in unshown {
                    self.flush_project(&project)?;
                    self.remove_closed_project(&project);
                }
                if let Some(writer) = self.library.take() {
                    let flushed = writer.flush();
                    // Dropping the writer stops it and releases library.lock.
                    drop(writer);
                    flushed.map_err(failure)?;
                }
                Ok(ShellReply::Durable)
            }
            ShellCall::Save(handle) => {
                self.check_session(&handle)?;
                self.save_session_marked(&handle, None, true)
            }
            ShellCall::SaveAs {
                session,
                path,
                replace,
            } => {
                self.check_session(&session)?;
                self.save_session_marked(&session, Some((path, replace)), true)
            }
            ShellCall::Close(handle) if self.fault(&handle.project).is_some() => {
                // Nothing of a stopped project is written: its journal holds
                // every edit acknowledged before the error, and the next open
                // offers to recover it.
                self.ensure_closable(&handle)?;
                self.flush_project(&handle.project)?;
                self.remove_closed_project(&handle.project);
                Ok(ShellReply::Closed {
                    recovery_copy: None,
                })
            }
            ShellCall::Close(handle) => {
                self.ensure_idle(&handle)?;
                self.flush_project(&handle.project)?;
                // A file that already holds everything is not rewritten, nor
                // the project's own library slot when it holds the project as
                // it is (a recovered copy closed untouched rewrote its whole
                // body for 15-20 s, run 22).
                let store = self.project(&handle.project).unwrap().store();
                let unchanged = match &self.sessions[&handle.project].destination {
                    Destination::File(_) => !store.needs_save(),
                    Destination::Library(slot) => {
                        if std::env::var_os("PM_SAVE_TRACE").is_some() {
                            eprintln!(
                                "PM_SAVE close {}: own slot {}, unsaved {}, as saved {}, upgraded {}, slot holds {}",
                                handle.project,
                                slot == &handle.project,
                                store.needs_save(),
                                store.as_saved(),
                                store.upgraded_on_open(),
                                self.library_slot_holds(slot, store),
                            );
                        }
                        slot == &handle.project
                            && store.as_saved()
                            && self.library_slot_holds(slot, store)
                    }
                };
                // Nothing edited since it opened or was saved: what the close
                // writes keeps the row's edit time (PM-392).
                let edited = self.project(&handle.project).unwrap().store().needs_save();
                let recovery_copy = if unchanged {
                    // A layout change is no edit: the project's own workspace
                    // record, which the next open prefers, takes it too, and
                    // both are flushed before the journal holding it goes.
                    // (One flush: the meta's write below flushes both.)
                    if let Destination::Library(slot) = &self.sessions[&handle.project].destination
                        && let Some(writer) = &self.library
                    {
                        let workspace = self.project(&handle.project).unwrap().workspace().clone();
                        writer
                            .set(&format!("projectWorkspace.{slot}"), workspace)
                            .map_err(failure)?;
                    }
                    self.save_session_meta(&handle.project)?;
                    None
                } else {
                    let kept = (!edited)
                        .then(|| self.library.as_ref().map(|w| w.keep_time(true)))
                        .flatten();
                    let saved = self.save_session_marked(&handle, None, edited);
                    if let (Some(w), Some(was)) = (&self.library, kept) {
                        w.keep_time(was);
                    }
                    let saved = saved?;
                    let ShellReply::Saved {
                        recovery_copy,
                        displaced,
                        ..
                    } = saved
                    else {
                        unreachable!()
                    };
                    // Nobody sees this save's reply: the save's record keeps
                    // what it kept, and the next open says it.
                    let _ = displaced;
                    recovery_copy
                };
                crate::fault_injection::hit(crate::fault_injection::Stage::InClose);
                // What this close made durable before its journal goes: its
                // own journal, the library, the queued durability work. Not
                // every other open project's journal: that made each close
                // of a quit with nine tabs sync all nine (run 24: 6 s).
                self.close_barrier(&handle.project)?;
                let journals = self.project_dir(&handle.project);
                // A volume that could not prove the save durable may still
                // lose it: the journal stays (and its local copy, see `local_copy`).
                let proven = !self.unproven.contains(&handle.project);
                self.remove_closed_project(&handle.project);
                // Saved where it belongs and durable: the journal holds nothing
                // more. Left behind, every quit reopened the project to compact
                // it, and a later open asked to recover work that was saved.
                if recovery_copy.is_none()
                    && proven
                    && let Some(dir) = journals
                {
                    for session in crate::journal::sessions(&dir) {
                        std::fs::remove_dir_all(session).map_err(failure)?;
                    }
                }
                Ok(ShellReply::Closed { recovery_copy })
            }
            ShellCall::CompactAll => {
                self.compacting = true;
                let result = self.compact_all(true);
                self.compacting = false;
                result
            }
            ShellCall::Recent => {
                let w = self
                    .library
                    .as_ref()
                    .ok_or_else(|| failure("Attach a native library first"))?;
                let mut rows = w.rows("projects").map_err(failure)?;
                rows.sort_by(|a, b| {
                    b.get("at")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .total_cmp(&a.get("at").and_then(Value::as_f64).unwrap_or(0.0))
                });
                Ok(ShellReply::Recent(rows))
            }
            ShellCall::Trash(id) => {
                if self.sessions.values().any(|s| {
                    s.handle.project == id
                        || matches!(&s.destination, Destination::Library(p) if p == &id)
                }) {
                    return Err(failure("Close the project before moving it to trash"));
                }
                Ok(ShellReply::Changed(
                    self.library
                        .as_ref()
                        .ok_or_else(|| failure("No library"))?
                        .trash(&id)
                        .map_err(failure)?,
                ))
            }
            ShellCall::Takes => {
                let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
                Ok(ShellReply::Recent(w.rows("takes").map_err(failure)?))
            }
            ShellCall::ReplaceTakes { expected, next } => {
                let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
                if w.rows("takes").map_err(failure)? != expected {
                    return Ok(ShellReply::Changed(false));
                }
                w.set("takes", Value::Array(next)).map_err(failure)?;
                w.flush().map_err(failure)?;
                Ok(ShellReply::Changed(true))
            }
            ShellCall::Archive(ids) => {
                if let Some(ids) = &ids
                    && self.sessions.values().any(|s| {
                        ids.contains(&s.handle.project)
                            || matches!(&s.destination, Destination::Library(p) if ids.contains(p))
                    })
                {
                    return Err(failure("Close the project before deleting it"));
                }
                let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
                Ok(ShellReply::Changed(w.archive(ids.as_deref()).map_err(failure)? > 0))
            }
            ShellCall::ExpireTrash(cutoff) => Ok(ShellReply::Changed(
                self.library
                    .as_ref()
                    .ok_or_else(|| failure("No library"))?
                    .expire_trash(cutoff)
                    .map_err(failure)?
                    > 0,
            )),
            ShellCall::HiddenRows => Ok(ShellReply::Recent(self.hidden_rows()?)),
            ShellCall::ShowHidden(mut ids) => {
                let hidden = self.hidden_rows()?;
                ids.retain(|id| {
                    hidden.iter().any(|r| r.get("id").and_then(Value::as_str) == Some(id))
                });
                let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
                w.show_entries(&ids).map_err(failure)?;
                Ok(ShellReply::Changed(!ids.is_empty()))
            }
            ShellCall::Restore(id) => Ok(ShellReply::Changed(
                self.library
                    .as_ref()
                    .ok_or_else(|| failure("No library"))?
                    .restore(&id)
                    .map_err(failure)?,
            )),
            ShellCall::Rename { project, name } => self.rename_closed(&project, &name),
            ShellCall::Duplicate { project, id, name } => {
                let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
                if w.store().load(&id).map_err(failure)?.is_some() {
                    return Err(failure("Copy id already exists"));
                }
                if let Some((open_id, session)) = self.sessions.iter().find(|(open_id, s)| {
                    *open_id == &project
                        || matches!(&s.destination, Destination::Library(slot) if slot == &project)
                }) {
                    let p = self.project(open_id).unwrap();
                    let copy = crate::library::LibraryProject {
                        id: id.clone(),
                        project: realize(self, open_id)?,
                        history: Some(p.store().history().snapshot().to_saved_packed()),
                        workspace: Some(p.workspace().clone()),
                        session: Some(
                            self.state
                                .ui
                                .get(open_id)
                                .map(|u| u.to_session())
                                .unwrap_or_else(|| (*session.meta).clone()),
                        ),
                        journal_applied: 0,
                        journal_skipped: 0,
                        from_autosave: false,
                    };
                    self.duplicate_slot(&id, &name, copy, Some(p.store().file().clone()))?;
                    return Ok(ShellReply::Changed(true));
                }
                let p = match w.store().load(&project).map_err(failure)? {
                    Some(p) => p,
                    None => self.file_entry_project(&project)?,
                };
                let associated = p
                    .session
                    .as_ref()
                    .and_then(|m| m.get("file"))
                    .and_then(|f| f.get("path"))
                    .and_then(Value::as_str)
                    .and_then(|path| {
                        project_io::open_project(std::path::Path::new(path), OpenOptions::default())
                            .ok()
                    })
                    .map(|o| o.file);
                self.duplicate_slot(&id, &name, p, associated)?;
                Ok(ShellReply::Changed(true))
            }
        }
    }
    pub fn session_metadata(&self, id: &str) -> Option<SessionMetadata> {
        let s = self.sessions.get(id)?;
        Some(SessionMetadata {
            handle: s.handle.clone(),
            metadata: s.meta.clone(),
            destination: match &s.destination {
                Destination::Library(id) => SessionDestination::Library(id.clone()),
                Destination::File(path) => SessionDestination::File(path.clone()),
            },
        })
    }
    /// [`ensure_idle`](Self::ensure_idle) for a close that saves nothing: a
    /// project stopped by an internal error closes even with an edit open.
    fn ensure_closable(&self, handle: &SessionHandle) -> Result<(), KernelFailure> {
        if self.fault(&handle.project).is_none() {
            return self.ensure_idle(handle);
        }
        self.check_session(handle)?;
        if self.project(&handle.project).unwrap().store().is_saving()
            || self.preparing.contains(&handle.project)
        {
            return Err(failure("A save is in flight; close again when it finishes"));
        }
        Ok(())
    }
    fn ensure_idle(&self, handle: &SessionHandle) -> Result<(), KernelFailure> {
        self.check_session(handle)?;
        self.refuse_faulted(&handle.project)?;
        let p = self.project(&handle.project).unwrap();
        if p.store().is_saving()
            || self.sessions[&handle.project].pending_save.is_some()
            || self.preparing.contains(&handle.project)
        {
            return Err(failure(
                "A save is in flight; finish it before saving or closing",
            ));
        }
        if p.open_entry().is_some() {
            return Err(failure("Finish the active edit before saving or closing"));
        }
        Ok(())
    }
    /// Freeze an independent packed export. It neither adopts a destination
    /// nor changes the live save/dirty/history state.
    pub fn prepare_session_export(
        &self,
        session: SessionHandle,
        document: u64,
        path: PathBuf,
    ) -> Result<crate::SavePlan, KernelFailure> {
        self.check_session(&session)?;
        self.refuse_faulted(&session.project)?;
        let project = self
            .project(&session.project)
            .ok_or_else(|| failure("Project closed"))?;
        if project.store().doc_id() != document {
            return Err(failure("Project changed before export"));
        }
        let mut plan = project
            .store()
            .prepare_portable_export(path)
            .map_err(failure)?;
        plan.workspace = Some(project.workspace().clone());
        plan.carry_fonts(self.project_fonts(), document);
        Ok(plan)
    }

    /// Freeze a file save on the actor; the worker owns disk IO only.
    pub fn prepare_session_save(
        &mut self,
        session: SessionHandle,
        path: Option<PathBuf>,
        replace: bool,
    ) -> Result<SessionSave, KernelFailure> {
        let prepared = self.prepare_save_of(session, path, replace);
        self.save_prelude = None;
        self.tell_strays();
        prepared
    }
    fn prepare_save_of(
        &mut self,
        session: SessionHandle,
        path: Option<PathBuf>,
        replace: bool,
    ) -> Result<SessionSave, KernelFailure> {
        self.ensure_idle(&session)?;
        // A save whose folder did not sync is adopted first, by a save in
        // place and by a Save As to that same file again (which is then a
        // save in place of the file the session has become).
        let mut path = path;
        let again = self.sessions[&session.project]
            .unfinalized
            .as_ref()
            .is_some_and(|ticket| ticket.path.is_some() && ticket.path == path);
        // As [`adopts`] decides it for the save's worker.
        if path.is_none() || again {
            self.adopt_unfinalized(&session.project)?;
            if again
                && matches!(&self.sessions[&session.project].destination,
                    Destination::File(now) if Some(now) == path.as_ref())
            {
                path = None;
            }
        }
        // A Save As to the file the session already is (the same name
        // chosen again, Replace) is a save in place: its lock is the
        // session's own, and taking it again failed with an OS error.
        if path
            .as_deref()
            .is_some_and(|p| self.is_own_file(&session.project, p))
        {
            path = None;
        }
        if path.is_none() {
            self.follow_file(&session.project);
        }
        let mut lock = None;
        if let Some(path) = &path {
            if locks::open_decision(path, None) != OpenDecision::Writable {
                return Err(failure("Choose a writable local destination"));
            }
            lock = Some(self.lock_project(path).map_err(failure)?);
        } else if !matches!(
            self.sessions[&session.project].destination,
            Destination::File(_)
        ) {
            return Err(failure(
                "Library saves use ShellCall::Save; file handoff needs SaveAs",
            ));
        }
        let why = self.unsaved_edits(&session.project);
        let was = self.identify_for_save(&session.project, path.as_deref())?;
        let frozen = self.freeze_file_save(&session, path.clone(), replace, was.as_ref());
        if frozen.is_err() {
            self.file_save_failed(&session.project, was.clone());
        }
        let plan = frozen?;
        let ticket = crate::new_id("save");
        self.sessions
            .get_mut(&session.project)
            .unwrap()
            .pending_save = Some(PendingSave {
            ticket: ticket.clone(),
            path,
            lock,
            revision: plan.revision,
            why,
            was,
        });
        Ok(SessionSave {
            session,
            ticket,
            plan,
        })
    }
    fn freeze_file_save(
        &mut self,
        session: &SessionHandle,
        path: Option<PathBuf>,
        replace: bool,
        was: Option<&crate::project_files::Was>,
    ) -> Result<crate::SavePlan, KernelFailure> {
        let target = path.map_or(SaveTarget::InPlace, |path| SaveTarget::SaveAs {
            path,
            replace,
        });
        let mut options = self.save_options(&session.project);
        options.extensions = self.extensions_of(&session.project, was);
        let stripped = self
            .save_prelude
            .as_ref()
            .filter(|prelude| prelude.project == session.project)
            .and_then(|prelude| prelude.proof.as_ref())
            .filter(|proof| proof.matches(self.project(&session.project).unwrap().store()))
            .map(|proof| proof.stripped.clone());
        let p = self.project_mut(&session.project).unwrap();
        let workspace = p.workspace().clone();
        p.store_mut().set_workspace(Some(workspace));
        let plan = p
            .store_mut()
            .prepare_save_with_document(target, options, stripped)
            .map_err(failure)?;
        // Durable before the worker can replace the file the journal is
        // based on; edits while it runs are journalled after this point.
        // Without it the save does not start (the plan and lock drop here).
        self.mark_save_point(&session.project, &plan.document, plan.revision)?;
        Ok(plan)
    }
    pub fn finish_session_save(
        &mut self,
        completion: SessionSaveCompletion,
    ) -> Result<ShellReply, KernelFailure> {
        let finished = self.finish_save_of(completion);
        self.tell_strays();
        finished
    }
    fn finish_save_of(
        &mut self,
        completion: SessionSaveCompletion,
    ) -> Result<ShellReply, KernelFailure> {
        let SessionSaveCompletion {
            session,
            ticket,
            result,
            put_back,
        } = completion;
        self.check_session(&session)?;
        if self.sessions[&session.project]
            .pending_save
            .as_ref()
            .is_none_or(|p| p.ticket != ticket)
        {
            return Err(failure("Save ticket expired"));
        }
        let pending = self
            .sessions
            .get_mut(&session.project)
            .unwrap()
            .pending_save
            .take()
            .unwrap();
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(crate::ProjectIoError::Finalize {
                message,
                receipt: Some(mut receipt),
            }) => {
                // Kept as a ticket, not as a save still running: with where
                // a Save As went and the lock taken there.
                receipt.ticket = std::sync::Arc::new(());
                self.sessions.get_mut(&session.project).unwrap().unfinalized = Some(Unfinalized {
                    receipt,
                    path: pending.path,
                    lock: pending.lock,
                });
                return Err(failure(crate::ProjectIoError::Finalize {
                    message,
                    receipt: None,
                }));
            }
            Err(e) => {
                self.adopt_put_back(&session.project, &e, put_back);
                self.file_save_failed(&session.project, pending.was);
                return Err(failure(e));
            }
        };
        self.sessions.get_mut(&session.project).unwrap().unfinalized = None;
        let displaced = self.note_changed(&session.project, &receipt);
        self.note_unproven(&session.project, receipt.unproven);
        // Written from the snapshot frozen before the error; the slot and the
        // journal base keep their state (recovery offers a copy if they differ).
        self.refuse_faulted(&session.project)?;
        self.project_mut(&session.project)
            .unwrap()
            .store_mut()
            .finish_save(receipt)
            .map_err(failure)?;
        self.save_published(&session.project);
        if let Some(path) = pending.path {
            let s = self.sessions.get_mut(&session.project).unwrap();
            s.destination = Destination::File(path);
            s.lock = pending.lock;
        }
        let saved = self.sessions.get_mut(&session.project).unwrap();
        saved.unsaved_new = false;
        saved.saved_revision = pending.revision;
        self.file_saved(&session.project, pending.why, pending.was);
        if self.library.is_some() {
            self.save_library_slot(&session.project, &session.project, false)?;
        }
        // Newer edits remain dirty, journalled against the older base. Recovery
        // offers a copy if the file and journal bases differ.
        let store = self.project(&session.project).unwrap().store();
        if store.revision() == pending.revision
            && !store.is_dirty()
            && !store.has_pending_metadata()
        {
            self.rebase_journal(&session.project)?;
        }
        self.flush_project(&session.project)?;
        Ok(ShellReply::Saved {
            session,
            recovery_copy: None,
            displaced,
        })
    }
    /// Whether a session of this library project, which has `meta`, ended
    /// without saving. A copy of another project keeps its journal under that
    /// project's id (PM-360). An older build's journal counts when it is newer
    /// than the slot, which only a load tells.
    fn left_unsaved(&self, project: &str, meta: Option<&Value>) -> Result<bool, KernelFailure> {
        let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
        let store = w.store();
        let journals = [
            Some(project.to_owned()),
            meta.and_then(|m| m.get("copyOf")?.get("entry")?.as_str())
                .map(str::to_owned),
        ];
        Ok(journals.iter().flatten().any(|id| {
            self.project_dir(id)
                .is_some_and(|dir| !crate::journal::sessions(&dir).is_empty())
        }) || (store
            .read(&format!("projectJournal.{project}"))
            .map_err(failure)?
            .is_some()
            && store
                .load(project)
                .map_err(failure)?
                .is_some_and(|p| p.journal_applied > 0)))
    }
    fn hidden_rows(&self) -> Result<Vec<Value>, KernelFailure> {
        let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
        let mut hidden = vec![];
        for row in w.rows("projects").map_err(failure)? {
            if row.get("unsavedNew").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
            let open = self.sessions.values().any(|s| {
                s.handle.project == id
                    || matches!(&s.destination, Destination::Library(slot) if slot == id)
            });
            // One that can't be read stays as it is, and holds up no other.
            let meta = w.store().read(&format!("projectMeta.{id}"));
            if !open && meta.is_ok_and(|m| matches!(self.left_unsaved(id, m.as_ref()), Ok(false))) {
                hidden.push(row);
            }
        }
        Ok(hidden)
    }
    /// [`ShellCall::Rename`].
    fn rename_closed(&mut self, project: &str, name: &str) -> Result<ShellReply, KernelFailure> {
        let name = name.trim();
        if name.is_empty() {
            return Err(failure("A project needs a name"));
        }
        if let Some(s) = self.sessions.values().find(|s| {
            s.handle.project == project
                || matches!(&s.destination, Destination::Library(slot) if slot == project)
        }) {
            return Err(KernelFailure::AlreadyOpen(s.handle.project.clone()));
        }
        let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
        let store = w.store();
        let meta = store
            .read(&format!("projectMeta.{project}"))
            .map_err(failure)?;
        if meta.as_ref().is_some_and(|m| m.get("file").is_some())
            && !store.dir().join(format!("project.{project}.json")).exists()
        {
            // A file's entry: the file holds the name, renamed by opening it.
            return Ok(ShellReply::Changed(false));
        }
        // Work a session left without saving is replayed onto what the slot
        // holds; a rename would change that base, and the next open could
        // not offer the work.
        if self.left_unsaved(project, meta.as_ref())? {
            return Ok(ShellReply::HasUnsavedWork);
        }
        // Only the name in Home's row, kept in its place with its date: the
        // body of a long project is hundreds of megabytes, and the next open
        // names the project from its row.
        if !w.rename_entry(project, name).map_err(failure)? {
            return Err(failure("Library project is missing"));
        }
        Ok(ShellReply::Changed(true))
    }
    fn duplicate_slot(
        &self,
        id: &str,
        name: &str,
        p: crate::library::LibraryProject,
        file: Option<project_io::ProjectFile>,
    ) -> Result<(), KernelFailure> {
        let w = self.library.as_ref().ok_or_else(|| failure("No library"))?;
        let mut meta = p.session.unwrap_or(Value::Null);
        // A copy that named the original's file would reopen as that file;
        // one that kept the record of what a copy stands in for would be
        // taken up in that copy's place (`copy_of`, `copy_of_entry`). A
        // duplicate is a project of its own.
        if let Value::Object(m) = &mut meta {
            m.remove("file");
            m.remove("embeddedMedia");
            m.remove("copyOf");
        }
        let ws = p.workspace.unwrap_or(Value::Null);
        let history = p.history.unwrap_or(Value::Null);
        if let Some(file) = file.filter(|f| !f.media.is_empty()) {
            let canonical = crate::model::to_canonical(p.project.clone());
            let comp = canonical.get("compId").and_then(Value::as_str);
            let imported = crate::History::import(&history, comp).unwrap_or_default();
            let mut store =
                crate::DocumentStore::adopt(pm_model::Document::new(Some(canonical), 1), imported);
            store.inherit_file(file);
            store.set_workspace(Some(ws.clone()));
            let path = w
                .store()
                .dir()
                .parent()
                .unwrap()
                .join("recovery-files")
                .join(format!("{id}.pmv"));
            std::fs::create_dir_all(path.parent().unwrap()).map_err(failure)?;
            let receipt = store
                .prepare_save(
                    SaveTarget::SaveAs {
                        path,
                        replace: false,
                    },
                    self.save_options(id),
                )
                .map_err(failure)?
                .run()
                .map_err(failure)?;
            store.finish_save(receipt).map_err(failure)?;
            meta = file_metadata(meta, &store);
        }
        w.save_project(
            id,
            with_identity(p.project, id, Some(name)),
            history,
            ws,
            meta,
        )
        .map_err(failure)
    }
    fn compact_all(&mut self, into_files: bool) -> Result<ShellReply, KernelFailure> {
        let handles: Vec<_> = self
            .sessions
            .values()
            .filter(|s| into_files || matches!(s.destination, Destination::Library(_)))
            .filter(|s| self.fault(&s.handle.project).is_none())
            .map(|s| s.handle.clone())
            .collect();
        let mut projects = 0;
        let mut recovery_copies = Vec::new();
        for handle in handles {
            if let ShellReply::Saved {
                recovery_copy,
                displaced,
                ..
            } = self.shell(ShellCall::Save(handle.clone()))?
            {
                projects += 1;
                recovery_copies.extend(recovery_copy);
                // A quit has no window to say it in: the save's record keeps
                // what it kept, and the next open says it.
                let _ = displaced;
            }
        }
        // A journal of a project no window has open is work nobody has
        // chosen to keep: a quit leaves it as it is, for the Recover
        // question at that project's next open. Only what the person keeps
        // open, recovered work they accepted included, is saved above.
        // Folding it in unasked made "— Recovered" and "— Native" entries
        // on its own (acceptance run 16) and saved edits nobody accepted.
        Ok(ShellReply::Compacted {
            projects,
            recovery_copies,
        })
    }
    fn check_session(&self, handle: &SessionHandle) -> Result<(), KernelFailure> {
        if self
            .sessions
            .get(&handle.project)
            .is_some_and(|s| &s.handle == handle)
        {
            Ok(())
        } else {
            Err(failure("Session is closed or has been replaced"))
        }
    }
    fn open_session(
        &mut self,
        id: String,
        source: SessionSource,
        electron_profile: Option<PathBuf>,
    ) -> Result<ShellReply, KernelFailure> {
        if crate::library::parse_key(&format!("project.{id}")).is_none() {
            return Err(failure("Invalid project id"));
        }
        if self.project(&id).is_some() {
            return Err(KernelFailure::AlreadyOpen(id));
        }
        self.open_session_mode(id, source, electron_profile, RecoveryMode::Legacy)
    }
    fn open_session_mode(
        &mut self,
        id: String,
        source: SessionSource,
        electron_profile: Option<PathBuf>,
        mode: RecoveryMode,
    ) -> Result<ShellReply, KernelFailure> {
        if self.project(&id).is_some() {
            return Err(KernelFailure::AlreadyOpen(id));
        }
        let mut prelude = self.open_prelude.take();
        if let Some(prelude) = &prelude {
            if let Err(error) = &prelude.durability {
                return Err(KernelFailure::Journal(error.clone()));
            }
        } else if let Some(d) = self.durability() {
            d.barrier()
                .map_err(|e| KernelFailure::Journal(e.to_string()))?;
        }
        // A library entry that stands for an external file is that file. The
        // file route gives it the same journal base, lock and recovery as
        // opening the file itself, so recents never turns a recover into a copy.
        // The disk work of a file open, when a worker did it already.
        let source = match source {
            SessionSource::Library { profile, project }
                if project == id && self.owns_library(&profile) =>
            {
                // A file a save was cut short on is still that file: its last
                // saved version waits beside its path, and the file route
                // puts it back.
                let entry = self.file_entry(&project);
                let file_route = match (&prelude, &entry) {
                    (Some(pre), Some(path)) if pre.path == *path => pre.file_route,
                    (_, Some(path)) => path.is_file() || project_io::pending(path),
                    _ => false,
                };
                match entry.filter(|_| file_route) {
                    Some(path) => SessionSource::File(path),
                    None => SessionSource::Library { profile, project },
                }
            }
            source => source,
        };
        let original_source = source.clone();
        let created = matches!(source, SessionSource::Created(_));
        let mut decision = OpenDecision::Writable;
        let mut lock = None;
        let mut meta = Value::Object(Map::new());
        let mut rejected_history = None;
        // A file entry whose unsaved work may be this file's (id, file name).
        let mut maybe_left: Option<(String, String)> = None;
        let mut pre_recovered = None;
        let (mut source, destination, base) = match source {
            SessionSource::New(value) | SessionSource::Created(value) => {
                let w = self
                    .library
                    .as_ref()
                    .ok_or_else(|| failure("Attach a native library first"))?;
                if w.store().load(&id).map_err(failure)?.is_some() {
                    return Err(failure("Project id already exists"));
                }
                if created && let Value::Object(m) = &mut meta {
                    m.insert("unsavedNew", Value::Bool(false));
                }
                let value = with_identity(value, &id, None);
                let hash = crate::kernel::base_hash_of(&value);
                (
                    OpenSource::Untitled(value),
                    Destination::Library(id.clone()),
                    hash,
                )
            }
            SessionSource::Library { profile, project } => {
                if let Some(s) = self.sessions.values().find(
                    |s| matches!(&s.destination, Destination::Library(slot) if slot == &project),
                ) {
                    return Err(KernelFailure::AlreadyOpen(s.handle.project.clone()));
                }
                let reader = LibraryStore::open(&profile);
                let Some(mut p) = reader.load(&project).map_err(failure)? else {
                    // A file's entry has no body of its own (save_file_entry):
                    // its unsaved work is in the journal.
                    let file = reader
                        .read(&format!("projectMeta.{project}"))
                        .ok()
                        .flatten()
                        .is_some_and(|m| m.get("file").is_some());
                    if !file {
                        return Err(failure("Library project is missing"));
                    }
                    if !self.owns_library(&profile) {
                        return Err(failure("The project’s file isn’t available"));
                    }
                    return self.open_without_file(
                        id,
                        &project,
                        mode,
                        original_source,
                        electron_profile,
                    );
                };
                // Renamed while no window had it open: the row has the name.
                if let Some(name) = reader.renamed(&project).map_err(failure)?
                    && let Value::Object(m) = &mut p.project
                {
                    m.insert("name", Value::from(name));
                }
                let owned = self.library.as_ref().is_some_and(|w| {
                    w.store().dir().canonicalize().ok() == reader.dir().canonicalize().ok()
                });
                decision = if owned {
                    OpenDecision::Writable
                } else {
                    OpenDecision::AsCopy(CopyReason::ForeignLibrary)
                };
                let policy = locks::open_decision(&profile, electron_profile.as_deref());
                if policy != OpenDecision::Writable {
                    decision = policy;
                }
                // Its file is gone (an earlier copy's backing file, a file
                // of the original app's that is not here). A project of this
                // library still has its body here and opens as itself, into
                // its own slot: a copy made on its own at each open or
                // restore was one more Home entry nobody asked for, and the
                // next open of that copy made another (PM-361, PM-421).
                // Only a project that can't open as itself anyway is copied.
                let offline = p
                    .session
                    .as_ref()
                    .and_then(|m| m.get("file"))
                    .and_then(|f| f.get("path"))
                    .and_then(Value::as_str)
                    .is_some_and(|p| !std::path::Path::new(p).is_file());
                if offline && decision != OpenDecision::Writable {
                    decision = OpenDecision::AsCopy(CopyReason::OfflineFile);
                }
                meta = p.session.clone().unwrap_or(meta);
                rejected_history = p.history.clone();
                let hash = crate::kernel::base_hash_of(&p.project);
                let media_only = meta.get("file").is_none() && meta.get("embeddedMedia").is_some();
                let association = meta.get("file").or_else(|| meta.get("embeddedMedia"));
                let associated = association
                    .and_then(|m| m.get("path"))
                    .and_then(Value::as_str)
                    .map(std::path::Path::new)
                    .and_then(|path| {
                        if media_only {
                            // A migrated copy: the original app's file lends
                            // media per asset, never as a whole.
                            let store = owned.then(|| {
                                reader
                                    .dir()
                                    .parent()
                                    .map(|p| p.join(crate::library_media::DIR))
                            });
                            crate::embedded_media::for_copy(path, &p, store.flatten().as_deref())
                        } else {
                            project_io::open_project(path, OpenOptions::default())
                                .ok()
                                .map(|o| o.file)
                        }
                    });
                let mut target = Destination::Library(project.clone());
                if owned
                    && !media_only
                    && decision == OpenDecision::Writable
                    && let Some(file) = &associated
                    && let Some(path) = &file.path
                {
                    let backing = self
                        .library
                        .as_ref()
                        .unwrap()
                        .store()
                        .dir()
                        .parent()
                        .unwrap()
                        .join("recovery-files");
                    if !path.starts_with(backing) {
                        if let Some(s) = self
                            .sessions
                            .values()
                            .find(|s| matches!(&s.destination, Destination::File(p) if p == path))
                        {
                            return Err(KernelFailure::AlreadyOpen(s.handle.project.clone()));
                        }
                        let saved_hash = p
                            .session
                            .as_ref()
                            .and_then(|m| m.get("file"))
                            .and_then(|f| f.get("savedHash"))
                            .and_then(Value::as_str);
                        if saved_hash
                            .is_some_and(|h| file.version.as_ref().is_some_and(|v| v.hash != h))
                        {
                            decision = OpenDecision::AsCopy(CopyReason::ChangedOnDisk);
                        } else {
                            decision = locks::open_decision(path, electron_profile.as_deref());
                            if decision == OpenDecision::Writable {
                                match self.lock_project(path) {
                                    Ok(l) => {
                                        lock = Some(l);
                                        crate::project_io::remove_abandoned_temps(path);
                                        target = Destination::File(path.clone());
                                    }
                                    Err(_) => decision = OpenDecision::AsCopy(CopyReason::Locked),
                                }
                            }
                        }
                    }
                }
                // One that an earlier build copied when its file was gone
                // reopens that copy, where its work since went (PM-379).
                if offline
                    && decision == OpenDecision::Writable
                    && let Some(copy) = self.copy_of_entry(&profile, &project, &hash)
                {
                    return self.reopen_copy(
                        id,
                        copy,
                        OpenDecision::AsCopy(CopyReason::OfflineFile),
                        mode,
                    );
                }
                // The copy made the last time this project could not open as
                // itself holds the person's saved work since: the same
                // project, unchanged, opens that copy again, never another
                // one (PM-379). A project changed since gets a copy of its own.
                if let OpenDecision::AsCopy(reason) = &decision {
                    if let Some(copy) = self.copy_of_entry(&profile, &project, &hash) {
                        return self.reopen_copy(id, copy, decision, mode);
                    }
                    if let Value::Object(m) = &mut meta {
                        m.insert("copyOf", entry_copy_record(&profile, &project, reason, &hash));
                    }
                }
                let source = match associated {
                    Some(file) => OpenSource::LibraryWithFile { lib: p, file },
                    None => OpenSource::Library(p),
                };
                (source, target, hash)
            }

            SessionSource::File(path) => {
                if let Some(s) = self.sessions.values().find(|s| matches!(&s.destination, Destination::File(p) if p.canonicalize().ok().is_some() && p.canonicalize().ok() == path.canonicalize().ok())) { return Err(KernelFailure::AlreadyOpen(s.handle.project.clone())); }
                if let Some(w) = &self.library {
                    // Only the entry's metadata: its project body is the file.
                    let existing = w
                        .store()
                        .read(&format!("projectMeta.{id}"))
                        .map_err(failure)?;
                    let associated = existing
                        .as_ref()
                        .and_then(|m| m.get("file"))
                        .and_then(|m| m.get("path"))
                        .and_then(Value::as_str);
                    if associated.is_some_and(|a| Some(a) == path.to_str()) {
                        // Where the person left off in it.
                        meta = existing.unwrap_or(meta);
                    } else if associated.is_some()
                        || w.store().dir().join(format!("project.{id}.json")).exists()
                    {
                        return Err(failure(
                            "Project id belongs to another library project; open with a fresh session id",
                        ));
                    }
                }
                // The lock, what a cut-short save left, and the file: done
                // by a worker already, or here.
                let pre = match prelude
                    .take()
                    .filter(|pre| pre.path == path && pre.file_route)
                {
                    Some(pre) => *pre,
                    None => OpenJob {
                        path: path.clone(),
                        entry: false,
                        barrier: None,
                        journal_dir: None,
                        electron_profile: electron_profile.clone(),
                        lock_root: self.lock_root(),
                        host: self.owned_host(),
                    }
                    .run(),
                };
                decision = pre.decision;
                lock = pre.lock;
                let left_aside = pre.settled;
                let mut pre_opened = pre.opened;
                pre_recovered = pre.recovery;
                if decision == OpenDecision::Writable {
                    self.log_unrecorded(&left_aside);
                    if let Some(e) = &left_aside.unsynced {
                        return Err(failure(format!(
                            "The last save of this project did not finish. Its files were put \
                             back in order, but the folder could not be synced to make that \
                             last ({e}). Nothing was removed. Try opening it again."
                        )));
                    }
                }
                // The copy made the last time this file could not open in
                // place holds the person's work since: the same file opens
                // that copy again, never a second one. A different file at
                // that name (replaced, or a link pointed elsewhere) is not
                // that copy's file: it gets a copy of its own below.
                if decision != OpenDecision::Writable
                    && let Some(copy) = self.copy_of(&path)
                {
                    return self.reopen_copy(id, copy, decision, mode);
                }
                // Its name holds nothing and its last saved version waits
                // beside it, but the lock is not ours: another computer is
                // between the two renames of a save, or its owner ended there
                // moments ago (a share's lock is believed for 30 seconds).
                // Nothing is moved without the lock.
                if decision != OpenDecision::Writable
                    && !path.is_file()
                    && project_io::pending(&path)
                {
                    return Err(failure(
                        "This project was being saved a moment ago, here or on another computer, \
                         and that save did not finish. Its last saved version is safe next to \
                         it. Try opening it again in a minute.",
                    ));
                }
                // The name holds nothing, and which of the files the save
                // left is the project could not be told from its record:
                // nothing was moved, and the person chooses
                // (`ShellCall::Leftovers`, `ShellCall::UseLeftover`).
                if !left_aside.undecided.is_empty() && !path.is_file() {
                    let names: Vec<_> = left_aside
                        .undecided
                        .iter()
                        .filter_map(|l| Some(l.path.file_name()?.to_string_lossy().into_owned()))
                        .collect();
                    // Somebody else's save: who, and since when.
                    let held = left_aside.undecided.iter().find_map(|l| {
                        let owner = l.owner.as_ref()?;
                        let since = project_io::local_time(l.at / 1000);
                        match l.why {
                            project_io::Undecided::Active => Some(format!(
                                "This project is being saved right now by another copy of \
                                 Powermove on {HERE} (user {}, since {since}). Nothing was \
                                 moved. Open it again when that save has finished.",
                                owner.user
                            )),
                            project_io::Undecided::Elsewhere => Some(format!(
                                "A save of this project from the computer “{}” (user {}), \
                                 begun {since}, has not finished: that computer may still be \
                                 saving, or it stopped part way. Nothing was moved or removed. \
                                 Its files are next to where the project was: {}",
                                owner.computer,
                                owner.user,
                                names.join(", ")
                            )),
                            _ => None,
                        }
                    });
                    if let Some(held) = held {
                        return Err(failure(held));
                    }
                    return Err(failure(format!(
                        "The last save of this project did not finish, and which of the files \
                         it left is the project cannot be told. Nothing was moved or removed. \
                         They are next to where the project was: {}",
                        names.join(", ")
                    )));
                }
                let mut opened = match pre_opened.take() {
                    Some(opened) => opened,
                    None => project_io::open_project(&path, OpenOptions::default()),
                }
                .map_err(failure)?;
                // The copy's entry names the file it stands in for (where it
                // was and which file it was), and why, so that file finds it
                // again and its window can say what it is.
                if let (OpenDecision::AsCopy(reason), Value::Object(m)) = (&decision, &mut meta) {
                    m.insert(
                        "copyOf",
                        copy_record(&path, reason, opened.file.version.as_deref()),
                    );
                }
                // Recovery follows the file, not its path: unsaved work left
                // in the journal of the name or place it had before comes
                // along, with where the person left off in it. Work that
                // only may be this file's is not taken: it is offered.
                if decision == OpenDecision::Writable
                    && let Some(version) = &opened.file.version
                {
                    match self.left_behind(&id, &path, version) {
                        Some(Left::Mine(left)) => meta = left,
                        Some(Left::Maybe { entry, name }) => maybe_left = Some((entry, name)),
                        None => {}
                    }
                }
                // The last save here went to a volume that could not prove
                // it durable, and a copy of it was kept on this machine. The
                // file read back with that version confirms it; any other
                // file means that save may not have arrived, and the person
                // is told where the copy is.
                if decision == OpenDecision::Writable
                    && let Some(version) = &opened.file.version
                    && let Some(copy) = self.unconfirmed_copy(&id, &version.hash)
                    && let Value::Object(m) = &mut meta
                {
                    push_kept(m, [kept_row("unconfirmed", Some(&copy))]);
                }
                // What a save that was cut short left and recovery did not
                // move is said once the project is open, with what its
                // records tell (`ShellCall::KeptBeside`).
                if let Value::Object(m) = &mut meta {
                    push_kept(
                        m,
                        left_aside
                            .undecided
                            .iter()
                            .filter(|l| l.why != project_io::Undecided::Active)
                            .map(|l| kept_row("undecided", Some(&l.path))),
                    );
                }
                // The workspace the person left this file with (its entry keeps
                // it, as v1 kept it in the project's state) wins while the file
                // is still the one they left; a file changed elsewhere brings its own.
                let left = meta
                    .get("file")
                    .and_then(|f| f.get("savedHash"))
                    .and_then(Value::as_str);
                if let Some(ws) = meta.get("workspace").filter(|w| w.as_object().is_some())
                    && left.is_some()
                    && left == opened.file.version.as_ref().map(|v| v.hash.as_str())
                {
                    opened.file.envelope.workspace = Some(ws.clone());
                }
                // The opened tree is canonical already: hash it in place
                // (memoized on the document, which recovery reuses).
                let hash = opened
                    .document
                    .canonical_hash()
                    .unwrap_or_else(|| crate::kernel::base_hash_of(&Value::Null));
                (OpenSource::File(opened), Destination::File(path), hash)
            }
        };
        let recovery_file = match &source {
            OpenSource::File(o) => Some(o.file.clone()),
            OpenSource::LibraryWithFile { file, .. } => Some(file.clone()),
            _ => None,
        };
        let recovery_id = match (&destination, &source) {
            // A copy of a library project taken up again for that project
            // (PM-379) journals under the project's id (`journal_id`).
            (
                Destination::Library(slot),
                OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. },
            ) if *slot != id && entry_of_copy(lib.session.as_ref()).is_some() => id.as_str(),
            (Destination::Library(slot), _) => slot.as_str(),
            _ => id.as_str(),
        };
        // Only a journal left behind needs the base as a value.
        let journals = self.project_dir(recovery_id);
        let journaled = journals
            .as_ref()
            .is_some_and(|dir| !crate::journal::sessions(dir).is_empty());
        let mut recovered = Recovery::Nothing;
        if journaled {
            let (document, saved) = opened_state(&mut source);
            let cached = pre_recovered.filter(|pre| {
                journals.as_ref() == Some(&pre.dir)
                    && saved
                        .as_ref()
                        .is_some_and(|(_, workspace)| *workspace == pre.workspace)
                    && freshness(journal_inputs(&pre.dir)) == pre.inputs
            });
            recovered = cached.map_or_else(
                || {
                    self.recover_from(
                        recovery_id,
                        Some(&base),
                        Some(crate::journal::Base {
                            stored: &base,
                            document: &document,
                            history: saved.as_ref().map(|(h, _)| h),
                            workspace: saved.as_ref().map(|(_, w)| w),
                        }),
                    )
                },
                |pre| pre.result,
            );
            // A journal of an older base can also end where the file is now
            // (a save that could not start a new journal before the kill).
            if matches!(mode, RecoveryMode::Ask)
                && let Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } = &recovered
                && !r.truncated
                && r.document.canonical_hash().as_deref() == Some(&base)
                && let Some((history, workspace)) = &saved
                && (r.history.saves_as(history) || r.history.regroups(history))
                && r.workspace == *workspace
            {
                // The base already holds this document, its layout and every
                // undo state, so there is nothing to decide. A coarser
                // grouping of the saved steps (an agent's finish_session
                // squash after its save) is not kept: the saved steps reach
                // every state it did. Old sessions stay on disk.
                recovered = Recovery::Nothing;
            }
        }
        // Work that may be this file's is offered only where someone can be
        // asked, and only if it replays cleanly onto exactly this file.
        let mut from_other = None;
        if !journaled
            && !matches!(mode, RecoveryMode::Legacy)
            && let Some((entry, name)) = maybe_left
        {
            let (document, saved) = opened_state(&mut source);
            let found = self.recover_from(
                &entry,
                Some(&base),
                Some(crate::journal::Base {
                    stored: &base,
                    document: &document,
                    history: saved.as_ref().map(|(h, _)| h),
                    workspace: saved.as_ref().map(|(_, w)| w),
                }),
            );
            if matches!(found, Recovery::Recovered(_)) {
                recovered = found;
                from_other = Some((entry, name));
            }
        }
        let file_stamp = recovery_file
            .as_ref()
            .and_then(|f| f.version.as_ref())
            .map(|v| v.hash.as_str())
            .unwrap_or("");
        let stamp = format!(
            "{file_stamp}:{}",
            match &recovered {
                Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } => format!(
                    "{}:{}:{}:{}",
                    base,
                    r.session.display(),
                    r.revision,
                    r.document.canonical_hash().unwrap_or_default()
                ),
                Recovery::Unrecoverable { session, reason } =>
                    format!("{base}:{session:?}:{reason}"),
                Recovery::Nothing => format!("{base}:none"),
            }
        );
        if matches!(mode, RecoveryMode::Ask) && !matches!(recovered, Recovery::Nothing) {
            let recovery = match (&recovered, &from_other) {
                (Recovery::Recovered(r), Some((_, name))) => RecoveryResult::FromOtherFile {
                    name: name.clone(),
                    truncated: r.truncated,
                },
                _ => match &recovered {
                    Recovery::Recovered(r) => RecoveryResult::Recovered {
                        truncated: r.truncated,
                    },
                    Recovery::Copy { recovered: r, .. } => RecoveryResult::OfferCopy {
                        project: id.clone(),
                        truncated: r.truncated,
                    },
                    Recovery::Unrecoverable { reason, session } => RecoveryResult::Unrecoverable {
                        reason: reason.clone(),
                        lost: crate::journal::lost_work(session),
                    },
                    _ => unreachable!(),
                },
            };
            self.pending_recovery.retain(|_, p| p.id != id);
            let ticket = crate::new_id("recovery-choice");
            let journals =
                self.project_dir(from_other.as_ref().map_or(recovery_id, |(entry, _)| entry));
            let library = self.library.as_ref().map(|w| w.store().dir().to_path_buf());
            let prepared = Prepared {
                id: id.clone(),
                source,
                destination,
                lock,
                decision,
                meta,
                rejected_history,
                base,
                recovered,
                recovery_file,
                from_other: from_other.map(|(entry, _)| entry),
            };
            let fresh = freshness(prepared.inputs(journals, library.as_deref()));
            self.pending_recovery.insert(
                ticket.clone(),
                PendingRecovery {
                    id,
                    source: original_source,
                    electron_profile,
                    stamp,
                    prepared: Some(Box::new(prepared)),
                    fresh,
                },
            );
            return Ok(ShellReply::RecoveryRequired { ticket, recovery });
        }
        let choice = match &mode {
            RecoveryMode::Decide(choice, expected) => {
                if expected != &stamp {
                    return Err(failure("Recovery base changed; prepare the open again"));
                }
                Some(*choice)
            }
            _ => None,
        };
        self.settle_open(
            Prepared {
                id,
                source,
                destination,
                lock,
                decision,
                meta,
                rejected_history,
                base,
                recovered,
                recovery_file,
                from_other: from_other.map(|(entry, _)| entry),
            },
            choice,
        )
    }
    /// The rest of an open once any recovery decision is made.
    fn settle_open(
        &mut self,
        prepared: Prepared,
        choice: Option<RecoveryDecision>,
    ) -> Result<ShellReply, KernelFailure> {
        let Prepared {
            id,
            mut source,
            mut destination,
            mut lock,
            decision,
            meta,
            mut rejected_history,
            base,
            recovered,
            recovery_file,
            from_other,
        } = prepared;
        // The library project this open read, decided before a recovery
        // replaces the source: who keeps the session's journal follows what
        // was opened (`journal_id`), for the recovered session and every
        // save after it, not what the recovery made of it.
        let opened_library = match &source {
            OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. } => {
                Some((lib.id.clone(), entry_of_copy(lib.session.as_ref()).is_some()))
            }
            _ => None,
        };
        // A slot opened without its backing file (away now), saved back to
        // that same slot: its association is kept (`Session::kept_file`).
        let kept_file = match (&source, &destination) {
            (OpenSource::Library(lib), Destination::Library(slot)) if *slot == lib.id => lib
                .session
                .as_ref()
                .and_then(|m| m.get("file"))
                .cloned(),
            _ => None,
        };
        let setting_aside = matches!(
            choice,
            Some(RecoveryDecision::Discard | RecoveryDecision::OpenSavedVersion)
        );
        let unrecoverable = matches!(&recovered, Recovery::Unrecoverable { .. });
        if (choice.is_some() && !setting_aside && unrecoverable)
            || (choice == Some(RecoveryDecision::OpenSavedVersion) && !unrecoverable)
        {
            return Err(failure(
                "Recovery could not be replayed; files are retained",
            ));
        }
        // Work offered from another file and declined is left exactly where
        // it is: it may not be this file's to set aside.
        if setting_aside && from_other.is_none() {
            // Explicitly rejected sessions remain archived. No save of recovered
            // content, and no unrelated journal session is retired.
            let paths = match &recovered {
                Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } => {
                    vec![r.session.clone()]
                }
                Recovery::Unrecoverable { session, .. } => vec![session.clone()],
                _ => vec![],
            };
            // With the sessions it continues from: set aside alone, it could
            // no longer be replayed once a clean close deleted them.
            for path in paths {
                crate::journal::archive_chain(path).map_err(failure)?;
            }
        }
        if matches!(
            choice,
            Some(RecoveryDecision::OpenAsCopy | RecoveryDecision::Recover)
        ) && (choice == Some(RecoveryDecision::OpenAsCopy)
            || matches!(&recovered, Recovery::Copy { .. }))
        {
            let r = match recovered {
                Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } => r,
                _ => {
                    return Err(failure(
                        "Recovery could not be replayed; files are retained",
                    ));
                }
            };
            let crashed = r.session.clone();
            let copy = self.recovery_copy(r, recovery_file)?;
            // The copy holds that work now, durably: the journal it came from
            // (with the sessions it continues) is retired, not kept for good.
            crate::journal::retire_chain(&crashed);
            let profile = self.library.as_ref().unwrap().store().dir().to_path_buf();
            return self.open_session(
                id,
                SessionSource::Library {
                    profile,
                    project: copy,
                },
                None,
            );
        }
        let recovered = if setting_aside {
            Recovery::Nothing
        } else {
            recovered
        };
        let recovery = match recovered {
            Recovery::Nothing => RecoveryResult::None,
            Recovery::Unrecoverable { reason, session } => RecoveryResult::Unrecoverable {
                lost: crate::journal::lost_work(&session),
                reason,
            },
            Recovery::Copy { recovered, .. } => {
                let truncated = recovered.truncated;
                let crashed = recovered.session.clone();
                let copy = self.recovery_copy(recovered, recovery_file.clone())?;
                crate::journal::retire_chain(&crashed);
                RecoveryResult::OfferCopy {
                    project: copy,
                    truncated,
                }
            }
            Recovery::Recovered(recovered) => {
                let truncated = recovered.truncated;
                // What the recovered work descends from, kept for the session
                // that replaces it: only the base just matched, and only with
                // the undo history it holds now. A start base alone matches any
                // history, so another writer's same document with its own
                // history would be adopted in place and its history replaced.
                let history = opened_state(&mut source).1.map(|(h, _)| h);
                if let (
                    Some(saved),
                    OpenSource::LibraryWithFile { file, .. }
                    | OpenSource::File(project_io::OpenedProject { file, .. }),
                ) = (&history, &mut source)
                {
                    let extra = &mut file.envelope.extra;
                    crate::project_fonts::recover_member(extra, saved, &recovered.history);
                }
                let history = history.map(|h| h.identity());
                let ancestors: Vec<crate::journal::Ancestor> = recovered
                    .bases
                    .iter()
                    .filter_map(|a| match (&a.history, &history) {
                        (Some(_), _) => Some(a.clone()),
                        (None, Some(h)) if a.hash == base => Some(crate::journal::Ancestor {
                            hash: a.hash.clone(),
                            history: Some(h.clone()),
                        }),
                        _ => None,
                    })
                    .collect();
                let mut recovered = recovered;
                recovered.bases = ancestors.clone();
                // A save cut short had given it the id of the file it was
                // going to be: this is still the project its file says.
                if let Some(id) = opened_id(&source) {
                    let id = Op::Leaf(Patch::set(vec!["id".into()], Value::from(id)));
                    recovered.document = crate::memory_metadata::apply(&recovered.document, &[id])
                        .map_err(failure)?;
                }
                source = match source {
                    OpenSource::LibraryWithFile { mut file, .. } => {
                        file.envelope.workspace = Some(recovered.workspace);
                        OpenSource::RecoveredFile {
                            opened: project_io::OpenedProject::with_history(
                                file,
                                recovered.document,
                                recovered.history,
                            ),
                            supersedes: vec![recovered.session],
                            ancestors,
                        }
                    }
                    OpenSource::File(mut opened) => {
                        opened.document = recovered.document;
                        opened.history = Some(recovered.history);
                        opened.pending_history = None;
                        opened.file.envelope.workspace = Some(recovered.workspace);
                        OpenSource::RecoveredFile {
                            opened,
                            supersedes: vec![recovered.session],
                            ancestors,
                        }
                    }
                    _ => OpenSource::Recovered {
                        supersedes: vec![recovered.session.clone()],
                        recovered,
                    },
                };
                RecoveryResult::Recovered { truncated }
            }
        };
        if decision != OpenDecision::Writable {
            // Detach saves from the original. Copies get unique library identities.
            destination = Destination::Library(crate::new_id("copy"));
            lock = None;
            if self.library.is_none() {
                return Err(failure(
                    "Attach a writable native library to open as a copy",
                ));
            }
        }
        // Unless recovery replaced it, the document opened is the one hashed.
        let known = matches!(
            source,
            OpenSource::File(_)
                | OpenSource::Library(_)
                | OpenSource::LibraryWithFile { .. }
                | OpenSource::Untitled(_)
        )
        .then(|| base.clone());
        // The library slot already holds exactly what opened from it.
        let slot_current = known.is_some()
            && match (&source, &destination) {
                (
                    OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. },
                    Destination::Library(slot),
                ) => slot == &lib.id && lib.journal_applied == 0 && !lib.from_autosave,
                _ => false,
            };
        // Where this session's journal lives: where the next open of its
        // work looks for it. A library slot opened (under its own id, or
        // under a file's id after Recover on a copy) and a copy of a file (the
        // file's next open reopens that copy, `copy_of`) keep it in the slot.
        // A copy made from a library project (its file missing, or the
        // original app's library) keeps it under the id it opened with, and
        // so does that copy when the project's next open takes it up again
        // (PM-379): the next open reads that id (PM-360).
        let journal_id = match (&destination, &opened_library) {
            (Destination::Library(slot), Some((lib, copy_of_entry)))
                if *slot != id && (lib != slot || *copy_of_entry) =>
            {
                id.clone()
            }
            (Destination::Library(slot), _) => slot.clone(),
            _ => id.clone(),
        };
        // Recovered work is somebody's, and so is a project opened from the
        // Trash, which a save takes out of it: Home shows them, saved before or not.
        let trashed = match (&destination, &self.library) {
            (Destination::Library(slot), Some(w)) => w
                .rows("projectTrash")
                .map_err(failure)?
                .iter()
                .any(|r| r.get("id").and_then(Value::as_str) == Some(slot)),
            _ => false,
        };
        let unsaved_new = !trashed
            && !matches!(recovery, RecoveryResult::Recovered { .. })
            && meta
                .get("unsavedNew")
                .and_then(Value::as_bool)
                .unwrap_or(matches!(source, OpenSource::Untitled(_)));
        let durable_id = (journal_id != id).then(|| journal_id.clone());
        let mut info = self.open_known(&id, source, known, durable_id.as_deref())?;
        // Save warmup runs on demand during save rather than eagerly inflating
        // hundreds of history entries on every open.
        let _ = self.project(&id);
        let slot_current = slot_current
            && !info.history_rejected
            && !self.project(&id).unwrap().store().upgraded_on_open();
        let meta = std::sync::Arc::new(meta);
        let ui = crate::state::UiState::from_session(meta.clone());
        std::sync::Arc::make_mut(&mut self.state.ui).insert(id.clone(), ui);
        if !info.history_rejected {
            rejected_history = None;
        }
        let handle = SessionHandle {
            project: id.clone(),
            generation: crate::new_id("session"),
        };
        self.sessions.insert(
            id,
            Session {
                handle: handle.clone(),
                destination,
                lock,
                meta,
                rejected_history,
                pending_save: None,
                unfinalized: None,
                journal_id,
                kept_file,
                unsaved_new,
                file_project: None,
                saved_revision: 0,
            },
        );
        let opened = self.project(&handle.project).unwrap().store().revision();
        self.sessions
            .get_mut(&handle.project)
            .unwrap()
            .saved_revision = opened;
        // What an open writes to the library (view state, a format upgrade,
        // a file's entry) is not an edit: the row keeps its edit time.
        let kept = self.library.as_ref().map(|w| w.keep_time(true));
        let ours = self.last_save_was_here(&handle.project);
        let written = self.write_opened_entry(&handle, slot_current, &mut info);
        if let (Some(w), Some(was)) = (&self.library, kept) {
            w.keep_time(was);
        }
        written?;
        self.file_opened(&handle.project, ours);
        Ok(ShellReply::Opened {
            session: handle,
            info,
            decision,
            recovery,
        })
    }
    /// The library entry of a session just opened (`open_session`). On
    /// failure the session is closed again.
    fn write_opened_entry(
        &mut self,
        handle: &SessionHandle,
        slot_current: bool,
        info: &mut OpenInfo,
    ) -> Result<(), KernelFailure> {
        // A new/copy project gets a rollback-readable slot immediately.
        if slot_current {
            // Reopening a library project rewrites none of it, however large.
            let p = self.project(&handle.project).unwrap();
            let summary = entry_summary(p.store().root());
            let session = &self.sessions[&handle.project];
            let Destination::Library(slot) = &session.destination else {
                unreachable!("slot_current is a library destination")
            };
            if let Err(e) = self
                .library
                .as_ref()
                .ok_or_else(|| failure("Attach a native library first"))
                .and_then(|w| {
                    w.touch_entry(slot, &summary, (*session.meta).clone())
                        .map_err(failure)
                })
            {
                self.sessions.remove(&handle.project);
                self.close(&handle.project);
                return Err(e);
            }
        } else if matches!(
            self.sessions[&handle.project].destination,
            Destination::Library(_)
        ) {
            if let Err(e) = self.save_session(handle, None) {
                self.sessions.remove(&handle.project);
                self.close(&handle.project);
                return Err(e);
            }
            info.journal = self.journal_dir(&handle.project);
            info.base_hash = self.base_hash(&handle.project).unwrap().into();
        } else if self.library.is_some()
            && let Err(e) = self.save_library_slot(&handle.project, &handle.project, false)
        {
            self.sessions.remove(&handle.project);
            self.close(&handle.project);
            return Err(e);
        }
        Ok(())
    }
    fn recovery_copy(
        &self,
        recovered: Recovered,
        file: Option<project_io::ProjectFile>,
    ) -> Result<String, KernelFailure> {
        let w = self
            .library
            .as_ref()
            .ok_or_else(|| failure("Attach a library to preserve recovery work"))?;
        let id = crate::new_id("recovery");
        let v = pm_model::canonical::realize_project(
            recovered.document.to_value().unwrap_or(Value::Null),
        );
        // One suffix, however many times its work was recovered.
        const SUFFIX: &str = " — Recovered";
        let mut stem = v.get("name").and_then(Value::as_str).unwrap_or("Project");
        while let Some(shorter) = stem.strip_suffix(SUFFIX) {
            stem = shorter;
        }
        let name = format!("{stem}{SUFFIX}");
        let history = recovered.history.snapshot().to_saved_packed();
        let workspace = recovered.workspace.clone();
        let mut meta = Value::Object(Map::new());
        if let Some(mut file) = file.filter(|f| !f.media.is_empty()) {
            if let Some(fonts) = recovered.history.fonts_now() {
                crate::project_fonts::set_member(&mut file.envelope.extra, fonts.clone());
            }
            let mut store = crate::DocumentStore::recovered(recovered.document, recovered.history);
            store.inherit_file(file);
            store.set_workspace(Some(workspace.clone()));
            let path = w
                .store()
                .dir()
                .parent()
                .unwrap()
                .join("recovery-files")
                .join(format!("{id}.pmv"));
            std::fs::create_dir_all(path.parent().unwrap()).map_err(failure)?;
            let receipt = store
                .prepare_save(
                    SaveTarget::SaveAs {
                        path: path.clone(),
                        replace: false,
                    },
                    self.save_options(&id),
                )
                .map_err(failure)?
                .run()
                .map_err(failure)?;
            store.finish_save(receipt).map_err(failure)?;
            meta = file_metadata(meta, &store);
        }
        w.save_project(
            &id,
            with_identity(v, &id, Some(&name)),
            history,
            workspace,
            meta,
        )
        .map_err(failure)?;
        Ok(id)
    }
    /// Whether `path` names the file the session `id` already saves to.
    fn is_own_file(&self, id: &str, path: &std::path::Path) -> bool {
        let Destination::File(now) = &self.sessions[id].destination else {
            return false;
        };
        now == path
            || matches!((std::fs::canonicalize(now), std::fs::canonicalize(path)),
                (Ok(a), Ok(b)) if a == b)
    }
    fn save_session_marked(
        &mut self,
        handle: &SessionHandle,
        save_as: Option<(PathBuf, bool)>,
        mark_saved: bool,
    ) -> Result<ShellReply, KernelFailure> {
        let was_unsaved_new = self
            .sessions
            .get(&handle.project)
            .is_some_and(|s| s.unsaved_new);
        if mark_saved
            && let Some(s) = self.sessions.get_mut(&handle.project)
        {
            s.unsaved_new = false;
        }
        let result = self.save_session(handle, save_as);
        if result.is_err()
            && mark_saved
            && let Some(s) = self.sessions.get_mut(&handle.project)
        {
            s.unsaved_new = was_unsaved_new;
        }
        result
    }
    fn save_session(
        &mut self,
        handle: &SessionHandle,
        save_as: Option<(PathBuf, bool)>,
    ) -> Result<ShellReply, KernelFailure> {
        self.ensure_idle(handle)?;
        let id = &handle.project;
        // Save As to its own file: a save in place (see `prepare_save_of`).
        let save_as = save_as.filter(|(path, _)| !self.is_own_file(id, path));
        if save_as.is_none() {
            self.follow_file(id);
        }
        let mut new_lock = None;
        if let Some((path, _)) = &save_as {
            let decision = locks::open_decision(path, None);
            if decision != OpenDecision::Writable {
                return Err(failure(format!(
                    "Choose a writable local destination: {decision:?}"
                )));
            }
            new_lock = Some(self.lock_project(path).map_err(failure)?);
        }
        let mut recovery_copy = None;
        let mut displaced = None;
        let file_path = save_as.as_ref().map(|(path, _)| path.clone()).or_else(|| {
            match &self.sessions[id].destination {
                Destination::File(path) => Some(path.clone()),
                _ => None,
            }
        });
        if let Some(path) = file_path {
            let why = self.unsaved_edits(id);
            let was = self.identify_for_save(id, save_as.as_ref().map(|(path, _)| path.as_path()))?;
            let revision = self.project(id).unwrap().store().revision();
            let ws = self.project(id).unwrap().workspace().clone();
            let mut options = self.save_options(id);
            options.extensions = self.extensions_of(id, was.as_ref());
            let p = self.project_mut(id).unwrap();
            p.store_mut().set_workspace(Some(ws));
            let target = match &save_as {
                Some((path, replace)) => SaveTarget::SaveAs {
                    path: path.clone(),
                    replace: *replace,
                },
                None => SaveTarget::InPlace,
            };
            let plan = p.store_mut().prepare_save(target, options);
            if let Ok(plan) = &plan {
                // No save point, no save: the file stays as it is.
                if let Err(e) = self.mark_save_point(id, &plan.document, plan.revision) {
                    self.file_save_failed(id, was);
                    return Err(e);
                }
            }
            let p = self.project_mut(id).unwrap();
            let mut changed = Vec::new();
            let mut unproven = None;
            let result = plan.and_then(|plan| plan.run()).and_then(|receipt| {
                displaced = receipt.displaced.clone();
                changed = receipt.changed.clone();
                unproven = Some(receipt.unproven);
                p.store_mut().finish_save(receipt)
            });
            if let Some(unproven) = unproven {
                self.note_unproven(id, unproven);
            }
            // A retained version found changed is another version to tell
            // about: named by the reply where nothing else is.
            displaced = displaced.or_else(|| changed.into_iter().next());
            if result.is_ok() {
                self.save_published(id);
            }
            if let Err(e) = result {
                self.file_save_failed(id, was.clone());
                if save_as.is_some() {
                    return Err(failure(e));
                }
                let copy = crate::new_id("recovery");
                self.save_library_slot(id, &copy, true)?;
                recovery_copy = Some(copy.clone());
                self.sessions.get_mut(id).unwrap().destination = Destination::Library(copy);
                self.sessions.get_mut(id).unwrap().lock = None;
            } else if save_as.is_some() {
                let s = self.sessions.get_mut(id).unwrap();
                s.destination = Destination::File(path);
                s.lock = new_lock;
            }
            if recovery_copy.is_none() {
                self.sessions.get_mut(id).unwrap().saved_revision = revision;
                self.file_saved(id, why, was);
            }
        } else {
            let Destination::Library(slot) = &self.sessions[id].destination else {
                unreachable!()
            };
            let slot = slot.clone();
            self.save_library_slot(id, &slot, false)?;
        }
        if matches!(self.sessions[id].destination, Destination::File(_)) && self.library.is_some() {
            self.save_library_slot(id, id, false)?;
        }
        crate::fault_injection::hit(crate::fault_injection::Stage::InSave);
        self.rebase_journal(id)?;
        Ok(ShellReply::Saved {
            session: handle.clone(),
            recovery_copy,
            displaced,
        })
    }
    fn save_library_slot(
        &mut self,
        id: &str,
        slot: &str,
        recovery: bool,
    ) -> Result<(), KernelFailure> {
        if !recovery && slot == id && matches!(self.sessions[id].destination, Destination::File(_))
        {
            return self.save_file_entry(id);
        }
        let mut value = realize(self, id)?;
        let name = if recovery {
            Some(format!(
                "{} — Recovered",
                value
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Project")
            ))
        } else if value.get("id").and_then(Value::as_str) != Some(slot)
            && matches!(self.sessions[id].destination, Destination::Library(_))
        {
            // A copy is told apart from its source. A file's own entry is the
            // file, under its own name (plan §6: external files open in place).
            Some(format!(
                "{} — Native",
                value
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Project")
            ))
        } else {
            None
        };
        value = with_identity(value, slot, name.as_deref());
        let store_dir = self
            .library
            .as_ref()
            .and_then(|w| w.store().dir().parent())
            .map(|profile| profile.join(crate::library_media::DIR));
        // Bytes the library's media store keeps need no backing file.
        if self.project(id).unwrap().store().media().iter().any(|e| {
            !store_dir
                .as_deref()
                .is_some_and(|d| crate::library_media::is_stored(e, d))
        }) && (recovery || matches!(self.sessions[id].destination, Destination::Library(_)))
        {
            let w = self
                .library
                .as_ref()
                .ok_or_else(|| failure("No native library"))?;
            let path = w
                .store()
                .dir()
                .parent()
                .unwrap()
                .join("recovery-files")
                .join(format!("{slot}.pmv"));
            std::fs::create_dir_all(path.parent().unwrap()).map_err(failure)?;
            let ws = self.project(id).unwrap().workspace().clone();
            let options = self.save_options(slot);
            let p = self.project_mut(id).unwrap();
            p.store_mut().set_workspace(Some(ws));
            let target = if p.store().path() == Some(path.as_path()) {
                SaveTarget::InPlace
            } else {
                SaveTarget::SaveAs {
                    path,
                    replace: false,
                }
            };
            let receipt = p
                .store_mut()
                .prepare_save(target, options)
                .map_err(failure)?
                .run()
                .map_err(failure)?;
            p.store_mut().finish_save(receipt).map_err(failure)?;
        }
        // A file carries its fonts itself; the library entry of a project
        // without one names them, and the profile's font cache has them.
        let fonts = self.project_fonts();
        let p = self.project_mut(id).unwrap();
        if let Some(fonts) = fonts
            && p.store().path().is_none()
            && let Some(carried) = {
                let store = p.store();
                let undo = !store.history().is_empty();
                fonts.0.carried(store.doc_id(), store.current(), undo)
            }
        {
            p.store_mut().set_fonts_member(carried.member);
        }
        let p = self.project(id).unwrap();
        let session = &self.sessions[id];
        let history = session
            .rejected_history
            .clone()
            .filter(|_| p.store().history().is_empty())
            .unwrap_or_else(|| p.store().history().snapshot().to_saved_packed());
        let mut meta = self
            .state
            .ui
            .get(id)
            .map(|ui| ui.to_session())
            .unwrap_or_else(|| (*session.meta).clone());
        // Only the file's own entry, or a copy's backing file in the profile,
        // names a file. A copy that named the original would reopen as it.
        let backing = self
            .library
            .as_ref()
            .and_then(|w| w.store().dir().parent())
            .map(|profile| profile.join("recovery-files"));
        let own_file = match &session.destination {
            Destination::File(_) => true,
            Destination::Library(_) => p
                .store()
                .path()
                .zip(backing.as_deref())
                .is_some_and(|(path, backing)| path.starts_with(backing)),
        };
        // The slot's own backing file, not taken up by this session (it was
        // away at the open): still named, so its media connect again. Only a
        // different, new slot (a copy) drops what it inherited.
        let kept = session
            .kept_file
            .clone()
            .filter(|_| matches!(&session.destination, Destination::Library(d) if d == slot));
        if own_file && p.store().path().is_some() {
            meta = file_metadata(meta, p.store());
        } else if let Value::Object(m) = &mut meta {
            match kept {
                Some(file) => m.insert("file", file),
                None => m.remove("file"),
            };
        }
        if let Value::Object(m) = &mut meta {
            let fonts = (p.store().path().is_none())
                .then(|| p.store().file().envelope.extra.get(crate::project_fonts::MEMBER))
                .flatten();
            match fonts {
                Some(fonts) => m.insert(crate::project_fonts::MEMBER, fonts.clone()),
                None => m.remove(crate::project_fonts::MEMBER),
            };
            if session.unsaved_new {
                m.insert("unsavedNew", Value::Bool(true));
            } else {
                m.remove("unsavedNew");
            }
        }
        let writer = self
            .library
            .as_ref()
            .ok_or_else(|| failure("Attach a native library first"))?;
        let result = if self.compacting {
            writer.compact_project(slot, value, history, p.workspace().clone(), meta.clone())
        } else {
            writer.save_project(slot, value, history, p.workspace().clone(), meta.clone())
        };
        result.map_err(failure)?;
        self.sessions.get_mut(id).unwrap().meta = std::sync::Arc::new(meta);
        // A library snapshot is crash recovery for a file session, not proof
        // that the external file contains newer edits made during a save.
        if recovery || matches!(self.sessions[id].destination, Destination::Library(_)) {
            self.project_mut(id)
                .unwrap()
                .store_mut()
                .mark_library_saved();
        }
        Ok(())
    }
}

/// Unsaved work a file entry left behind, as it relates to a file being
/// opened ([`Kernel::left_behind`]).
enum Left {
    /// The entry is this file: its journal was moved to it; its metadata.
    Mine(Value),
    /// The entry may be this file (its id, and the file name it had).
    Maybe { entry: String, name: String },
}
/// What a copy's entry records about the file it stands in for (`copyOf`):
/// where it was, why it opened as a copy, and which file it was (`source`:
/// its content hash, and the stat that says without reading it that it is
/// still that file).
fn copy_record(
    path: &std::path::Path,
    reason: &CopyReason,
    source: Option<&crate::project_io::FileVersion>,
) -> Value {
    let mut m = Map::new();
    m.insert("path", Value::from(path.to_string_lossy().into_owned()));
    m.insert("reason", Value::from(format!("{reason:?}")));
    if let Some(version) = source {
        let mut s = Map::new();
        // Text: these do not fit a JSON number.
        s.insert("dev", Value::from(version.stat.dev.to_string()));
        s.insert("ino", Value::from(version.stat.ino.to_string()));
        s.insert("size", Value::from(version.stat.size.to_string()));
        s.insert("mtime", Value::from(version.stat.mtime_ns.to_string()));
        s.insert("hash", Value::from(version.hash.clone()));
        m.insert("source", Value::Object(s));
    }
    Value::Object(m)
}
/// What a copy's entry records about the library project it stands in for
/// (`copyOf`): which library and entry, why it opened as a copy, and the
/// content it was made from (`source.hash`).
fn entry_copy_record(
    library: &std::path::Path,
    entry: &str,
    reason: &CopyReason,
    hash: &str,
) -> Value {
    let mut m = Map::new();
    m.insert(
        "library",
        Value::from(library.to_string_lossy().into_owned()),
    );
    m.insert("entry", Value::from(entry.to_owned()));
    m.insert("reason", Value::from(format!("{reason:?}")));
    let mut source = Map::new();
    source.insert("hash", Value::from(hash.to_owned()));
    m.insert("source", Value::Object(source));
    Value::Object(m)
}
/// The library project a copy stands in for (`copyOf.entry`), if it is a
/// copy of one.
fn entry_of_copy(meta: Option<&Value>) -> Option<&str> {
    meta?.get("copyOf")?.get("entry")?.as_str()
}
/// Whether the file at `path` now is the one a copy was made from: the same
/// file untouched (device, inode, size and modification time), or a file
/// with exactly its content (a sync client rewrites a file under a new
/// inode). A copy that did not record its source is never assumed to match.
fn is_copy_source(record: &Value, path: &std::path::Path) -> bool {
    let Some(source) = record.get("source") else {
        return false;
    };
    let text = |key: &str| source.get(key).and_then(Value::as_str);
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let now = crate::project_io::durable_stat_of(&meta);
    let untouched = text("dev") == Some(&now.dev.to_string())
        && text("ino") == Some(&now.ino.to_string())
        && text("size") == Some(&now.size.to_string())
        && text("mtime") == Some(&now.mtime_ns.to_string());
    untouched
        || text("hash")
            .is_some_and(|hash| crate::project_io::hash_file(path).is_ok_and(|now| now == hash))
}

impl Kernel {
    /// The library copy made of the file now at `path` when it could not be
    /// opened in place, if the library still has it (the newest, were there
    /// several). A copy made of another file that had this name is not it.
    fn copy_of(&self, path: &std::path::Path) -> Option<String> {
        let store = self.library.as_ref()?.store();
        let same = |recorded: &str| {
            let recorded = std::path::Path::new(recorded);
            recorded == path
                || recorded
                    .canonicalize()
                    .is_ok_and(|r| path.canonicalize().is_ok_and(|p| p == r))
        };
        let mut rows = store.projects().ok()?;
        rows.sort_by(|a, b| b.at.partial_cmp(&a.at).unwrap_or(std::cmp::Ordering::Equal));
        rows.into_iter().map(|row| row.id).find(|id| {
            store
                .read(&format!("projectMeta.{id}"))
                .ok()
                .flatten()
                .and_then(|meta| {
                    let record = meta.get("copyOf")?;
                    Some(same(record.get("path")?.as_str()?) && is_copy_source(record, path))
                })
                .unwrap_or(false)
        })
    }
    /// The library copy made of library project `entry` (in the library at
    /// `library`) when it last could not open as itself, if the library
    /// still has it and the project is still what it was copied from
    /// (`hash`): the newest, were there several.
    fn copy_of_entry(
        &self,
        library: &std::path::Path,
        entry: &str,
        hash: &str,
    ) -> Option<String> {
        let store = self.library.as_ref()?.store();
        // A library is named by its profile or by its store folder (quit
        // compaction names the store): the same store is the same library.
        // Taken literally, every open of a project whose file is offline made
        // one more "— Native" copy instead of the one it made before.
        let store_of = |p: &std::path::Path| {
            let dir = LibraryStore::open(p).dir().to_path_buf();
            dir.canonicalize().unwrap_or(dir)
        };
        let library = store_of(library);
        let same_library = |recorded: &str| store_of(std::path::Path::new(recorded)) == library;
        let mut rows = store.projects().ok()?;
        rows.sort_by(|a, b| b.at.partial_cmp(&a.at).unwrap_or(std::cmp::Ordering::Equal));
        rows.into_iter().map(|row| row.id).find(|id| {
            id != entry
                && store
                    .read(&format!("projectMeta.{id}"))
                    .ok()
                    .flatten()
                    .and_then(|meta| {
                        let record = meta.get("copyOf")?;
                        Some(
                            record.get("entry")?.as_str()? == entry
                                && same_library(record.get("library")?.as_str()?)
                                && record.get("source")?.get("hash")?.as_str()? == hash,
                        )
                    })
                    .unwrap_or(false)
        })
    }
    /// Copies in the library that hold work for the file session `id` has
    /// open in place: copies recorded for the file (`copyOf`), and copies an
    /// earlier build made of every file in a syncing folder without
    /// recording it, known by their name ("<project name> — Native"). The
    /// copies are never touched. Each is reported once per file: the file's
    /// entry remembers the ones reported (`copiesOffered`).
    ///
    /// For a session that is itself a copy of a file, the other copies
    /// recorded for that file's name: they were made of another file that
    /// had the name (it was replaced, or a link was pointed elsewhere), so
    /// this open did not take them for its own. They are reported the same
    /// way, marked `different`.
    fn unoffered_copies(&mut self, id: &str) -> Vec<Value> {
        let Some(session) = self.sessions.get(id) else {
            return Vec::new();
        };
        let (path, own_copy) = match &session.destination {
            Destination::File(path) => (path.clone(), None),
            Destination::Library(slot) => {
                let Some(of) = session
                    .meta
                    .get("copyOf")
                    .and_then(|c| c.get("path"))
                    .and_then(Value::as_str)
                else {
                    return Vec::new();
                };
                (PathBuf::from(of), Some(slot.clone()))
            }
        };
        let Some(store) = self.library.as_ref().map(|w| w.store()) else {
            return Vec::new();
        };
        let name = self
            .project(id)
            .and_then(|p| p.store().root())
            .and_then(|root| root.get("name"))
            .map(|name| name.to_value())
            .and_then(|name| name.as_str().map(|n| format!("{n} — Native")));
        let offered: Vec<String> = self
            .state
            .ui
            .get(id)
            .and_then(|ui| ui.session.get("copiesOffered"))
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let mut found = Vec::new();
        for row in store.projects().unwrap_or_default() {
            if row.id == id || own_copy.as_ref() == Some(&row.id) || offered.contains(&row.id) {
                continue;
            }
            let meta = store
                .read(&format!("projectMeta.{}", row.id))
                .ok()
                .flatten();
            let recorded = meta
                .as_ref()
                .and_then(|m| m.get("copyOf")?.get("path")?.as_str())
                .map(std::path::Path::new);
            let stands_for_it = match recorded {
                Some(recorded) => {
                    recorded == path
                        || recorded
                            .canonicalize()
                            .is_ok_and(|r| path.canonicalize().is_ok_and(|p| p == r))
                }
                // An earlier build's copy: a `copy` slot with no file of
                // its own, under the name copies are given.
                None => {
                    own_copy.is_none()
                        && row.id.starts_with("copy")
                        && meta.as_ref().is_none_or(|m| m.get("file").is_none())
                        && name.as_deref() == Some(row.name.as_str())
                }
            };
            if stands_for_it {
                let mut m = Map::new();
                m.insert("id", Value::from(row.id.clone()));
                m.insert("name", Value::from(row.name.clone()));
                if let Some(at) = row.at {
                    m.insert("at", Value::from(at));
                }
                if let Some(file) = path.file_name() {
                    m.insert("file", Value::from(file.to_string_lossy().into_owned()));
                }
                if own_copy.is_some() {
                    m.insert("different", Value::from(true));
                }
                found.push(Value::Object(m));
            }
        }
        if !found.is_empty() {
            let ids = offered
                .into_iter()
                .map(Value::from)
                .chain(found.iter().filter_map(|row| row.get("id").cloned()))
                .collect();
            if let Some(ui) = std::sync::Arc::make_mut(&mut self.state.ui).get_mut(id)
                && let Value::Object(m) = std::sync::Arc::make_mut(&mut ui.session)
            {
                m.insert("copiesOffered", Value::Array(ids));
            }
        }
        found
    }
    /// `path` (the file `version`) is being opened under `id` and has no
    /// journal of its own. A file entry of the library that left a journal
    /// may be this file under the name or place it had before.
    ///
    /// It *is* this file when it names this path already (a save followed
    /// the file here), or when it recorded this very file: the device and
    /// inode it had when last opened or saved, which a rename or a move
    /// within the volume keep and a copy never has, with exactly these
    /// bytes. Then its journal becomes this file's and its metadata is
    /// returned ([`Left::Mine`]).
    ///
    /// It only *may* be this file when it was saved with exactly these bytes
    /// and its old path holds no file any more, but the identity does not
    /// match or was never recorded (a duplicate, a copy restored from a
    /// backup, a file moved to another volume). Equal bytes do not make two
    /// files one: nothing is moved, and the entry is returned for the person
    /// to decide ([`Left::Maybe`]).
    fn left_behind(
        &self,
        id: &str,
        path: &std::path::Path,
        version: &project_io::FileVersion,
    ) -> Option<Left> {
        let store = self.library.as_ref()?.store();
        let root = self.config_journal_root()?;
        let to = root.join(id);
        if !crate::journal::sessions(&to).is_empty() {
            return None;
        }
        let mut maybe = None;
        for row in store.projects().ok()? {
            if row.id == id || self.sessions.contains_key(&row.id) {
                continue;
            }
            let Some(meta) = store
                .read(&format!("projectMeta.{}", row.id))
                .ok()
                .flatten()
            else {
                continue;
            };
            let Some(file) = meta.get("file") else {
                continue;
            };
            let from = root.join(&row.id);
            if crate::journal::sessions(&from).is_empty() {
                continue;
            }
            let text = |key: &str| file.get(key).and_then(Value::as_str);
            let was = text("path").map(std::path::Path::new);
            let same_bytes = text("savedHash") == Some(version.hash.as_str());
            let same_file = same_bytes
                && text("dev") == Some(&version.stat.dev.to_string())
                && text("ino") == Some(&version.stat.ino.to_string());
            if was == Some(path) || same_file {
                // An empty folder left by an earlier open of this id is no journal.
                let _ = std::fs::remove_dir(&to);
                if std::fs::rename(&from, &to).is_ok() {
                    return Some(Left::Mine(meta));
                }
            } else if maybe.is_none()
                && same_bytes
                && let Some(was) = was.filter(|was| !was.is_file())
            {
                let name = was
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| row.name.clone());
                maybe = Some(Left::Maybe {
                    entry: row.id.clone(),
                    name,
                });
            }
        }
        maybe
    }
    fn owned_host(&self) -> OwnedHost {
        OwnedHost {
            hooks: self.publish_hooks.clone(),
            coordinator: self.write_coordinator().cloned(),
            profile: self.profile_dir().map(Into::into),
        }
    }
    /// The disk work of `call`, if it opens a project file that is not open
    /// here ([`OpenJob`]). `Err`: that file is being opened right now.
    pub fn open_job(&self, call: &ShellCall) -> Result<Option<OpenJob>, KernelFailure> {
        let (ShellCall::Open {
            id,
            source,
            electron_profile,
        }
        | ShellCall::PrepareOpen {
            id,
            source,
            electron_profile,
        }) = call
        else {
            return Ok(None);
        };
        if crate::library::parse_key(&format!("project.{id}")).is_none() {
            return Err(failure("Invalid project id"));
        }
        if self.project(id).is_some() {
            return Ok(None);
        }
        let (path, entry) = match source {
            SessionSource::File(path) => (path.clone(), false),
            SessionSource::Library { profile, project }
                if project == id && self.owns_library(profile) =>
            {
                match self.file_entry(project) {
                    Some(path) => (path, true),
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        if self
            .sessions
            .values()
            .any(|s| matches!(&s.destination, Destination::File(p) if *p == path))
        {
            return Ok(None);
        }
        if self.opening.contains(&path) {
            return Err(failure("This project is already being opened."));
        }
        Ok(Some(OpenJob {
            path,
            entry,
            barrier: self.durability().map(|d| Box::new(d.barrier_job()) as _),
            journal_dir: self.project_dir(id),
            electron_profile: electron_profile.clone(),
            lock_root: self.lock_root(),
            host: self.owned_host(),
        }))
    }
    /// The disk work of `call`, if it is a choice after a failed open
    /// ([`DiskJob`]). `Err`: that file is being opened, or chosen for, now.
    pub fn disk_job(&self, call: &ShellCall) -> Result<Option<DiskJob>, KernelFailure> {
        match call {
            ShellCall::Leftovers(path) => {
                let path = path.clone();
                Ok(Some(DiskJob {
                    path: None,
                    work: Box::new(move || {
                        Ok(ShellReply::Leftovers(
                            project_io::leftovers(&path)
                                .iter()
                                .map(leftover_row)
                                .collect(),
                        ))
                    }),
                }))
            }
            ShellCall::UseLeftover {
                path,
                leftover,
                unproven,
            } => {
                if self.opening.contains(path) {
                    return Err(failure("This project is already being opened."));
                }
                let (path, leftover, unproven) = (path.clone(), leftover.clone(), *unproven);
                let (lock_root, host) = (self.lock_root(), self.owned_host());
                Ok(Some(DiskJob {
                    path: Some(path.clone()),
                    work: Box::new(move || {
                        // Under the project's lock: no save of it is in its
                        // steps, and no window has it open.
                        let _lock = locks::lock_project(&lock_root, &path).map_err(failure)?;
                        let left =
                            project_io::use_leftover(&path, &leftover, unproven, &host.host())
                                .map_err(failure)?;
                        Ok(ShellReply::Kept(left.iter().map(left_row).collect()))
                    }),
                }))
            }
            _ => Ok(None),
        }
    }
    /// After a [`DiskJob`] a worker ran: what it found that no record tells
    /// is told.
    pub(crate) fn disk_job_done(&mut self) {
        self.tell_strays();
    }
    /// What a save of `session` to `path` (`None`: in place) does before the
    /// kernel freezes it ([`SaveJob`]). `Err`: the session cannot save now
    /// (another save of it is under way).
    pub fn save_job(
        &self,
        session: &SessionHandle,
        path: Option<&std::path::Path>,
    ) -> Result<Option<SaveJob>, KernelFailure> {
        self.ensure_idle(session)?;
        let s = &self.sessions[&session.project];
        let Some(project) = self.project(&session.project) else {
            return Ok(None);
        };
        // The file's disk work is a save in place's (or a Save As again to
        // the file of a save that could not finish); a Save As elsewhere
        // settles nothing of the file it leaves.
        let ticket = s.unfinalized.as_ref();
        let in_place = match &s.destination {
            Destination::File(file)
                if path.is_none() || ticket.and_then(|t| t.path.as_deref()) == path =>
            {
                Some(file.clone())
            }
            _ => None,
        };
        // The ticket of a save that could not sync its folder is proven and
        // its folder synced here whenever this save adopts it (decided as
        // [`Kernel::prepare_session_save`] decides it, whatever the
        // session's own destination is: a library project's first Save As
        // again to that file adopts it too).
        let ticket = ticket.filter(|t| adopts(Some(t), path));
        Ok(Some(SaveJob {
            project: session.project.clone(),
            version: project.store().file().version.clone(),
            unsynced: ticket.map(|t| {
                t.receipt
                    .path
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .to_owned()
            }),
            ticket: ticket.map(|t| t.receipt.version.clone()),
            path: in_place,
            snapshot: self.journal_dir(&session.project).map(|_| {
                (
                    project.store().current().clone(),
                    project.store().history().snapshot(),
                )
            }),
            warm: Box::new(project.store().save_warmup()),
            host: self.owned_host(),
        }))
    }
    /// What a save needs from this kernel besides the files.
    pub(crate) fn host(&self) -> project_io::Host<'_> {
        project_io::Host {
            hooks: &self.publish_hooks,
            coordinator: self.write_coordinator(),
            profile: self.profile_dir(),
            backups: None,
            backup: None,
            unconfirmed: None,
        }
    }
    /// Private files beside a project that no save's record names are never
    /// touched: they go to the host's Error Log.
    fn log_unrecorded(&mut self, settled: &project_io::Settled) {
        for path in &settled.unrecorded {
            self.log(format!(
                "A file a save left beside a project is not named by any save's record and was left as it is: {}",
                path.display()
            ));
        }
    }
    /// A save that failed put the version it had moved aside back under
    /// the project's name as a copy ([`ProjectIoError::PutBack`]): the same
    /// bytes in another file. The session carries on with that file, so
    /// its next save is an ordinary one, if the file there holds exactly
    /// the version the session read.
    fn adopt_put_back(
        &mut self,
        id: &str,
        error: &crate::ProjectIoError,
        put_back: Option<project_io::FileVersion>,
    ) {
        if !matches!(error, crate::ProjectIoError::PutBack(_)) {
            return;
        }
        let Some(Destination::File(path)) = self.sessions.get(id).map(|s| &s.destination) else {
            return;
        };
        let Some(version) = self
            .project(id)
            .and_then(|p| p.store().file().version.clone())
        else {
            return;
        };
        // Read by the save's worker, right after it put the file back.
        if let Some(now) = put_back
            && now.path == *path
            && now.hash == version.hash
        {
            self.project_mut(id).unwrap().store_mut().file_moved(now);
        }
    }
    /// Whether session `id`'s last save is on a volume that could not prove
    /// it durable.
    fn note_unproven(&mut self, id: &str, unproven: bool) {
        if unproven {
            self.unproven.insert(id.to_owned());
        } else {
            self.unproven.remove(id);
        }
    }
    /// The copy this machine keeps of `id`'s last save to a volume that
    /// could not prove it durable, when the file just read (`hash`) is not
    /// that save: it may not have arrived.
    fn unconfirmed_copy(&self, id: &str, hash: &str) -> Option<PathBuf> {
        let local = self.unconfirmed_dir(id)?;
        // Read back with that version: no proof it is durable on the
        // server (it can come from a cache), so the copy stays, until a
        // later save's copy takes its place or a save is proven durable.
        if local.join(format!("{hash}.pmv")).is_file() {
            return None;
        }
        std::fs::read_dir(&local)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "pmv"))
    }
    /// The other version a save kept beside the project that its reply
    /// names: the one found at the path, else the first of the versions an
    /// earlier save had retained and this one found changed. Every one of
    /// them is in a save's record until the person has seen it
    /// (`ShellCall::KeptBeside`).
    fn note_changed(&mut self, _id: &str, receipt: &crate::SaveReceipt) -> Option<PathBuf> {
        receipt
            .displaced
            .clone()
            .or_else(|| receipt.changed.first().cloned())
    }
    /// The last save in place installed its file but its folder did not
    /// sync. Before the next save in place: the folder is synced again (a
    /// failure fails this save too, and the ticket stays), and if the name
    /// still holds exactly that save's file it is adopted, as the save it
    /// is; edits made since stay unsaved and are what this save writes. A
    /// file changed since is not adopted: this save then finds it changed.
    ///
    /// A Save As is adopted whole: the store's file, the session's
    /// destination and the lock taken at the new file change together, and
    /// the library entry names the new file. Not adopted, none of them
    /// changes: the session stays the file's it was, and the lock goes.
    fn adopt_unfinalized(&mut self, id: &str) -> Result<(), KernelFailure> {
        let Some(ticket) = self.sessions.get_mut(id).and_then(|s| s.unfinalized.take()) else {
            return Ok(());
        };
        let dir = ticket
            .receipt
            .path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_owned();
        // Synced by the worker that ran this save's disk work, or here.
        let presynced = self
            .save_prelude
            .as_mut()
            .filter(|pre| pre.project == id)
            .and_then(|pre| pre.synced.take())
            .filter(|(synced, _)| *synced == dir)
            .map(|(_, result)| result);
        let synced = presynced.unwrap_or_else(|| {
            project_io::folder_sync_now(&dir, &self.publish_hooks).map_err(|e| e.to_string())
        });
        if let Err(message) = synced {
            self.sessions.get_mut(id).unwrap().unfinalized = Some(ticket);
            return Err(failure(crate::ProjectIoError::Finalize {
                message,
                receipt: None,
            }));
        }
        let Unfinalized {
            receipt,
            path,
            lock,
        } = ticket;
        // Proven by the worker that ran this save's disk work, only if the
        // name still leads to exactly the file that proof covered; else (a
        // direct caller) here. Anything else is not adopted: the work stays
        // unsaved, with its journal, and the save finds the file changed.
        let proven = self
            .save_prelude
            .as_mut()
            .filter(|pre| pre.project == id)
            .and_then(|pre| pre.ticket.take());
        let unchanged = match proven {
            Some(Some(covered)) => {
                covered.same_identity(&receipt.version.stat)
                    && project_io::lstat_file(&receipt.version.path)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(&covered)
            }
            Some(None) => false,
            None => receipt.version.is_unchanged().unwrap_or(false),
        };
        if !unchanged {
            return Ok(());
        }
        self.note_changed(id, &receipt);
        self.note_unproven(id, receipt.unproven);
        self.project_mut(id)
            .unwrap()
            .store_mut()
            .finish_save(*receipt)
            .map_err(failure)?;
        self.save_published(id);
        if let Some(path) = path {
            let s = self.sessions.get_mut(id).unwrap();
            s.destination = Destination::File(path);
            s.lock = lock;
            if self.library.is_some() {
                self.save_library_slot(id, id, false)?;
            }
        }
        Ok(())
    }
    /// Files a save or a recovery found changed when they were to go and
    /// could not keep beside their project ([`project_io::Stray`]): the
    /// Error Log says where each is (the Trash, or hidden where it was).
    /// The save's record tells the person until they have seen it; one
    /// whose record could not be written is told by the open session's own
    /// rows instead, and waits for a session of its project when none is
    /// open (an Open that failed after its recovery ran).
    fn tell_strays(&mut self) {
        let strays = match self.publish_hooks.strays.lock() {
            Ok(mut strays) => std::mem::take(&mut *strays),
            Err(_) => return,
        };
        for stray in &strays {
            self.log(format!(
                "A file from an earlier save of {} was changed after it was saved and could \
                 not be kept next to the project; it is {}: {}",
                stray.project.display(),
                if stray.trashed {
                    "in the Trash"
                } else {
                    "still hidden in the project's folder"
                },
                stray.path.display()
            ));
        }
        let mut waiting = std::mem::take(&mut self.unseen_strays);
        for stray in strays.into_iter().filter(|stray| !stray.recorded) {
            if !waiting.contains(&stray) {
                waiting.push(stray);
            }
        }
        for stray in waiting {
            let Some(id) = self.sessions.iter().find_map(|(id, s)| {
                matches!(&s.destination, Destination::File(p) if *p == stray.project)
                    .then(|| id.clone())
            }) else {
                self.unseen_strays.push(stray);
                continue;
            };
            let why = if stray.trashed { "trashed" } else { "hidden" };
            if let Some(Value::Object(meta)) = std::sync::Arc::make_mut(&mut self.state.ui)
                .get_mut(&id)
                .map(|ui| std::sync::Arc::make_mut(&mut ui.session))
            {
                push_kept(meta, [kept_row(why, Some(&stray.path))]);
                let _ = self.save_session_meta(&id);
            }
        }
    }
    /// The file session `id` saves to was renamed or moved while open: carry
    /// on at the place the system says it is now (the same inode, its bytes
    /// proven unchanged, never a Trash), under a lock taken there. A file
    /// with no name any more is left to the save to report (Save As still
    /// works from the descriptor the session holds).
    fn follow_file(&mut self, id: &str) {
        let Some(Destination::File(path)) = self.sessions.get(id).map(|s| &s.destination) else {
            return;
        };
        // A save that could not put the file back under its name left it
        // aside: it is put back now, not followed to its private name.
        let path = path.clone();
        // Settled by the worker that ran this save's disk work, or here.
        let left = match self
            .save_prelude
            .take()
            .filter(|pre| pre.project == id && pre.path.as_ref() == Some(&path))
        {
            Some(pre) => pre.settled,
            None => project_io::settle(&path, &self.host()),
        };
        if let Some(e) = &left.unsynced {
            self.log(format!(
                "Recovery beside {} could not sync its folder: {e}",
                path.display()
            ));
        }
        self.log_unrecorded(&left);
        let Some(version) = self
            .project(id)
            .and_then(|p| p.store().file().version.clone())
        else {
            return;
        };
        let Ok(Some(moved)) = version.moved() else {
            return;
        };
        let Ok(lock) = self.lock_project(&moved.path) else {
            return;
        };
        let path = moved.path.clone();
        self.project_mut(id).unwrap().store_mut().file_moved(moved);
        let session = self.sessions.get_mut(id).unwrap();
        session.destination = Destination::File(path);
        session.lock = Some(lock);
    }
    /// Opens the copy `copy` in place of the file it stands in for; the
    /// reply still says the file opened as a copy, and why. The copy is this
    /// library's own project: what kept the file from opening in place (the
    /// original app running, a read-only folder) does not apply to it, or
    /// every open would make a copy of the copy.
    fn reopen_copy(
        &mut self,
        id: String,
        copy: String,
        decision: OpenDecision,
        mode: RecoveryMode,
    ) -> Result<ShellReply, KernelFailure> {
        let profile = self
            .library
            .as_ref()
            .ok_or_else(|| failure("Attach a native library first"))?
            .store()
            .dir()
            .to_path_buf();
        let source = SessionSource::Library {
            profile,
            project: copy,
        };
        Ok(match self.open_session_mode(id, source, None, mode)? {
            ShellReply::Opened {
                session,
                recovery,
                info,
                ..
            } => ShellReply::Opened {
                session,
                recovery,
                decision,
                info,
            },
            other => other,
        })
    }
    fn owns_library(&self, profile: &std::path::Path) -> bool {
        self.library.as_ref().is_some_and(|w| {
            w.store().dir().canonicalize().ok()
                == LibraryStore::open(profile).dir().canonicalize().ok()
        })
    }
    /// The external file a library entry stands for (plan §6: a file opened
    /// from disk is its own entry). A recovery copy with a library body uses
    /// that body; older file-only entries must still open their backing file.
    fn file_entry(&self, id: &str) -> Option<PathBuf> {
        let w = self.library.as_ref()?;
        let meta = w.store().read(&format!("projectMeta.{id}")).ok()??;
        let path = PathBuf::from(meta.get("file")?.get("path")?.as_str()?);
        let backing = w.store().dir().parent()?.join("recovery-files");
        let has_body =
            path.starts_with(backing) && w.store().read(&format!("project.{id}")).ok()?.is_some();
        (!has_body).then_some(path)
    }
    /// A file entry whose file is gone: its journal's work opens as a
    /// recovered copy in the library, as recovery does anywhere else: an
    /// open that asks gets the Recover question (`RecoveryRequired`), and
    /// only the person's choice makes the copy or sets the work aside
    /// (PM-405, Sol review). The entry stays, naming the file.
    fn open_without_file(
        &mut self,
        id: String,
        project: &str,
        mode: RecoveryMode,
        source: SessionSource,
        electron_profile: Option<PathBuf>,
    ) -> Result<ShellReply, KernelFailure> {
        const GONE: &str = "The project’s file isn’t available";
        let recovered = self.recover(project, None, None);
        let r = match recovered {
            Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } => r,
            Recovery::Unrecoverable { .. } => return Err(failure(
                "The project’s file isn’t available, and its unsaved changes can’t be replayed without it. They are kept.",
            )),
            Recovery::Nothing => return Err(failure(GONE)),
        };
        let stamp = format!(
            "file-only:{}:{}:{}",
            r.session.display(),
            r.revision,
            r.document.canonical_hash().unwrap_or_default()
        );
        let choice = match mode {
            RecoveryMode::Legacy => RecoveryDecision::Recover,
            RecoveryMode::Ask => {
                self.pending_recovery.retain(|_, p| p.id != id);
                let ticket = crate::new_id("recovery-choice");
                let recovery = RecoveryResult::OfferCopy {
                    project: id.clone(),
                    truncated: r.truncated,
                };
                self.pending_recovery.insert(
                    ticket.clone(),
                    PendingRecovery {
                        id,
                        source,
                        electron_profile,
                        stamp,
                        prepared: None,
                        fresh: Freshness::new(),
                    },
                );
                return Ok(ShellReply::RecoveryRequired { ticket, recovery });
            }
            RecoveryMode::Decide(choice, expected) => {
                if expected != stamp {
                    return Err(failure("Recovery base changed; prepare the open again"));
                }
                choice
            }
        };
        match choice {
            RecoveryDecision::Recover | RecoveryDecision::OpenAsCopy => {
                let crashed = r.session.clone();
                let copy = self.recovery_copy(r, None)?;
                crate::journal::retire_chain(&crashed);
                let profile = self.library.as_ref().unwrap().store().dir().to_path_buf();
                self.open_session(
                    id,
                    SessionSource::Library {
                        profile,
                        project: copy,
                    },
                    None,
                )
            }
            // Set aside, as a declined recovery is anywhere else; nothing
            // opens, for the file is not here.
            RecoveryDecision::Discard | RecoveryDecision::OpenSavedVersion => {
                crate::journal::archive_chain(r.session).map_err(failure)?;
                Err(failure(GONE))
            }
        }
    }
    fn file_entry_project(
        &self,
        id: &str,
    ) -> Result<crate::library::LibraryProject, KernelFailure> {
        let Some(path) = self.file_entry(id).filter(|p| p.is_file()) else {
            // The file is gone: its journal holds the newest state, if any.
            return match self.recover(id, None, None) {
                Recovery::Recovered(r) | Recovery::Copy { recovered: r, .. } => {
                    Ok(crate::library::LibraryProject {
                        id: id.into(),
                        project: pm_model::canonical::realize_project(
                            r.document.to_value().unwrap_or(Value::Null),
                        ),
                        history: Some(r.history.snapshot().to_saved_packed()),
                        workspace: Some(r.workspace),
                        session: self.library.as_ref().and_then(|w| {
                            w.store().read(&format!("projectMeta.{id}")).ok().flatten()
                        }),
                        journal_applied: 0,
                        journal_skipped: 0,
                        from_autosave: false,
                    })
                }
                _ => Err(failure("The project’s file isn’t available")),
            };
        };
        let opened = project_io::open_project(&path, OpenOptions::default()).map_err(failure)?;
        let session = self
            .library
            .as_ref()
            .and_then(|w| w.store().read(&format!("projectMeta.{id}")).ok().flatten());
        Ok(crate::library::LibraryProject {
            id: id.into(),
            project: pm_model::canonical::realize_project(
                opened.document.to_value().unwrap_or(Value::Null),
            ),
            history: opened.history.map(|h| h.snapshot().to_saved_packed()),
            workspace: opened.file.envelope.workspace.clone(),
            session,
            journal_applied: 0,
            journal_skipped: 0,
            from_autosave: false,
        })
    }
    /// A file session's library entry: its row and where the file is. The
    /// file is the project; the journal is its crash recovery.
    fn save_file_entry(&mut self, id: &str) -> Result<(), KernelFailure> {
        let p = self.project(id).unwrap();
        let session = &self.sessions[id];
        let meta = self
            .state
            .ui
            .get(id)
            .map(|ui| ui.to_session())
            .unwrap_or_else(|| (*session.meta).clone());
        let mut meta = with_workspace(file_metadata(meta, p.store()), p.workspace());
        // Save As and opening an existing file both come here with the file's
        // lock. Retire the old copy warning in the entry and in the UI state
        // that would otherwise write it back on close. Library copies with
        // recovery media also use file_metadata, but keep their copy record.
        let was_copy = meta
            .as_object_mut()
            .and_then(|m| m.remove("copyOf"))
            .is_some();
        let summary = entry_summary(p.store().root());
        let writer = self
            .library
            .as_ref()
            .ok_or_else(|| failure("Attach a native library first"))?;
        writer
            .save_file_entry(id, &summary, meta.clone(), self.compacting)
            .map_err(failure)?;
        if was_copy
            && let Some(ui) = std::sync::Arc::make_mut(&mut self.state.ui).get_mut(id)
            && let Some(fields) = std::sync::Arc::make_mut(&mut ui.session).as_object_mut()
        {
            fields.remove("copyOf");
        }
        self.sessions.get_mut(id).unwrap().meta = std::sync::Arc::new(meta);
        Ok(())
    }
    /// The library entry's view state alone, for a file closed unchanged:
    /// where the person left off, without rewriting the project body.
    /// Whether library slot `slot` already holds what a close would write
    /// for a store that is as saved: no closed-project rename waiting to be
    /// written into its body, and every media item kept by the app: in the
    /// library's media store, in the slot's own backing file under the
    /// profile's recovery files (a recovered copy's), or a link the project
    /// keeps outside. Media still read from another file (one that may go
    /// away) are stored by the close.
    fn library_slot_holds(&self, slot: &str, store: &crate::DocumentStore) -> bool {
        let Some(writer) = &self.library else {
            return false;
        };
        let Some(profile) = writer.store().dir().parent() else {
            return false;
        };
        let media = profile.join(crate::library_media::DIR);
        let own_file = store
            .path()
            .filter(|path| path.starts_with(profile.join("recovery-files")));
        let kept = |entry: &project_io::MediaEntry| {
            crate::library_media::is_stored(entry, &media)
                || store.media().is_linked(&entry.id)
                || match &entry.source {
                    project_io::MediaSource::Embedded { file, .. } => {
                        own_file.is_some_and(|own| own == file.path.as_path())
                    }
                    _ => false,
                }
        };
        let renamed = writer.store().renamed(slot).ok().flatten().is_some();
        let unstored: Vec<&str> = store
            .media()
            .iter()
            .filter(|entry| !kept(entry))
            .map(|entry| entry.id.as_str().unwrap_or("?"))
            .collect();
        if std::env::var_os("PM_SAVE_TRACE").is_some() {
            eprintln!("PM_SAVE slot {slot}: renamed {renamed}, media not in the library {unstored:?}");
        }
        !renamed && unstored.is_empty()
    }
    fn save_session_meta(&mut self, id: &str) -> Result<(), KernelFailure> {
        let Some(writer) = &self.library else {
            return Ok(());
        };
        let p = self.project(id).unwrap();
        let session = &self.sessions[id];
        let meta = self
            .state
            .ui
            .get(id)
            .map(|ui| ui.to_session())
            .unwrap_or_else(|| (*session.meta).clone());
        let mut meta = with_workspace(file_metadata(meta, p.store()), p.workspace());
        if let Value::Object(m) = &mut meta {
            if session.unsaved_new {
                m.insert("unsavedNew", Value::Bool(true));
            } else {
                m.remove("unsavedNew");
            }
        }
        writer
            .set(&format!("projectMeta.{id}"), meta.clone())
            .and_then(|()| writer.flush())
            .map_err(failure)?;
        self.sessions.get_mut(id).unwrap().meta = std::sync::Arc::new(meta);
        Ok(())
    }
}

/// A library row's `name`, `w` and `h`, as the realized project has them
/// (the open composition's size), read without realizing the document.
fn entry_summary(root: Option<&pm_model::doc::Node>) -> Value {
    let mut m = Map::new();
    let Some(root) = root else {
        return Value::Object(m);
    };
    let comp = root
        .get("compId")
        .and_then(|id| match id.kind() {
            pm_model::doc::NodeKind::String(s) => Some(s.clone()),
            _ => None,
        })
        .and_then(|id| root.get("comps")?.get(id.as_str()?).cloned());
    if let Some(name) = root.get("name") {
        m.insert("name", name.to_value());
    }
    for k in ["w", "h"] {
        if let Some(v) = comp.as_ref().and_then(|c| c.get(k)).or_else(|| root.get(k)) {
            m.insert(k, v.to_value());
        }
    }
    Value::Object(m)
}

/// A file entry's metadata with the project's workspace, so reopening the
/// file restores the panels the person left (v1's project state did).
fn with_workspace(meta: Value, workspace: &Value) -> Value {
    let mut m = meta.as_object().cloned().unwrap_or_default();
    if workspace.as_object().is_some() {
        m.insert("workspace", workspace.clone());
    }
    Value::Object(m)
}
fn file_metadata(meta: Value, store: &crate::DocumentStore) -> Value {
    let mut m = meta.as_object().cloned().unwrap_or_default();
    let mut file = m
        .get("file")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(path) = store.path() {
        file.insert("path", Value::from(path.to_string_lossy().into_owned()));
    }
    if let Some(version) = &store.file().version {
        file.insert("savedHash", Value::from(version.hash.clone()));
        file.insert("baselineHash", Value::from(version.hash.clone()));
        // Which file this was (text: neither fits a JSON number). A rename
        // keeps both; a copy of the file has neither.
        file.insert("dev", Value::from(version.stat.dev.to_string()));
        file.insert("ino", Value::from(version.stat.ino.to_string()));
    }
    m.insert("file", Value::Object(file));
    Value::Object(m)
}

#[cfg(test)]
mod deferred_tests {
    use super::*;

    fn deferred_file() -> project_io::OpenedProject {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("saved.pmv");
        let header = serde_json::json!({"document":{
            "proj":{"id":"P","name":"Saved","compId":"C","w":640,"h":360,"fps":30,"dur":10,"layers":[],"assets":{}},
            "history":{"version":1,"paths":"composition","index":0,"padding":"x".repeat(256 * 1024),
                "entries":[{"label":"Rename","forward":[{"path":["name"],"exists":true,"value":"Saved"}],
                    "backward":[{"path":["name"],"exists":true,"value":"Before"}]}]}
        },"media":[]}).to_string();
        let mut bytes = b"PMV3\n".to_vec();
        bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
        bytes.extend_from_slice(header.as_bytes());
        std::fs::write(&file, bytes).unwrap();
        let opened = project_io::open_project_deferred(&file, Default::default()).unwrap();
        assert!(opened.history.is_none());
        opened
    }

    #[test]
    fn deferred_save_as_is_clean_after_undo_during_save_and_redo() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::DocumentStore::open(deferred_file());
        let target = SaveTarget::SaveAs {
            path: dir.path().join("copy.pmv"),
            replace: false,
        };
        let plan = store.prepare_save(target, Default::default()).unwrap();
        store.undo().unwrap();
        store.finish_save(plan.run().unwrap()).unwrap();
        assert!(store.is_dirty());
        store.redo().unwrap();
        assert!(!store.is_dirty());
        assert!(!store.needs_save());
    }

    #[test]
    fn clean_journal_open_does_not_join_deferred_undo() {
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = Kernel::new(crate::KernelConfig {
            journal_root: Some(dir.path().join("journals")),
            ..Default::default()
        });
        kernel.shell(ShellCall::AttachLibrary {
            profile: dir.path().to_owned(),
            format: DiskFormat::V1_2,
            electron_profile: None,
        }).unwrap();
        let opened = deferred_file();
        let pending = opened.pending_history.clone().unwrap();
        let info = kernel.open("P", OpenSource::File(opened)).unwrap();
        assert!(info.journal.is_some());
        assert_eq!(info.history_entries, 1);
        assert!(!pending.resolved());
        let undo = crate::Request::new(
            crate::Caller::native(),
            crate::Call::History(crate::HistoryCall::Undo),
        );
        kernel.handle("P", undo).unwrap().reply.unwrap();
        assert!(pending.resolved());
        kernel.flush_project("P").unwrap();
        let Recovery::Recovered(work) = kernel.recover("P", Some(&info.base_hash), None) else {
            panic!("the first undo should replay from checkpoint zero");
        };
        assert!(work.history.can_redo());
        assert_eq!(work.document.root().unwrap().get("name").unwrap().to_value(), Value::from("Before"));
    }

    #[test]
    fn late_recovery_base_includes_deferred_undo() {
        let mut source = OpenSource::File(deferred_file());
        let (history, _) = saved_state(&mut source).unwrap();
        assert!(history.can_undo());
    }
}
