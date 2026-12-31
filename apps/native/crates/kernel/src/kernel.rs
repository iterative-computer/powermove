//! The kernel core: every open project, its transactions and its journal.
//!
//! [`Kernel`] is synchronous and single-threaded by construction; the
//! [`actor`](crate::actor) runs it on its own thread and is the only way the
//! app reaches it. Tests drive it directly.
//!
//! Order inside [`Kernel::handle`] (the publication boundary of §3.2.1):
//! the call runs and publishes its revision in the store, its durable
//! changes are `write(2)`n to the journal, and only then does the caller get
//! its acknowledgement (and observers their events, from the actor).

use std::collections::BTreeMap;
use std::path::PathBuf;

use pm_model::Document;
use pm_model::json::Value;

use crate::document::{DocumentStore, Tap};
use crate::history::History;
use crate::journal::{
    self, CheckpointState, Durability, Journal, JournalConfig, Recovered, Recovery,
};
use crate::library::LibraryProject;
use crate::model;
use crate::project_io::OpenedProject;
use crate::project_files::Finds;
use crate::tx::{Call, Handled, Notice, Project, Request, WorkspaceCall};

/// Kernel knobs.
#[derive(Clone, Debug, Default)]
pub struct KernelConfig {
    /// Where journals live (`<root>/<project id>/<session>/`). `None`: no
    /// journal (tests, headless tools that never edit).
    pub journal_root: Option<PathBuf>,
    pub journal: JournalConfig,
    /// Fonts for commands that measure text. `None`: those commands refuse.
    pub text: Option<crate::text_host::SharedTextHost>,
    /// Which fonts a project carries. `None`: the ones its file has.
    pub fonts: Option<crate::project_fonts::SharedProjectFonts>,
    /// Previous versions (`<root>/<project id>/`). Every production host sets
    /// this: a save without it deletes the file it replaces.
    pub backup_root: Option<PathBuf>,
    /// The host has an idle, profile-wide backup retention worker.
    pub defer_backup_retention: bool,
    /// Where local project locks live (`locks::lock_project`). `None`: the
    /// user's lock folder ([`crate::locks::user_lock_root`]), which every
    /// build and profile of the app shares, so two of them never write one
    /// project file. Set only to isolate a test.
    pub lock_root: Option<PathBuf>,
    /// The system's file coordination, asked for a coordinated write around
    /// every save's publication and every recovery move
    /// ([`crate::project_io::WriteCoordinator`]). `None`: saves are not
    /// coordinated (tests, hosts without one).
    pub write_coordinator: Option<crate::project_io::SharedWriteCoordinator>,
    /// The person's Trash: where versions of a project a save no longer
    /// needs go, instead of being deleted (`project_io::TrashHook`).
    /// `None`: they stay where they are and the Error Log lists them.
    pub trash: Option<crate::project_io::TrashHook>,
    /// Who keeps the history of project files
    /// ([`crate::project_files::ProjectFiles`]). `None`: nobody.
    pub project_files: Option<crate::project_files::SharedProjectFiles>,
    /// Test hooks on publication for a kernel a test does not hold (one on
    /// its own thread); `trash` above still names the Trash.
    #[doc(hidden)]
    pub publish_hooks: Option<crate::project_io::PublishHooks>,
    /// While above zero, each worker thread the actor asks for is refused
    /// (and the count goes down), as the system refuses one when it runs
    /// out of threads.
    #[doc(hidden)]
    pub refused_workers: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    /// Optional allocator collection on the actor after two seconds idle.
    /// Snapshots allocated here may be freed later by UI/render owners;
    /// thread-local allocators need their allocating thread to collect.
    pub idle_memory_relief: Option<fn()>,
    /// How long Undo, Redo and Seal wait for another writer's structural
    /// edit before it is ended for them. `None`: [`crate::tx::UNDO_WAIT_LIMIT`].
    pub undo_wait_limit: Option<std::time::Duration>,
}

/// Where an opened project comes from.
#[derive(Debug)]
pub enum OpenSource {
    /// A new project from a project value (stored or canonical form).
    Untitled(Value),
    /// A `.pmv` read by [`crate::open_project`].
    File(OpenedProject),
    RecoveredFile {
        opened: OpenedProject,
        supersedes: Vec<PathBuf>,
        /// What the recovered work descends from ([`Recovered::bases`]).
        ancestors: Vec<crate::journal::Ancestor>,
    },
    /// A library slot read by [`crate::library::LibraryStore::load`].
    Library(LibraryProject),
    LibraryWithFile {
        lib: LibraryProject,
        file: crate::project_io::ProjectFile,
    },
    /// Recovered work ([`Kernel::recover`]); `supersedes` are the sessions
    /// it replaces (deleted once the new session's checkpoint is durable).
    Recovered {
        recovered: Recovered,
        supersedes: Vec<PathBuf>,
    },
    /// The open project `of` as it is, to be worked on beside it: without
    /// its history, and in memory only, so nothing of it outlives the app.
    Draft { of: String },
}

/// What [`Kernel::open`] reports.
#[derive(Clone)]
pub struct OpenInfo {
    pub project: String,
    pub revision: u64,
    /// Canonical SHA-256 of the document as opened (the journal base).
    pub base_hash: String,
    pub journal: Option<PathBuf>,
    /// Imported entries, or the stored count while file history is pending.
    pub history_entries: usize,
    /// Persisted history that could not be imported (never silently: the
    /// project opens with empty undo and this notice).
    pub history_rejected: bool,
    /// Why (generic wording).
    pub history_error: Option<String>,
    /// Inert manifest and files for consent/reporting. The kernel never loads code.
    pub extension_bundle: pm_model::json::Map,
}

impl std::fmt::Debug for OpenInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenInfo")
            .field("project", &self.project)
            .field("revision", &self.revision)
            .field("base_hash", &self.base_hash)
            .field("journal", &self.journal)
            .field("history_entries", &self.history_entries)
            .field("history_rejected", &self.history_rejected)
            .field("history_error", &self.history_error)
            .field("has_extension_bundle", &!self.extension_bundle.is_empty())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum KernelFailure {
    NoProject(String),
    AlreadyOpen(String),
    Journal(String),
    Storage(String),
    /// The project stopped after an internal error ([`Kernel::quarantine`]):
    /// it takes no edits or saves until it is reopened from its journal.
    Faulted(String),
    /// The person only looks at the project now ([`crate::tx::Looks`]).
    LooksOnly,
}

