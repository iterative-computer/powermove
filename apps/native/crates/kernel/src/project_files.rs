//! What the kernel tells whoever keeps the history of project files
//! (`pm-project-history`, connected by the app): each project file opened to
//! be edited, and each one a save wrote. The kernel asks which project a file
//! is, since a copy made in Finder carries the original's id, and writes the
//! answer into the file at its next save.
//!
//! A host that keeps none leaves [`crate::KernelConfig::project_files`] empty
//! and ids stay as files have them.
use crate::commands::Origin;
use crate::library::LibraryStore;
use crate::project_io::FileVersion;
use crate::session::Destination;
use crate::{Kernel, KernelFailure, TransactionError};
use pm_model::{Document, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Keeps the history of project files. Called on the kernel's thread, so
/// both answer at once and leave any reading of the file to a worker.
pub trait ProjectFiles: Send + Sync {
    /// The library was opened, and none of its projects yet.
    fn attached(&self, _library: &LibraryStore) {}
    /// The project the file at `path`, whose contents say `id`, is:
    /// another one when it is a copy.
    fn identify(&self, path: &Path, id: &str) -> String;
    /// Whether `file` is only the place for the shared project `project`,
    /// which isn't here yet. It takes no edits and no saves until
    /// [`crate::Call::TakeShared`] brings it.
    fn arriving(&self, _project: &str, _file: &FileVersion) -> bool {
        false
    }
    /// Which of this Mac's files that project may be given because its
    /// records name them.
    fn finds(&self, _path: &Path, _id: &str) -> Finds {
        Finds::default()
    }
    /// That project got these because it names them: originals by SHA-256,
    /// or an asset the library had bytes for by its id. Nobody put them in it.
    fn found(&self, _path: &Path, _id: &str, _what: &[String]) {}
    /// The person, or an agent for them, put `sources` in `project`.
    fn brought(&self, _project: &str, _sources: &Sources) {}
    /// `sources` were copied out of project `from` into `to`.
    fn copied(&self, _from: &str, _to: &str, _sources: &Sources) {}
    /// A project that saves to a new file is a new project: its id.
    fn new_id(&self) -> String;
    /// `from` was saved to another file, as the project `to`. Called before
    /// that file is [seen](Self::seen).
    fn saved_as(&self, _from: &str, _to: &str) {}
    /// The `extensions.lock` of an open project, asked by its save on that
    /// one's thread before anything is written. `None` when nobody can say.
    /// `project`: the one it was open as, which a Save As leaves for another.
    fn extensions(&self, _project: &str, _doc_id: u64, _document: &Document) -> Option<Value> {
        None
    }
    /// A project file as it is now.
    fn seen(&self, file: ProjectFileSeen);
}

/// What a save found its project uses, each as the project's history names it
/// in the file of that name. The project file doesn't: it names fonts only
/// beside those it carries. `None` when nobody could say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Locks {
    /// `extensions.lock`.
    pub extensions: Option<Value>,
    /// `fonts.lock`: every font, Apple's too.
    pub fonts: Option<Value>,
}

/// Whom a save asks for the extensions of its project.
#[derive(Clone, Debug)]
pub struct ExtensionsOf {
    files: SharedProjectFiles,
    project: String,
    doc_id: u64,
}
impl ExtensionsOf {
    pub(crate) fn now(&self, document: &Document) -> Option<Value> {
        self.files.0.extensions(&self.project, self.doc_id, document)
    }
}

/// The records of a shared project are other people's too, and naming a file
/// mustn't be a way to be given it, to have the next push send it to them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Finds {
    /// Whatever they name, by any of its names.
    #[default]
    All,
    /// Only originals, by their SHA-256, that are on this Mac, except these.
    OriginalsBut(BTreeSet<String>),
}

