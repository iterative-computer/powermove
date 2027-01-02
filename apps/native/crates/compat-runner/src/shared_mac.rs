//! What sharing asks of the app for one open project
//! ([`pm_cloud_client::shared::Mac`]): its document and file through the
//! kernel, its extensions' folders through their one writer. What only a
//! window knows is a [`Window`].
use crate::{
    ext_write,
    workspace_line::{self, Pulled},
};
use pm_cloud_client::{
    Cloud, Failed, Moved, Reply as Answer, Request as Asked, Transport,
    person::{Key, Keys, NoKey, Person},
    shared::{Account, Cross, Loaded, Mac, Open, Put, Shared, Take, Taken, Uses},
    transfer::Transfer,
};
use pm_ext_history::{Author, History, ObjectId};
use pm_kernel::{
    Caller, KernelError, KernelHandle, Reply, Request, Snapshot,
    actor::Published,
    project_fonts::RestoredFonts,
    project_io::canonical_with_vectors,
    session::{SessionDestination, SessionHandle, ShellReply},
};
use pm_mcp::extension_lock::ExtensionLock;
use pm_model::{Document, NodeKind, Value, json::parse_bytes};
use pm_project_history::{BranchId, Keeper, ProjectHistory, Restore, SavedFile};
use pm_text::project_fonts::FontsLock;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// How long a drag or an open edit may keep a pull waiting before it is said
/// that the project keeps changing.
const EDIT: Duration = Duration::from_secs(20);
/// How long a save's version may take.
const VERSION: Duration = Duration::from_secs(60);

type Said<T> = Result<T, String>;

/// What is known only where the project is open.
pub trait Window: Send + Sync {
    /// The extensions the project uses, given the list of its newest version.
    fn extensions(
        &self,
        project: &Snapshot,
        before: &serde_json::Value,
    ) -> Said<ExtensionLock>;
    /// The fonts its text is set in; `None` when they can't be asked for.
    fn fonts(&self, project: u64, document: &Document) -> Option<FontsLock>;
    /// Extension folders, or which of them projects load, changed.
    fn extensions_changed(&self);
    /// [`Mac::small_copy`].
    fn small_copy(&self, source: &Path, going: &dyn Fn(f64) -> bool) -> Said<Option<PathBuf>>;
    /// [`Mac::take_small`].
    fn take_small(&self, copies: Vec<(String, PathBuf)>);
    /// Files the project names are on this Mac since.
    fn files_arrived(&self);
    /// Why the project couldn't be saved, for the person: `detail` is what
    /// the kernel says of it.
    fn unsaved(&self, detail: String) -> String {
        detail
    }
}