impl std::fmt::Display for KernelFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KernelFailure::NoProject(id) => write!(f, "No open project {id}"),
            KernelFailure::AlreadyOpen(id) => write!(f, "Project {id} is already open"),
            KernelFailure::Storage(m) | KernelFailure::Faulted(m) => write!(f, "{m}"),
            KernelFailure::Journal(m) => {
                write!(f, "The recovery journal could not be started: {m}")
            }
            KernelFailure::LooksOnly => write!(f, "The project can only be looked at now"),
        }
    }
}

impl std::error::Error for KernelFailure {}

pub(crate) struct Slot {
    pub project: Project,
    journal: Option<Journal>,
    /// While a preview shows the project another way: the project as it is,
    /// and the changes kept from the journal until the preview ends.
    preview: Option<(std::sync::Arc<Document>, Vec<Tap>)>,
    base_hash: String,
    /// Set by [`Kernel::quarantine`]; never cleared (reopen to recover).
    fault: Option<String>,
    /// Opened as an [`OpenSource::Draft`]: nobody undoes in it.
    draft: bool,
}

/// What the journal is told of `taps`: nothing while a preview shows, then
/// only how the project differs from before it, which is not at all unless
/// someone edited meanwhile. `now`: the journal is written whatever shows.
fn settle_preview(
    project: &Project,
    preview: &mut Option<(std::sync::Arc<Document>, Vec<Tap>)>,
    taps: Vec<Tap>,
    now: bool,
) -> Vec<Tap> {
    let store = project.store();
    if project.previewing() && !now {
        let (_, held) = preview.get_or_insert_with(|| (store.current().clone(), Vec::new()));
        held.extend(taps);
        return Vec::new();
    }
    let Some((before, mut held)) = preview.take() else {
        return taps;
    };
    held.extend(taps);
    let revisions = held.iter().all(|t| matches!(t, Tap::Rev { .. }));
    match (held.first(), held.last()) {
        (Some(Tap::Rev { base, .. }), Some(Tap::Rev { revision, .. })) if revisions && !now => {
            vec![Tap::Rev {
                base: *base,
                revision: *revision,
                ops: pm_model::ops::diff_node_ops(before.root(), store.root()).into(),
            }]
        }
        _ => held,
    }
}

/// Journals the changes no call did (a save giving the project an id) and
/// those a preview holds back: before a save point names a state, and before
/// a new journal starts from one.
fn journal_waiting(
    project: &Project,
    preview: &mut Option<(std::sync::Arc<Document>, Vec<Tap>)>,
    taps: Vec<Tap>,
    journal: &mut Journal,
    durability: &Durability,
) -> std::io::Result<()> {
    let taps = settle_preview(project, preview, taps, true);
    journal.append(durability, &taps, None, || {
        let store = project.store();
        CheckpointState {
            revision: store.revision(),
            document: store.current().clone(),
            history: store.history().snapshot(),
            workspace: project.workspace().clone(),
        }
    })
}

/// Every open project. See the module docs.
pub struct Kernel {
    config: KernelConfig,
    history_order: Vec<String>,
    history_max_bytes: usize,
    history_max_entries: usize,
    pub(crate) trimmed_projects: Vec<String>,
    pub(crate) publish_hooks: crate::project_io::PublishHooks,
    /// Open projects whose last save is on a volume that could not prove it
    /// durable: their journals are kept at close.
    pub(crate) unproven: std::collections::HashSet<String>,
    log: Vec<String>,
    durability: Option<Durability>,
    slots: BTreeMap<String, Slot>,
    pub(crate) compacting: bool,
    pub(crate) pending_recovery: BTreeMap<String, crate::session::PendingRecovery>,
    pub(crate) library: Option<crate::persistence::LibraryWriter>,
    pub(crate) agent_storage: crate::agent_storage::AgentStorage,
    pub(crate) sessions: BTreeMap<String, crate::session::Session>,
    pub(crate) state: crate::state::StateSnapshot,
    /// Disk work a worker did for the call the actor runs next
    /// ([`crate::session::OpenPrelude`], [`crate::session::SavePrelude`]).
    pub(crate) open_prelude: Option<Box<crate::session::OpenPrelude>>,
    pub(crate) save_prelude: Option<Box<crate::session::SavePrelude>>,
    /// Project files a worker is reading for an open, and sessions a worker
    /// is settling for a save: one at a time each.
    pub(crate) opening: Vec<PathBuf>,
    pub(crate) preparing: Vec<String>,
    /// Files no record tells about ([`crate::project_io::Stray`]) whose
    /// project has no open session yet: told once one opens.
    pub(crate) unseen_strays: Vec<crate::project_io::Stray>,
}

impl Kernel {
    pub fn new(config: KernelConfig) -> Kernel {
        let durability = config
            .journal_root
            .as_ref()
            .map(|_| Durability::new(config.journal.clone()));
        let mut publish_hooks = config.publish_hooks.clone().unwrap_or_default();
        publish_hooks.trash = config.trash.clone().or(publish_hooks.trash);
        Kernel {
            config,
            history_order: Vec::new(),
            history_max_bytes: crate::history::DEFAULT_MAX_BYTES,
            history_max_entries: crate::history::MAX_ENTRIES,
            trimmed_projects: Vec::new(),
            publish_hooks,
            unproven: Default::default(),
            log: Vec::new(),
            durability,
            slots: BTreeMap::new(),
            library: None,
            agent_storage: Default::default(),
            compacting: false,
            pending_recovery: BTreeMap::new(),
            sessions: BTreeMap::new(),
            state: crate::state::StateSnapshot::seeded(),
            open_prelude: None,
            save_prelude: None,
            opening: Vec::new(),
            preparing: Vec::new(),
            unseen_strays: Vec::new(),
        }
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.slots.get(id).map(|s| &s.project)
    }

    pub fn project_mut(&mut self, id: &str) -> Option<&mut Project> {
        self.slots.get_mut(id).map(|s| &mut s.project)
    }

    pub fn projects(&self) -> impl Iterator<Item = &str> {
        self.slots.keys().map(String::as_str)
    }

    pub fn durability(&self) -> Option<&Durability> {
        self.durability.as_ref()
    }

    /// Why `id` stopped taking edits, if an internal error stopped it.
    pub fn fault(&self, id: &str) -> Option<&str> {
        self.slots.get(id).and_then(|s| s.fault.as_deref())
    }