/// Files as a project names them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    /// Those it links to, as it says where they are.
    pub links: Vec<PathBuf>,
    /// Originals, by SHA-256.
    pub originals: Vec<String>,
    /// Those of `originals` that say where a sequence's frames are.
    pub sequences: Vec<String>,
}
impl Sources {
    pub fn link(path: &Path) -> Self {
        Self { links: vec![path.to_owned()], ..Self::default() }
    }
    /// What an import binds in the project it makes.
    fn admitted(admission: &crate::MediaAdmission) -> Self {
        let mut out = Self::default();
        let assets = admission.project.get("assets");
        for binding in &admission.bindings {
            let original = &binding.original;
            out.originals.push(original.hash().to_owned());
            if original.mime() == pm_model::shared_tree::SEQUENCE_MIME {
                out.sequences.push(original.hash().to_owned());
            }
            let asset = assets.and_then(|assets| assets.get(&binding.asset));
            let link = asset.and_then(|asset| asset.get("sourcePath")?.as_str());
            out.links.extend(link.map(PathBuf::from));
        }
        out
    }
}

/// A project file that was opened or saved.
#[derive(Clone, Debug)]
pub struct ProjectFileSeen {
    /// The project it is.
    pub project: String,
    /// What the file itself says it is, when that is another project.
    pub copy_of: Option<String>,
    /// The file. Its bytes can be read through [`FileVersion::reader`] even
    /// after a later save replaced it.
    pub version: Arc<FileVersion>,
    pub why: Seen,
    /// Neither for an open.
    pub locks: Locks,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Opened. `ours`: this library's last save of it wrote these bytes.
    Opened { ours: bool },
    /// Saved. `by`: who made the edits it wrote.
    Saved { by: Origin },
    /// Saved with an earlier version brought back since the last save, by an
    /// undo step of this name ([`RESTORE`]).
    Restored { by: Origin, label: String },
}

/// How the undo step that brings an earlier version back starts.
pub const RESTORE: &str = "Restore the version from ";

impl crate::Published {
    /// The project its history is kept under, or will be once it has a file.
    pub fn kept_as(&self) -> Option<&str> {
        let id = || crate::model::str_of(self.snapshot.root()?.get("id")?);
        self.file_project.as_deref().or_else(id)
    }
}
impl crate::KernelHandle {
    /// The person, or an agent for them, put `sources` in the session's
    /// project other than by [`crate::Call::AdmitMedia`], which says so itself.
    pub fn brought(&self, session: &str, sources: &Sources) {
        if let Some(files) = self.project_files()
            && let Some(published) = self.published(session)
            && let Some(project) = published.kept_as()
        {
            files.0.brought(project, sources);
        }
    }
}

pub(crate) struct Brings {
    files: SharedProjectFiles,
    project: String,
    sources: Sources,
}
impl Brings {
    pub(crate) fn told(self) {
        self.files.0.brought(&self.project, &self.sources);
    }
}

/// What a session's project was before a save gave it an id
/// ([`Kernel::identify_for_save`]).
#[derive(Clone, Debug)]
pub(crate) struct Was {
    /// The id in the document.
    id: String,
    project: Option<String>,
}

/// The member of a take listing the projects saved, under ids of their own,
/// from the one it was made in.
const ALSO_IN: &str = "alsoIn";
/// Whether a take is one of `project`'s: it names its project, or, for takes
/// v1 saved, its snapshot does.
pub fn take_is_of(take: &Value, project: &str) -> bool {
    let also = take.get(ALSO_IN).and_then(Value::as_array);
    if also.is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(project))) {
        return true;
    }
    if let Some(owner) = take.get("project").and_then(Value::as_str) {
        return owner == project;
    }
    let snapshot = take.get("json").and_then(Value::as_str);
    let snapshot = snapshot.and_then(|json| pm_model::json::parse(json).ok());
    snapshot.is_some_and(|p| p.get("id").and_then(Value::as_str) == Some(project))
}