pub struct OpenProject {
    pub kernel: KernelHandle,
    pub session: SessionHandle,
    pub profile: PathBuf,
    /// Its id in the history ([`pm_kernel::Kernel::file_project`]).
    pub project: String,
    pub keeper: Arc<Keeper>,
    pub window: Arc<dyn Window>,
}
impl OpenProject {
    /// What is open, while it is still this project: one saved as another
    /// file is that one from then on, and none of this one's business.
    fn published(&self) -> Said<Arc<Published>> {
        let published = self.kernel.published(&self.session.project);
        let published = published.ok_or("The project was closed.")?;
        if published.file_project.as_ref() != Some(&self.project) {
            return Err("The project was saved as another file meanwhile.".into());
        }
        Ok(published)
    }
    fn history(&self) -> Said<ProjectHistory> {
        ProjectHistory::open(&self.profile, &self.project).map_err(|e| e.to_string())
    }
    /// The file as the last save left it.
    fn file(&self) -> Said<SavedFile> {
        let published = self.published()?;
        let meta = published.session.as_ref().map(|session| session.metadata.clone());
        let hash = meta.as_ref().and_then(|m| m.get("file")?.get("savedHash")?.as_str());
        let (Some(path), Some(sha256)) = (published.path.clone(), hash) else {
            return Err("Save the project as a file first.".into());
        };
        let stat = std::fs::metadata(&path).map_err(|_| "The project’s file is gone.")?;
        Ok(SavedFile {
            path,
            sha256: sha256.to_owned(),
            device: stat.dev(),
            inode: stat.ino(),
        })
    }
    /// Has the kernel do `call`, once no edit is open. False when the project
    /// isn't at `at` any more.
    fn change(&self, at: (u64, u64), call: pm_kernel::Call) -> Said<bool> {
        let since = Instant::now();
        // In between two edits, never in one.
        loop {
            let published = self.published()?;
            if (published.snapshot.doc_id, published.revision()) != at {
                return Ok(false);
            }
            if published.entry.is_none() {
                break;
            }
            if since.elapsed() > EDIT {
                return Err("The project is being edited. Try again in a moment.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let request = Request::new(Caller::native(), call);
        let done = self.kernel.call_blocking(&self.session.project, request);
        match done.map_err(|e| e.to_string())?.reply {
            Reply::Applied { .. } => Ok(true),
            // Something was edited first.
            Reply::Throw(KernelError::Guard(_)) => Ok(false),
            Reply::Throw(error) => Err(error.to_string()),
            _ => Err("The project can’t be changed now.".into()),
        }
    }
    fn written(&self) -> Said<()> {
        self.published()?;
        let closed = || "The project was closed.".to_owned();
        let save = self.kernel.prepare_save(self.session.clone(), None);
        let failed = |e: pm_kernel::KernelFailure| self.window.unsaved(e.to_string());
        let mut save = save.wait().ok_or_else(closed)?.map_err(failed)?;
        if self.history()?.sidecar().is_ok_and(|kept| kept.cloud_project.is_some()) {
            save.shared_in(pm_environment::CLOUD);
        }
        let saved = self.kernel.finish_save(save.run());
        match saved.wait().ok_or_else(closed)?.map_err(failed)? {
            ShellReply::Saved {
                recovery_copy: None,
                ..
            } => Ok(()),
            _ => Err("The project couldn’t be saved.".into()),
        }
    }
    /// Waits until the last save is a version: what goes to the others.
    fn versioned(&self) -> Said<()> {
        match self.keeper.versioned(&self.project, VERSION) {
            Ok(true) | Err(pm_project_history::Error::Arriving) => Ok(()),
            Ok(false) => {
                Err("The project’s history isn’t up to date yet. Try again in a moment.".into())
            }
            Err(pm_project_history::Error::Storage) => Err(
                "Your last save couldn’t be written to the project’s history, so it can’t be shared yet. Check that your Mac has free space, then try again.".into(),
            ),
            Err(why) => Err(why.to_string()),
        }
    }
}
fn set_in(fonts: &FontsLock) -> Option<RestoredFonts> {
    let lock = parse_bytes(fonts.to_value().to_string().as_bytes()).ok()?;
    Some(RestoredFonts { lock, files: Default::default() })
}
impl Mac for OpenProject {
    fn open(&self) -> Said<Open> {
        let published = self.published()?;
        let snapshot = &published.snapshot;
        let project = snapshot.root().ok_or("The project is empty.")?.to_value();
        Ok(Open {
            project,
            at: (snapshot.doc_id, snapshot.revision),
            arriving: published.arriving,
        })
    }
    fn says(&self) -> Said<Open> {
        let published = self.published()?;
        let snapshot = &published.snapshot;
        let root = snapshot.root().ok_or("The project is empty.")?;
        let NodeKind::Object(members) = root.kind() else { return self.open() };
        let short = members.iter().filter(|(_, of)| !matches!(of.kind(), NodeKind::Object(_) | NodeKind::Array(_)));
        Ok(Open {
            project: Value::Object(short.map(|(name, of)| (name.clone(), of.to_value())).collect()),
            at: (snapshot.doc_id, snapshot.revision),
            arriving: published.arriving,
        })
    }
    fn pulled(&self) -> Said<Option<ObjectId>> {
        Ok(pm_project_history::undone::pulled_in(&self.published()?.snapshot))
    }
    fn cloud(&self) -> Option<String> {
        self.published().ok()?.cloud.clone()
    }
    fn replace(
        &self,
        project: Value,
        fonts: &FontsLock,
        label: &str,
        at: (u64, u64),
    ) -> Said<bool> {
        self.change(at, pm_kernel::Call::TakeShared {
            file_project: Some(self.project.clone()),
            project: canonical_with_vectors(project),
            label: label.to_owned(),
            fonts: set_in(fonts),
            expected_revision: at.1,
            expected_document: at.0,
        })
    }
    fn cross(&self, cross: Cross<'_>) -> Said<bool> {
        let side = |(branch, version): (BranchId, ObjectId)| pm_kernel::BranchAt {
            branch: branch.to_string(),
            version: version.to_string(),
        };
        self.change(cross.at, pm_kernel::Call::TakeBranch {
            file_project: self.project.clone(),
            project: canonical_with_vectors(cross.project),
            fonts: set_in(cross.fonts),
            crossing: pm_kernel::Crossing { from: side(cross.from), to: side(cross.to) },
            merged: cross.merged.map(|(project, fonts, label)| pm_kernel::Merged {
                project: canonical_with_vectors(project),
                fonts: set_in(fonts),
                label: label.to_owned(),
            }),
            expected_revision: cross.at.1,
            expected_document: cross.at.0,
        })
    }
    fn restore(&self, restore: Restore, at: (u64, u64)) -> Said<bool> {
        self.change(at, restore.call(at.1, at.0))
    }
    fn save(&self) -> Said<SavedFile> {
        let published = self.published()?;
        let destination = published.session.as_ref().map(|session| &session.destination);
        if !matches!(destination, Some(SessionDestination::File(_))) {
            return Err("Save the project as a file first.".into());
        }
        if published.needs_save {
            self.written()?;
        }
        // The pull being finished makes this save's version itself.
        if !self.history()?.pull_waiting() {
            self.versioned()?;
        }
        self.file()
    }
    fn write(&self) -> Said<()> {
        self.written()
    }
    fn save_again(&self) -> Said<()> {
        self.keeper.again(&self.project).map_err(|e| e.to_string())?;
        self.versioned()
    }
    fn uses(&self, before: &serde_json::Value) -> Said<Uses> {
        let lock = self.window.extensions(&self.published()?.snapshot, before)?;
        let loaded = (lock.entries.into_iter())
            .map(|entry| Loaded {
                cloud_id: entry.cloud_id,
                id: entry.id,
                folder: entry.folder,
                key: entry.key,
                tree: entry.tree,
            })
            .collect();
        Ok(Uses {
            lock: lock.json,
            loaded,
            missing: lock.missing,
            ..Uses::default()
        })
    }
    fn fonts(&self) -> Said<Option<FontsLock>> {
        let snapshot = &self.published()?.snapshot;
        Ok(self.window.fonts(snapshot.doc_id, &snapshot.document))
    }
    fn take(&self, wanted: &Take<'_>) -> Said<Taken> {
        take(&self.profile, wanted)
    }
    fn put(&self, wanted: &Put<'_>) -> Said<()> {
        put(&self.profile, wanted)
    }
    fn extensions_changed(&self) {
        self.window.extensions_changed();
    }
    fn small_copy(&self, source: &Path, going: &dyn Fn(f64) -> bool) -> Said<Option<PathBuf>> {
        self.window.small_copy(source, going)
    }
    fn take_small(&self, copies: Vec<(String, PathBuf)>) {
        self.window.take_small(copies);
    }
    fn files_arrived(&self) -> Said<()> {
        let request = Request::new(Caller::native(), pm_kernel::Call::FindOriginals);
        let found = self.kernel.call_blocking(&self.session.project, request);
        found.map_err(|e| e.to_string())?;
        self.window.files_arrived();
        Ok(())
    }
}

/// Takes what is new on a line into an extension's folder, through the app's
/// one writer.
pub(crate) fn take(profile: &Path, take: &Take<'_>) -> Said<Taken> {
    let history = History::new(profile);
    let held = ext_write::hold(&history).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(take.root).map_err(|e| ext_write::unchanged(e).to_string())?;
    let pull = workspace_line::Pull {
        root: take.root,
        id: take.id,
        key: take.key,
        workspace: take.line,
        undone: take.undone,
        choices: take.choices,
        by: take.by,
        message: take.message,
    };
    Ok(match workspace_line::pull(&history, &held, &pull).map_err(|e| e.to_string())? {
        Pulled::Nothing => Taken::Nothing,
        Pulled::Clashed(clashes) => Taken::Clashed(clashes),
        Pulled::Taken(_) => Taken::Taken,
    })
}

/// Puts a version of a project's own copy in its folder, or takes that away,
/// through the same writer.
fn put(profile: &Path, put: &Put<'_>) -> Said<()> {
    let Put { root, id, key, tree, with, message } = *put;
    let (history, folder, app) = (History::new(profile), root.join(id), Author::app());
    let held = ext_write::hold(&history).map_err(|e| e.to_string())?;
    if folder.is_dir() {
        let edited = history.record(key, &folder, &Author::person(None), pm_ext_history::EDITED);
        edited.map_err(|e| e.to_string())?;
    }
    let done = if let Some(tree) = tree {
        std::fs::create_dir_all(root).map_err(|e| ext_write::unchanged(e).to_string())?;
        let from = history.head(key).map_err(|e| e.to_string())?.map(|head| head.id);
        let parents: Vec<_> = from.into_iter().chain(with).collect();
        let version = history.commit_aside(key, &folder, tree, &parents, &app, message).map_err(|e| e.to_string())?;
        workspace_line::Put { root, id, key, from, version, tree, parents: &parents, message }.write(&history, &held)
    } else {
        let version = ext_write::Version::Folder { who: ext_write::Who::App, message: message.into(), always: false };
        let after = ext_write::After { key: key.into(), version: Some(version), ..Default::default() };
        ext_write::stage(&history, &held, root, id, ext_write::Commit::Swap, None, Some(after))
            .map_err(ext_write::unchanged)
            .and_then(|write| write.complete(&held, |_| Ok(())))
    };
    done.map(drop).map_err(|e| e.to_string())
}

/// Who asked for what is done to a shared project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    /// Someone at this Mac, who can be asked to sign.
    Person,
    Agent,
}
/// Does `work` on a thread with as much stack as the main one, and waits for
/// it. Sharing goes deep, into histories, merges and encoders, and may be
/// asked for on a dispatch worker, which has half a megabyte.
pub fn roomy<T: Send>(work: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().name("pm-sharing".into()).stack_size(8 << 20);
        let done = thread.spawn_scoped(scope, work)?.join();
        Ok(done.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}
pub(crate) fn no_thread(error: std::io::Error) -> pm_cloud_client::Error {
    pm_cloud_client::Error::Here(error.to_string())
}
/// An open project, and the account it is shared with.
pub struct Here {
    pub cloud: Cloud,
    pub account: Account,
    pub keys: Keys,
    /// The branch it is asked on ([`Shared::on`]).
    pub on: Option<BranchId>,
    pub mac: OpenProject,
    pub transfer: Transfer,
}
/// Nobody signed in: every call is answered so.
struct SignedOut;
impl Transport for SignedOut {
    fn send(&self, _: Asked, _: &mut dyn FnMut(Moved) -> bool) -> Result<Answer, Failed> {
        Err(Failed::SignedOut)
    }
}
impl Key for SignedOut {
    fn public(&self) -> Result<[u8; 65], NoKey> {
        Err(NoKey::Unavailable)
    }
    fn exists(&self) -> bool {
        false
    }
    fn sign(&self, _: &[u8], _: &str) -> Result<[u8; 64], NoKey> {
        Err(NoKey::Unavailable)
    }
}
impl Here {
    /// `mac` with nobody signed in: its branches and versions work alike.
    /// There is no [`By::Person`] to ask then.
    pub fn alone(mac: OpenProject) -> Self {
        let key = Arc::new(SignedOut);
        Self {
            cloud: Cloud::new(Arc::new(SignedOut)),
            account: Account { id: String::new(), name: String::new() },
            keys: Keys { person: key.clone(), sync: key },
            on: None,
            mac,
            transfer: Transfer::default(),
        }
    }
    /// Blocks as long as `work` does, on a thread of its own: never on the
    /// main thread.
    pub fn shared<T: Send>(
        &self,
        by: By,
        work: impl FnOnce(&Shared<'_>) -> pm_cloud_client::Result<T> + Send,
    ) -> pm_cloud_client::Result<T> {
        roomy(|| {
            let person = Person {
                cloud: &self.cloud,
                account: &self.account.id,
                keys: &self.keys,
            };
            work(&Shared {
                cloud: &self.cloud,
                profile: &self.mac.profile,
                account: &self.account,
                person: (by == By::Person).then_some(person),
                history: ProjectHistory::open(&self.mac.profile, &self.mac.project)?.remembering(),
                on: self.on.clone(),
                mac: &self.mac,
                transfer: &self.transfer,
            })
        })
        .map_err(no_thread)?
    }
}