    /// Stops `id` after a panic interrupted a call on it, whose changes may
    /// be half applied: it refuses edits, saves and exports from now on,
    /// and nothing more of it reaches its journal (the durable change of the
    /// interrupted call, if not yet appended, is dropped). Its journal holds
    /// every edit acknowledged before the error; closing keeps it, and the
    /// next open offers to recover it. Returns whether `id` was open.
    pub fn quarantine(&mut self, id: &str, reason: &str) -> bool {
        let Some(slot) = self.slots.get_mut(id) else {
            return false;
        };
        if slot.fault.is_none() {
            slot.fault = Some(reason.to_owned());
        }
        let store = slot.project.store_mut();
        drop(store.take_tap());
        drop(slot.project.take_outbox());
        drop(slot.project.take_notices());
        true
    }

    /// Refuses `id` if it stopped after an internal error.
    pub(crate) fn refuse_faulted(&self, id: &str) -> Result<(), KernelFailure> {
        match self.fault(id) {
            Some(reason) => Err(KernelFailure::Faulted(format!(
                "This project stopped after an internal error ({reason}). Reopen it to recover \
                 every edit made before the error."
            ))),
            None => Ok(()),
        }
    }

    pub(crate) fn project_dir(&self, id: &str) -> Option<PathBuf> {
        let durable_id = self
            .sessions
            .get(id)
            .and_then(|s| match &s.destination {
                crate::session::Destination::Library(_) => Some(s.journal_id.as_str()),
                _ => None,
            })
            .unwrap_or(id);
        self.config
            .journal_root
            .as_ref()
            .map(|r| r.join(durable_id))
    }

    /// Opens a project under `id` (the library id, or any unique id).
    pub fn open(&mut self, id: &str, source: OpenSource) -> Result<OpenInfo, KernelFailure> {
        self.open_known(id, source, None, None)
    }
    /// [`Kernel::open`] given the canonical hash of `source`'s document,
    /// which a large project should not pay for twice.
    ///
    /// `durable_id`: the library slot the session will save to when it is not
    /// `id` (a recovered or read-only file opened as a copy). The journal
    /// starts in that slot's folder, where its later sessions go and where
    /// recovery of that slot looks, never in the folder of the file `id`
    /// names (whose next open would try to replay it onto the file).
    pub(crate) fn open_known(
        &mut self,
        id: &str,
        source: OpenSource,
        known_base: Option<String>,
        durable_id: Option<&str>,
    ) -> Result<OpenInfo, KernelFailure> {
        if crate::library::parse_key(&format!("project.{id}")).is_none() {
            return Err(KernelFailure::Storage("Invalid project id".into()));
        }
        if self.slots.contains_key(id) {
            return Err(KernelFailure::AlreadyOpen(id.to_owned()));
        }
        let mut supersedes = Vec::new();
        let mut ancestors = Vec::new();
        let draft_of = match &source {
            OpenSource::Draft { of } => Some(of.clone()),
            _ => None,
        };
        let draft = draft_of.is_some();
        // The opened state is exactly its file or slot (not recovered work).
        let mut saved = matches!(
            source,
            OpenSource::File(_) | OpenSource::Library(_) | OpenSource::LibraryWithFile { .. }
        );
        let mut workspace = Value::Null;
        let mut history_error = None;
        let associated_file = match &source {
            OpenSource::LibraryWithFile { file, .. } => Some(file.clone()),
            _ => None,
        };
        // A library project has no file to carry its fonts' names.
        let library_fonts = match &source {
            OpenSource::Library(lib) => (lib.session.as_ref())
                .and_then(|m| m.get(crate::project_fonts::MEMBER))
                .cloned(),
            _ => None,
        };
        let mut store = match source {
            OpenSource::Untitled(project) => DocumentStore::new_untitled(project),
            OpenSource::File(opened) => {
                workspace = opened
                    .file
                    .envelope
                    .workspace
                    .clone()
                    .unwrap_or(Value::Null);
                DocumentStore::open(opened)
            }
            OpenSource::RecoveredFile {
                opened,
                supersedes: old,
                ancestors: from,
            } => {
                ancestors = from;
                workspace = opened
                    .file
                    .envelope
                    .workspace
                    .clone()
                    .unwrap_or(Value::Null);
                supersedes = old;
                let mut store = DocumentStore::open(opened);
                store.mark_recovered();
                store
            }
            OpenSource::Library(lib) | OpenSource::LibraryWithFile { lib, .. } => {
                let canonical = crate::project_io::canonical_with_vectors(lib.project);
                let open_comp = canonical
                    .get("compId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let history = match &lib.history {
                    None => History::new(),
                    Some(saved) => {
                        History::import(saved, open_comp.as_deref()).unwrap_or_else(|e| {
                            history_error = Some(e);
                            History::new()
                        })
                    }
                };
                if let Some(ws) = lib.workspace.or_else(|| {
                    lib.session
                        .as_ref()
                        .and_then(|m| m.get("workspace"))
                        .cloned()
                }) {
                    workspace = ws;
                }
                DocumentStore::adopt(Document::new(Some(canonical), 1), history)
            }
            OpenSource::Recovered {
                recovered,
                supersedes: old,
            } => {
                ancestors = recovered.bases.clone();
                supersedes = old;
                workspace = recovered.workspace;
                DocumentStore::recovered(recovered.document, recovered.history)
            }
            OpenSource::Draft { of } => {
                self.refuse_faulted(&of)?;
                let slot = self.slots.get(&of).ok_or(KernelFailure::NoProject(of))?;
                workspace = slot.project.workspace().clone();
                let store = slot.project.store();
                // A preview isn't the project.
                let shown = slot.preview.as_ref().map(|(document, _)| document);
                store.beside(Document::clone(shown.unwrap_or(store.current())))
            }
        };
        if let Some(file) = associated_file {
            store.inherit_file(file);
        }
        if let Some(fonts) = library_fonts {
            store.set_fonts_member(Some(fonts));
        }
        // An upgraded or history-rejected open differs from what its base
        // holds; its first checkpoint is what recovery replays from.
        saved &= supersedes.is_empty() && history_error.is_none() && !store.upgraded_on_open();
        let base_hash = match known_base.filter(|_| !store.upgraded_on_open()) {
            Some(hash) => hash,
            None => store
                .current()
                .root()
                .map(pm_model::hash::canonical_hash)
                .unwrap_or_default(),
        };
        let profile = self.library.as_ref().and_then(|x| x.store().dir().parent());
        let finds = Self::hydrate_originals(&self.config, profile, &mut store)?;
        if let Some(profile) = profile.filter(|_| finds == Finds::All) {
            let found = store.hydrate_library_media(&profile.join(crate::library_media::DIR));
            Self::found(&self.config, &store, &found);
        }
        let mut project = Project::new(store);
        project.set_workspace(workspace.clone());
        let dir = match durable_id {
            _ if draft => None,
            Some(slot) => self.config.journal_root.as_ref().map(|r| r.join(slot)),
            None => self.project_dir(id),
        };
        let journal = match (&self.durability, dir) {
            (Some(durability), Some(dir)) => {
                project.store_mut().enable_tap();
                let store = project.store();
                let revision = store.revision();
                let document = store.current().clone();
                // Capture the immutable base before any edits. Saved sessions
                // only need decoded history when checkpoint zero is written.
                let initial = move |history| CheckpointState {
                    revision,
                    document,
                    history,
                    workspace,
                };
                let journal = if let Some(pending) = store.pending_history().cloned() {
                    Journal::create_with(
                        durability, &dir, id, &base_hash, revision,
                        move || initial(pending.history().snapshot()),
                        supersedes, saved, ancestors,
                    )
                } else {
                    Journal::create(
                        durability, &dir, id, &base_hash, initial(store.history().snapshot()),
                        supersedes, saved, ancestors,
                    )
                };
                Some(journal.map_err(|e| KernelFailure::Journal(e.to_string()))?)
            }
            _ => None,
        };
        let mut extension_bundle = pm_model::json::Map::new();
        for key in ["extensions/manifest", "extensions/files"] {
            if let Some(value) = project.store().file().envelope.extra.get(key) {
                extension_bundle.insert(key, value.clone());
            }
        }
        let info = OpenInfo {
            project: id.to_owned(),
            revision: project.store().revision(),
            base_hash: base_hash.clone(),
            journal: journal.as_ref().map(|j| j.dir().to_path_buf()),
            history_entries: project.store().pending_history().map_or_else(
                || project.store().history().len(),
                |pending| pending.entry_count(),
            ),
            history_rejected: history_error.is_some(),
            history_error,
            extension_bundle,
        };
        if let Some(fonts) = &self.config.fonts {
            project.store_mut().set_fonts(Some(fonts.clone()));
            let store = project.store();
            let file = store.file();
            fonts.0.opened(
                store.doc_id(),
                file.envelope.extra.get(crate::project_fonts::MEMBER),
                &|sha256| crate::project_fonts::read(&file.media, sha256),
            );
        }
        self.slots.insert(
            id.to_owned(),
            Slot {
                project,
                journal,
                preview: None,
                base_hash,
                fault: None,
                draft,
            },
        );
        if let Some(of) = draft_of {
            std::sync::Arc::make_mut(&mut self.state.drafts).insert(id.to_owned(), of);
        }
        self.maintain_history(id);
        Ok(info)
    }