/// [`crate::KernelConfig::project_files`].
#[derive(Clone)]
pub struct SharedProjectFiles(pub Arc<dyn ProjectFiles>);
impl std::fmt::Debug for SharedProjectFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedProjectFiles")
    }
}

impl Kernel {
    /// What importing `request` brings the session's project, told once it is
    /// in it.
    pub(crate) fn brings(&self, session: &str, request: &crate::Request) -> Option<Brings> {
        let crate::Call::AdmitMedia(admission) = &request.call else {
            return None;
        };
        let project = self.file_project(session).map(str::to_owned);
        Some(Brings {
            files: self.project_files()?,
            project: project.or_else(|| self.document_id(session))?,
            sources: Sources::admitted(admission),
        })
    }
    /// The id the open document carries.
    fn document_id(&self, session: &str) -> Option<String> {
        let root = self.project(session)?.store().root()?;
        crate::model::str_of(root.get("id")?).map(str::to_owned)
    }
    /// The project the history of an open project file is kept under.
    pub fn file_project(&self, session: &str) -> Option<&str> {
        self.sessions.get(session)?.file_project.as_deref()
    }
    /// Whether the file is as this library's last save left it, asked before
    /// the open notes the file it found.
    pub(crate) fn last_save_was_here(&self, session: &str) -> bool {
        let entry = self.sessions[session].meta.get("file");
        let saved = entry.and_then(|f| f.get("savedHash"));
        self.own_file(session)
            .is_some_and(|v| saved.and_then(Value::as_str) == Some(v.hash.as_str()))
    }
    /// A project file was opened to be edited in place.
    pub(crate) fn file_opened(&mut self, session: &str, ours: bool) {
        let Some(files) = self.project_files() else {
            return;
        };
        let (Some(version), Some(id)) = (self.own_file(session), self.document_id(session)) else {
            return;
        };
        let project = files.0.identify(&version.path, &id);
        self.sessions.get_mut(session).unwrap().file_project = Some(project.clone());
        let arriving = files.0.arriving(&project, &version);
        self.project_mut(session).unwrap().store_mut().set_arriving(arriving);
        files.0.seen(ProjectFileSeen {
            copy_of: (project != id).then_some(id),
            project,
            version,
            why: Seen::Opened { ours },
            locks: Locks::default(),
        });
    }
    /// Before a save to a project file: the document takes the id of the
    /// project that file is, which is a new one for a Save As from another
    /// file. Not an edit: no undo step, and nothing to save by itself.
    /// Returns what it was, for a save that fails and for its takes.
    pub(crate) fn identify_for_save(
        &mut self,
        session: &str,
        save_as: Option<&Path>,
    ) -> Result<Option<Was>, KernelFailure> {
        let (Some(files), Some(id)) = (self.project_files(), self.document_id(session)) else {
            return Ok(None);
        };
        if self.project(session).unwrap().store().arriving() {
            return Err(KernelFailure::Storage(TransactionError::Arriving.to_string()));
        }
        let was = Was {
            id,
            project: self.sessions[session].file_project.clone(),
        };
        let project = match (save_as, &self.sessions[session].destination) {
            (Some(_), Destination::File(_)) => files.0.new_id(),
            (Some(path), Destination::Library(_)) => files.0.identify(path, &was.id),
            (None, _) => match &was.project {
                // Nothing to save writes nothing: the file keeps its id.
                Some(project) if self.project(session).unwrap().store().needs_save() => {
                    project.clone()
                }
                _ => return Ok(Some(was)),
            },
        };
        self.take_id(session, &project)?;
        self.sessions.get_mut(session).unwrap().file_project = Some(project);
        Ok(Some(was))
    }
    /// Whom a save of the session's project file asks for its extensions.
    pub(crate) fn extensions_of(&self, session: &str, was: Option<&Was>) -> Option<ExtensionsOf> {
        let was = was.and_then(|was| was.project.clone());
        Some(ExtensionsOf {
            files: self.project_files()?,
            project: was.unwrap_or_else(|| session.to_owned()),
            doc_id: self.project(session)?.store().doc_id(),
        })
    }
    fn take_id(&mut self, session: &str, project: &str) -> Result<(), KernelFailure> {
        self.project_mut(session)
            .unwrap()
            .store_mut()
            .take_id(project)
            .map_err(|e| KernelFailure::Storage(e.to_string()))
    }
    /// A save that didn't happen: the project is still the one it was.
    pub(crate) fn file_save_failed(&mut self, session: &str, was: Option<Was>) {
        if let Some(was) = was
            && self.take_id(session, &was.id).is_ok()
        {
            self.sessions.get_mut(session).unwrap().file_project = was.project;
        }
    }
    /// A save wrote the session's project file.
    pub(crate) fn file_saved(&mut self, session: &str, why: Seen, was: Option<Was>) {
        let Some(files) = self.project_files() else {
            return;
        };
        if let (Some(was), Some(id)) = (was, self.document_id(session))
            && was.id != id
        {
            files.0.saved_as(was.project.as_deref().unwrap_or(&was.id), &id);
            self.takes_follow(&was.id, &id);
        }
        let (Some(version), Some(id)) = (self.own_file(session), self.document_id(session)) else {
            return;
        };
        let project = self.sessions[session]
            .file_project
            .clone()
            .unwrap_or_else(|| id.clone());
        let locks = self.project(session).map(|p| p.store().saved_locks().clone());
        files.0.seen(ProjectFileSeen {
            copy_of: (project != id).then_some(id),
            project,
            version,
            why,
            locks: locks.unwrap_or_default(),
        });
    }
    /// The takes of project `was` belong to `now` as well: the same project,
    /// saved under an id of its own. Best effort, like the takes' own list.
    fn takes_follow(&self, was: &str, now: &str) {
        let Some(library) = &self.library else {
            return;
        };
        let Ok(mut takes) = library.rows("takes") else {
            return;
        };
        let mut changed = false;
        for take in &mut takes {
            if !take_is_of(take, was) || take_is_of(take, now) {
                continue;
            }
            let Some(take) = take.as_object_mut() else {
                continue;
            };
            let mut also = match take.remove(ALSO_IN) {
                Some(Value::Array(ids)) => ids,
                _ => vec![],
            };
            also.push(Value::from(now));
            take.insert(ALSO_IN, Value::Array(also));
            changed = true;
        }
        if changed && library.set("takes", Value::Array(takes)).is_ok() {
            let _ = library.flush();
        }
    }
    /// What a save now writes: whose edits (an agent's only when all of
    /// them are), and whether they brought an earlier version back.
    pub(crate) fn unsaved_edits(&self, session: &str) -> Seen {
        let store = self.project(session).unwrap().store();
        let since = self.sessions[session].saved_revision;
        let history = store.history();
        let (mut by, mut restored) = (None, None);
        for record in history.records()[..history.applied()].iter().rev() {
            if record.revision <= since {
                break;
            }
            if !record.is_document() {
                continue;
            }
            if restored.is_none() && record.label.starts_with(RESTORE) {
                restored = Some(record.label.clone());
            }
            by = match (by, record.origin) {
                (None | Some(Origin::Agent | Origin::Mcp), Origin::Agent | Origin::Mcp) => {
                    Some(record.origin)
                }
                _ => Some(Origin::Interface),
            };
        }
        let by = by.unwrap_or_default();
        match restored {
            Some(label) => Seen::Restored { by, label },
            None => Seen::Saved { by },
        }
    }
    /// The file a session edits in place, as last read or written.
    fn own_file(&self, session: &str) -> Option<Arc<FileVersion>> {
        match &self.sessions.get(session)?.destination {
            Destination::File(_) => self.project(session)?.store().file().version.clone(),
            Destination::Library(_) => None,
        }
    }
}