    /// Closes a project. Its journal is flushed and **kept**: until the
    /// library write path compacts it into the slot, it is the work.
    pub fn close(&mut self, id: &str) -> bool {
        if let Some(s) = self.sessions.get(id) {
            let handle = s.handle.clone();
            return self.shell(crate::session::ShellCall::Close(handle)).is_ok();
        }
        if self.project(id).is_some_and(|p| p.store().is_saving())
            || self.flush_project(id).is_err()
        {
            return false;
        }
        self.remove_closed_project(id)
    }
    /// Remove only after the caller's flush/compaction barrier succeeded.
    pub(crate) fn remove_closed_project(&mut self, id: &str) -> bool {
        self.sessions.remove(id);
        self.unproven.remove(id);
        std::sync::Arc::make_mut(&mut self.state.ui).remove(id);
        std::sync::Arc::make_mut(&mut self.state.drafts).remove(id);
        self.history_order.retain(|p| p != id);
        let closed = self.slots.remove(id);
        if let (Some(fonts), Some(slot)) = (&self.config.fonts, &closed) {
            fonts.0.closed(slot.project.store().doc_id());
        }
        closed.is_some()
    }

    /// `ProjectFiles.commit`: a save keeps the version it replaces, whichever
    /// format that was, so upgrading PMV3 or JSON preserves the original.
    pub(crate) fn save_options(&self, project: &str) -> crate::SaveOptions {
        // Project ids are validated path components at open.
        let backups = self.config.backup_root.as_ref().map(|root| {
            let mut policy = crate::project_io::BackupPolicy::new(root.join(project));
            if self.config.defer_backup_retention {
                policy.max_versions = usize::MAX;
                policy.max_bytes = u64::MAX;
            }
            policy
        });
        crate::SaveOptions {
            backups,
            hooks: self.publish_hooks.clone(),
            profile: self.profile_dir().map(Into::into),
            coordinator: self.config.write_coordinator.clone(),
            unconfirmed: self.unconfirmed_dir(project),
            fonts: self.project_fonts().zip(self.project(project)).map(|(host, p)| {
                crate::project_fonts::FontsOf {
                    host,
                    doc_id: p.store().doc_id(),
                }
            }),
            ..Default::default()
        }
    }
    pub(crate) fn project_files(&self) -> Option<crate::project_files::SharedProjectFiles> {
        self.config.project_files.clone()
    }
    pub(crate) fn write_coordinator(&self) -> Option<&crate::project_io::SharedWriteCoordinator> {
        self.config.write_coordinator.as_ref()
    }
    /// Where a copy of `project`'s last save is kept on this machine while
    /// its volume cannot prove that save durable.
    pub(crate) fn unconfirmed_dir(&self, project: &str) -> Option<PathBuf> {
        Some(self.profile_dir()?.join("unconfirmed").join(project))
    }
    pub(crate) fn project_fonts(&self) -> Option<crate::project_fonts::SharedProjectFonts> {
        self.config.fonts.clone()
    }
    /// The profile folder this kernel keeps its journals in.
    pub(crate) fn profile_dir(&self) -> Option<&std::path::Path> {
        self.config.journal_root.as_ref()?.parent()
    }
    /// A line for the host's Error Log ([`crate::KernelEvent::Log`]).
    pub(crate) fn log(&mut self, message: String) {
        if !self.log.contains(&message) {
            self.log.push(message);
        }
    }
    /// The lines logged since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
    /// Test hooks for every file save this kernel starts from now on.
    #[doc(hidden)]
    pub fn set_publish_hooks(&mut self, mut hooks: crate::project_io::PublishHooks) {
        if hooks.trash.is_none() {
            hooks.trash = self.config.trash.clone();
        }
        hooks.strays = self.publish_hooks.strays.clone();
        self.publish_hooks = hooks;
    }
    /// Exclusive use of the project file `path` ([`crate::locks::lock_project`]).
    pub(crate) fn lock_project(
        &self,
        path: &std::path::Path,
    ) -> std::io::Result<crate::locks::FileLock> {
        crate::locks::lock_project(&self.lock_root(), path)
    }
    /// Where this kernel's local project locks live.
    pub fn lock_root(&self) -> PathBuf {
        self.config
            .lock_root
            .clone()
            .unwrap_or_else(crate::locks::user_lock_root)
    }
    pub(crate) fn config_journal_root(&self) -> Option<PathBuf> {
        self.config.journal_root.clone()
    }
    pub fn journal_dir(&self, id: &str) -> Option<PathBuf> {
        self.slots
            .get(id)?
            .journal
            .as_ref()
            .map(|j| j.dir().to_path_buf())
    }
    /// The journal base of an open project.
    pub fn base_hash(&self, id: &str) -> Option<&str> {
        self.slots.get(id).map(|s| s.base_hash.as_str())
    }

    /// Recovers `id`'s newest journal session (see [`journal::recover`]).
    pub fn recover(
        &self,
        id: &str,
        current_base: Option<&str>,
        base_document: Option<&Value>,
    ) -> Recovery {
        // Recovery must not read checkpoints while their writer is publishing
        // or pruning them, nor move a session still referenced by a queued job.
        if let Some(d) = &self.durability {
            d.wait_idle();
        }
        match self.project_dir(id) {
            Some(dir) => journal::recover(&dir, current_base, base_document),
            None => Recovery::Nothing,
        }
    }

    /// [`Kernel::recover`] with the base's history and workspace.
    pub fn recover_from(
        &self,
        id: &str,
        current_base: Option<&str>,
        base: Option<journal::Base>,
    ) -> Recovery {
        if let Some(d) = &self.durability {
            d.wait_idle();
        }
        match self.project_dir(id) {
            Some(dir) => journal::recover_from(&dir, current_base, base),
            None => Recovery::Nothing,
        }
    }

    /// Apply Memory.trim's shared budget. Background histories, oldest
    /// recently active first, surrender distant redo then undo head before
    /// the active history. Every project keeps its latest entry.
    pub fn set_history_budget(&mut self, max_entries: usize, max_bytes: usize) {
        self.history_max_entries = max_entries;
        self.history_max_bytes = max_bytes;
        if let Some(active) = self.history_order.last().cloned() {
            self.maintain_history(&active);
        }
    }

    /// The earliest moment a project's waiting history call reaches its
    /// limit, and that project.
    pub(crate) fn wait_deadline(&self) -> Option<(std::time::Instant, String)> {
        self.slots
            .iter()
            .filter_map(|(id, slot)| Some((slot.project.wait_deadline()?, id.clone())))
            .min()
    }

    /// Tests: the shared budget, not applied until the next call that
    /// maintains it (so a test chooses which call trims).
    #[cfg(any(test, feature = "fault-injection"))]
    pub(crate) fn set_history_budget_later(&mut self, max_entries: usize) {
        self.history_max_entries = max_entries;
    }

    fn maintain_history(&mut self, active: &str) {
        // A draft's steps never cost the person any of theirs.
        if self.slots[active].draft {
            return;
        }
        let projects = || self.slots.values().filter(|slot| !slot.draft);
        self.history_order
            .retain(|p| p != active && self.slots.contains_key(p));
        self.history_order.push(active.to_owned());
        // A lone imported history already enforces these limits itself.
        if projects().count() == 1
            && self.history_max_entries >= crate::history::MAX_ENTRIES
            && self.history_max_bytes >= crate::history::DEFAULT_MAX_BYTES
            && self.slots[active].project.store().pending_history().is_some()
        {
            return;
        }
        let (mut entries, mut bytes) = projects().fold((0, 0), |(n, b), s| {
            let stats = s.project.store().history().stats();
            (n + stats.entries, b + stats.bytes)
        });
        for id in &self.history_order {
            let Some(slot) = self.slots.get_mut(id) else {
                continue;
            };
            while entries > self.history_max_entries || bytes > self.history_max_bytes {
                let before = slot.project.store().history().stats();
                if !slot.project.store_mut().trim_history_one() {
                    break;
                }
                crate::fault_injection::hit(crate::fault_injection::Stage::InHistoryTrim);
                let after = slot.project.store().history().stats();
                entries -= before.entries - after.entries;
                bytes -= before.bytes - after.bytes;
                if !self.trimmed_projects.contains(id) {
                    self.trimmed_projects.push(id.clone());
                }
            }
            slot.project.collect_retired();
        }
    }

    /// Has the project find the originals its versions name that this
    /// profile keeps. What it may look for at all is the answer.
    fn hydrate_originals(
        config: &KernelConfig,
        profile: Option<&std::path::Path>,
        store: &mut DocumentStore,
    ) -> Result<Finds, KernelFailure> {
        let finds = Self::as_file(config, store)
            .map_or(Finds::All, |(files, path, id)| files.0.finds(path, id));
        if store
            .root()
            .is_some_and(|root| root.get(crate::media_versions::FIELD).is_some())
            && let Some(profile) = profile
        {
            let archive = crate::media_archive::Archive::open(profile)
                .map_err(|e| KernelFailure::Storage(e.to_string()))?;
            let found = store.hydrate_originals(&archive, &finds);
            Self::found(config, store, &found);
        }
        Ok(finds)
    }
    /// The project file `store` is of and its id, with whom to ask about it.
    fn as_file<'a>(
        config: &'a KernelConfig,
        store: &'a DocumentStore,
    ) -> Option<(&'a crate::project_files::SharedProjectFiles, &'a std::path::Path, &'a str)> {
        let id = store.root().and_then(|root| crate::model::str_of(root.get("id")?))?;
        Some((config.project_files.as_ref()?, store.path()?, id))
    }
    fn found(config: &KernelConfig, store: &DocumentStore, what: &[String]) {
        if !what.is_empty()
            && let Some((files, path, id)) = Self::as_file(config, store)
        {
            files.0.found(path, id, what);
        }
    }
    /// Runs one call on a project.
    pub fn handle(&mut self, id: &str, request: Request) -> Result<Handled, KernelFailure> {
        if let Call::AdmitMedia(admission) = &request.call {
            let profile = self
                .library
                .as_ref()
                .and_then(|writer| writer.store().dir().parent())
                .ok_or_else(|| {
                    KernelFailure::Storage(
                        "Media admission requires an attached native profile".into(),
                    )
                })?;
            let root = profile
                .canonicalize()
                .map_err(|e| KernelFailure::Storage(e.to_string()))?
                .join("media/retained");
            if admission.bindings.iter().any(|binding| {
                binding.original.root() != root
                    || binding
                        .previous
                        .as_ref()
                        .is_some_and(|prior| prior.root() != root)
            }) {
                return Err(KernelFailure::Storage(
                    "Original receipts belong to another native profile".into(),
                ));
            }
        }
        self.refuse_faulted(id)?;
        if let Call::TakeShared { file_project: Some(of), .. } | Call::TakeBranch { file_project: of, .. } =
            &request.call
            && self.file_project(id) != Some(of)
        {
            return Err(KernelFailure::Storage(
                "The project was saved as another file meanwhile".into(),
            ));
        }
        let brings = self.brings(id, &request);
        let slot = self
            .slots
            .get_mut(id)
            .ok_or_else(|| KernelFailure::NoProject(id.to_owned()))?;
        slot.project
            .store_mut()
            .set_project_runtime_state(&self.state, id, self.config.text.clone());
        slot.project.set_wait_limit(
            self.config
                .undo_wait_limit
                .unwrap_or(crate::tx::UNDO_WAIT_LIMIT),
        );
        let metadata_write = matches!(&request.call, Call::Memory(_) | Call::AdmitMedia(_));
        if metadata_write && (slot.journal.is_none() || self.durability.is_none()) {
            return Err(KernelFailure::Storage(
                "Project metadata requires durable journal admission".into(),
            ));
        }
        let workspace_write = matches!(
            request.call,
            Call::Workspace(WorkspaceCall::Mutate { .. } | WorkspaceCall::Replace { .. })
        );
        // What this project last saw of its workspace: only its own change
        // lands on the shared record, never over another project's.
        let workspace_base = workspace_write.then(|| slot.project.workspace().clone());
        let finds = matches!(
            request.call,
            Call::Restore { .. } | Call::TakeShared { .. } | Call::TakeBranch { .. } | Call::FindOriginals
        );
        let mut handled = slot.project.handle(request);
        if let Some(brings) = brings
            && handled.reply.as_ref().is_some_and(|ack| matches!(ack.reply, crate::Reply::Applied { .. }))
        {
            brings.told();
        }
        // What it brought back or pulled may name originals nothing here did.
        if finds {
            let profile = (self.library.as_ref()).and_then(|x| x.store().dir().parent());
            // The edit stands either way; one not found shows as missing.
            let _ = Self::hydrate_originals(&self.config, profile, slot.project.store_mut());
        }
        if let (Some(journal), Some(durability)) = (&mut slot.journal, &self.durability) {
            let taps = slot.project.store_mut().take_tap();
            let taps = settle_preview(&slot.project, &mut slot.preview, taps, workspace_write || metadata_write);
            let project = &slot.project;
            let workspace = workspace_write.then(|| project.workspace().clone());
            let result = journal.append(durability, &taps, workspace.as_ref(), || {
                let store = project.store();
                CheckpointState {
                    revision: store.revision(),
                    document: store.current().clone(),
                    history: store.history().snapshot(),
                    workspace: project.workspace().clone(),
                }
            });
            let result = result.and_then(|()| {
                if metadata_write {
                    journal.sync_now().and_then(|()| durability.barrier())
                } else {
                    Ok(())
                }
            });
            if let Err(e) = result {
                // Never silent: the edit is applied but not yet durable.
                let notice = Notice::NotDurable {
                    message: e.to_string(),
                };
                if let Some(ack) = &mut handled.reply
                    && ack.notice.is_none()
                {
                    ack.notice = Some(notice.clone());
                }
                slot.project.push_notice(notice);
            }
        }
        if workspace_write {
            let ws = self.project(id).unwrap().workspace().clone();
            // A workspace another window deleted is not filed (or made the
            // last activated one) again; its window moves to the fallback.
            if let Some(ws_id) = ws.get("id").and_then(Value::as_str)
                && !crate::state::trashed(&self.state.settings, ws_id)
            {
                let tx = crate::state::StateTransaction {
                    expected_revision: None,
                    ops: vec![
                        crate::state::StateOp::Workspace {
                            record: ws.clone(),
                            base: workspace_base,
                        },
                        crate::state::StateOp::Setting {
                            key: "workspace".into(),
                            value: Some(Value::from(ws_id)),
                        },
                    ],
                };
                if let Err(e) = self.state_transaction(tx) {
                    let notice = Notice::NotDurable {
                        message: e.to_string(),
                    };
                    if let Some(ack) = &mut handled.reply {
                        ack.notice = Some(notice.clone());
                    }
                    self.project_mut(id).unwrap().push_notice(notice);
                }
            }
        }
        self.project_mut(id).unwrap().retain_final_acks(&handled);
        self.maintain_history(id);
        Ok(handled)
    }

    /// Journals the save point of a save about to publish `document` at
    /// `revision` with the project's current undo history
    /// ([`Journal::mark_save`]), so recovery replays onto the file whether
    /// or not the save lands. The barrier a save passes before it may
    /// replace anything: when the save point cannot be made durable, the
    /// save must not publish (a published file the journal cannot replay
    /// onto would strand the edits after it).
    pub(crate) fn mark_save_point(
        &mut self,
        id: &str,
        document: &std::sync::Arc<Document>,
        revision: u64,
    ) -> Result<(), KernelFailure> {
        let (Some(slot), Some(durability)) = (self.slots.get_mut(id), &self.durability) else {
            return Ok(());
        };
        let Some(journal) = &mut slot.journal else {
            return Ok(());
        };
        let taps = slot.project.store_mut().take_tap();
        journal_waiting(&slot.project, &mut slot.preview, taps, journal, durability)
            .map_err(|e| KernelFailure::Storage(e.to_string()))?;
        let project = &slot.project;
        let store = project.store();
        let current = store.current();
        // Reuse the worker's proof only for the exact state it examined.
        let proof = self
            .save_prelude
            .as_ref()
            .filter(|prelude| prelude.project == id)
            .and_then(|prelude| prelude.proof.as_ref())
            .filter(|proof| proof.matches(store));
        let (hash, history, rekeyed) = match proof {
            Some(proof) => (proof.hash.clone(), proof.history.clone(), proof.rekeyed),
            None => {
                let reopened = if std::sync::Arc::ptr_eq(document, current) {
                    model::reopened_hash(current)
                } else {
                    model::hash_reopened_stripped(document)
                };
                let actual = current.canonical_hash().unwrap_or_default();
                let rekeyed = reopened.as_ref().is_some_and(|hash| hash != &actual);
                (
                    reopened.unwrap_or(actual),
                    store.history().identity(),
                    rekeyed,
                )
            }
        };
        let state = || {
            let store = project.store();
            CheckpointState {
                revision: store.revision(),
                document: store.current().clone(),
                history: store.history().snapshot(),
                workspace: project.workspace().clone(),
            }
        };
        // A reopen of the file names keys stored without ids by place; once
        // this session moved some, its ids differ, and recovery must replay
        // from a checkpoint holding this session's ids, durable before the
        // save can publish, never from the save point onto that reopen.
        if rekeyed {
            journal.checkpoint_now(durability, state()).map_err(|e| {
                KernelFailure::Storage(format!(
                    "Not saved: the recovery journal could not record the save ({e}). \
                     The file was not changed; your work is still open."
                ))
            })?;
        }
        journal
            .mark_save(durability, &hash, &history, revision, state)
            .map_err(|e| {
                KernelFailure::Storage(format!(
                    "Not saved: the recovery journal could not record the save ({e}). \
                     The file was not changed; your work is still open."
                ))
            })
    }

    /// The save whose save point was journalled last published: the journal
    /// lists it as an ancestor from now on ([`Journal::published`]).
    pub(crate) fn save_published(&mut self, id: &str) {
        if let Some(journal) = self.slots.get_mut(id).and_then(|s| s.journal.as_mut()) {
            journal.published();
        }
    }

    /// A handle that makes every journal durable from any thread.
    pub fn journal_sync(&self) -> Option<journal::JournalSync> {
        self.durability.as_ref().map(Durability::syncer)
    }

    pub(crate) fn rebase_journal(&mut self, id: &str) -> Result<(), KernelFailure> {
        let dir = self.project_dir(id);
        // The save is durable where this project's next open reads it (its
        // file, or the slot it opened from): the new session can start from
        // that base and checkpoint at its first change. A save to a copy the
        // next open does not read (the project opens as a copy each time)
        // is not that base: checkpoint now, continuing from the session
        // before it until the checkpoint lands (PM-360).
        let mut base_is_read_back = self.sessions.get(id).is_none_or(|s| match &s.destination {
            crate::session::Destination::Library(slot) => *slot == s.journal_id,
            _ => true,
        });
        let library_hash = if let Some(crate::session::Session {
            destination: crate::session::Destination::Library(slot),
            ..
        }) = self.sessions.get(id)
        {
            let p = self
                .library
                .as_ref()
                .ok_or_else(|| KernelFailure::Storage("No library".into()))?
                .store()
                .load(slot)
                .map_err(|e| KernelFailure::Storage(e.to_string()))?
                .ok_or_else(|| KernelFailure::Storage("Saved slot is missing".into()))?;
            Some(base_hash_of(&p.project))
        } else {
            None
        };
        let slot = self
            .slots
            .get_mut(id)
            .ok_or_else(|| KernelFailure::NoProject(id.into()))?;
        // The document's own hash: computed once per state and kept (the
        // save point asked for it already), never recomputed here.
        let current = slot.project.store().current();
        // Keys stored without ids are named by place when the base is read
        // back; once a session moved some, its names differ from that read,
        // so it continues from a checkpoint as for a base it does not read.
        let reopened = model::reopened_hash(current);
        if let Some(reopened) = &reopened
            && Some(reopened) != current.canonical_hash().as_ref()
        {
            base_is_read_back = false;
        }
        let hash = library_hash.unwrap_or_else(|| {
            reopened.unwrap_or_else(|| current.canonical_hash().unwrap_or_default())
        });
        if let (Some(d), Some(dir)) = (&self.durability, dir) {
            let taps = slot.project.store_mut().take_tap();
            if let Some(j) = &mut slot.journal {
                journal_waiting(&slot.project, &mut slot.preview, taps, j, d)
                    .and_then(|()| j.sync_now())
                    .map_err(|e| KernelFailure::Journal(e.to_string()))?;
            }
            let store = slot.project.store();
            let state = CheckpointState {
                revision: store.revision(),
                document: store.current().clone(),
                history: store.history().snapshot(),
                workspace: slot.project.workspace().clone(),
            };
            // All old sessions are kept until the new checkpoint is durable.
            let mut old = journal::sessions(&dir);
            if let Some(j) = &slot.journal
                && !old.contains(&j.dir().to_path_buf())
            {
                old.push(j.dir().to_path_buf());
            }
            // Called after the save is durable: the base holds this state.
            let j = Journal::create(
                d,
                &dir,
                id,
                &hash,
                state,
                old,
                base_is_read_back,
                Vec::new(),
            )
            .map_err(|e| KernelFailure::Journal(e.to_string()))?;
            slot.journal = Some(j);
            slot.preview = None;
        }
        slot.base_hash = hash;
        Ok(())
    }
    pub fn state(&self) -> &crate::state::StateSnapshot {
        &self.state
    }
    pub fn state_transaction(
        &mut self,
        tx: crate::state::StateTransaction,
    ) -> Result<crate::state::StateAck, KernelFailure> {
        for op in &tx.ops {
            match op {
                crate::state::StateOp::Setting { key, .. }
                    if self.library.is_some() && crate::agent_storage::legacy_key(key) =>
                {
                    return Err(KernelFailure::Storage(
                        "Use the profile Agent store for Agent history".into(),
                    ));
                }
                crate::state::StateOp::Ui { project, .. }
                | crate::state::StateOp::UiMerge { project, .. }
                | crate::state::StateOp::UiDocument { project, .. } => {
                    let slot = self
                        .slots
                        .get(project)
                        .ok_or_else(|| KernelFailure::NoProject(project.clone()))?;
                    if let crate::state::StateOp::UiDocument { document, .. } = op
                        && *document != slot.project.store().doc_id()
                    {
                        return Err(KernelFailure::Storage(
                            "The document was closed or replaced; UI state was not changed".into(),
                        ));
                    }
                }
                _ => {}
            }
        }
        let (next, changes) = self.state.stage(tx).map_err(KernelFailure::Storage)?;
        let mut writes: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                crate::state::StateChange::Setting { key, value } => {
                    // Settings › Privacy turned off: sharing stops before the
                    // write, whatever becomes of it.
                    if key == SHARE_USAGE && !share_usage(value.as_ref()) {
                        pm_telemetry::set_sharing(false);
                    }
                    Some((key.clone(), value.clone()))
                }
                _ => None,
            })
            .collect();
        writes.extend(next.durable_extensions_since(&self.state));
        let reports = writes.clone();
        if let Some(writer) = &self.library {
            writer
                .write_settings(writes)
                .map_err(|e| KernelFailure::Storage(e.to_string()))?;
        } else {
            crate::persistence::validate_values(&writes)
                .map_err(|e| KernelFailure::Storage(e.to_string()))?;
        }
        // Saved: sharing turns on only now, and changes are reported.
        for (key, value) in &reports {
            report_setting(key, value.as_ref());
        }
        self.state = next;
        Ok(crate::state::StateAck {
            revision: self.state.revision,
            changes,
        })
    }

    /// Preserve rejected work after finishing every writer that uses its path.
    pub(crate) fn archive_journal(&mut self, id: &str) -> Result<(), KernelFailure> {
        self.flush_project(id)?;
        let journal = self
            .slots
            .get_mut(id)
            .unwrap()
            .journal
            .as_mut()
            .ok_or_else(|| {
                KernelFailure::Journal(
                    "DiscardClose requires a journal to preserve rejected work".into(),
                )
            })?;
        journal
            .archive()
            .map_err(|e| KernelFailure::Journal(e.to_string()))
    }

    /// Finish checkpoint work and fsync all segments before releasing a session.
    pub fn flush_project(&self, id: &str) -> Result<(), KernelFailure> {
        let slot = self
            .slots
            .get(id)
            .ok_or_else(|| KernelFailure::NoProject(id.into()))?;
        if let Some(journal) = &slot.journal {
            journal
                .sync_now()
                .map_err(|e| KernelFailure::Journal(e.to_string()))?;
        }
        if let Some(d) = &self.durability {
            d.barrier()
                .map_err(|e| KernelFailure::Journal(e.to_string()))?;
        }
        Ok(())
    }
    /// The barrier a project's close needs before its journal is retired:
    /// that project's journal synced, the library flushed, and the queued
    /// durability work (checkpoints, journal syncs) done.
    pub fn close_barrier(&self, id: &str) -> Result<(), KernelFailure> {
        self.flush_project(id)?;
        if let Some(writer) = &self.library {
            writer
                .flush()
                .map_err(|e| KernelFailure::Storage(e.to_string()))?;
        }
        Ok(())
    }
    pub fn durability_barrier(&self) -> Result<(), KernelFailure> {
        for id in self.projects() {
            self.flush_project(id)?;
        }
        if let Some(writer) = &self.library {
            writer
                .flush()
                .map_err(|e| KernelFailure::Storage(e.to_string()))?;
        }
        if let Some(d) = &self.durability {
            d.barrier()
                .map_err(|e| KernelFailure::Journal(e.to_string()))?;
        }
        Ok(())
    }

    /// Best-effort flush for Drop; callers certifying shutdown use durability_barrier.
    pub fn sync_all(&self) {
        if let Some(writer) = &self.library {
            let _ = writer.flush();
        }
        for slot in self.slots.values() {
            if let Some(j) = &slot.journal {
                let _ = j.sync_now();
            }
        }
        if let Some(d) = &self.durability {
            d.wait_idle();
        }
    }
}

/// The canonical hash the journal uses for a project value (stored or
/// canonical form): pass it as `current_base` to [`Kernel::recover`].
pub fn base_hash_of(project: &Value) -> String {
    pm_model::hash::canonical_hash(&model::to_canonical(project.clone()))
}

/// `settings_changed` for the allowlisted settings, with their new value.
/// Settings › Privacy › Share Anonymous Usage and Crash Reports.
pub(crate) const SHARE_USAGE: &str = "shareUsageData";

/// Whether Settings' value shares: never set (absent from a store that
/// loaded) is Settings' default, on; anything but a boolean is off.
pub(crate) fn share_usage(value: Option<&Value>) -> bool {
    match value {
        None => true,
        Some(value) => value.as_bool() == Some(true),
    }
}

fn report_setting(key: &str, value: Option<&Value>) {
    use pm_telemetry::SettingsChanged;
    if key == SHARE_USAGE {
        pm_telemetry::set_sharing(share_usage(value));
        return;
    }
    if !pm_telemetry::enabled() {
        return;
    }
    let change = match (key, value.and_then(Value::as_str)) {
        ("themeMode", Some("system")) => SettingsChanged::Theme("system"),
        ("themeMode", Some("light")) => SettingsChanged::Theme("light"),
        ("themeMode", Some("dark")) => SettingsChanged::Theme("dark"),
        ("openProjectsIn", Some("tabs")) => SettingsChanged::ProjectWindows("tabs"),
        ("openProjectsIn", Some("windows")) => SettingsChanged::ProjectWindows("windows"),
        _ => return,
    };
    pm_telemetry::capture(pm_telemetry::Event::SettingsChanged(change));
}

#[cfg(test)]
mod share_usage_tests {
    use pm_model::json::Value;

    /// Sol P0 (w99 review): the sharing choice is Settings' own value; only a
    /// key never set reads as Settings' default.
    #[test]
    fn share_usage_setting_decides_consent() {
        assert!(super::share_usage(None));
        assert!(super::share_usage(Some(&Value::Bool(true))));
        assert!(!super::share_usage(Some(&Value::Bool(false))));
        assert!(!super::share_usage(Some(&pm_model::json::parse("\"yes\"").unwrap())));
        assert!(!super::share_usage(Some(&pm_model::json::parse("1").unwrap())));
    }
}
