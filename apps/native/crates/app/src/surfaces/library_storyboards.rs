//! Powermove Storyboards on Home, beside the projects the kernel keeps. A
//! storyboard is a file of its own in the library's folder, where new
//! storyboards and projects are saved (`document_paths::save_folder`). The
//! worker lists and watches that folder, and renames, duplicates, trashes
//! and restores the files in it. A board open in a page lives on the main
//! thread, so before the worker changes its file it asks the main thread
//! ([`OpenBoards`]) to write the board's waiting edits, close its pages or
//! rename it: each file keeps one writer.
//!
//! Move to Trash puts the file in the person's Trash (`trashItemAtURL`) and
//! notes where it went (`<profile>/storyboard-trash.json`). Home's Trash
//! lists it for two weeks, as it lists projects, and Restore puts it back
//! where it was. Delete Forever and Empty Trash delete it from the Trash.
//! After two weeks Home forgets it, and it stays in the Trash until the
//! person empties it. A storyboard's row is named by its file
//! ([`crate::storyboards::page_id`]), as its page is.
use super::{
    controller::{Command, Outcome},
    kernel::{KernelLibrary, TRASH_RETENTION_MS},
    model::*,
};
use pm_builtins::linked_folders::watch::{self, Watch};
use pm_kernel::project_io::TrashHook;
use pm_services::ServiceErrorCode;
use pm_storyboard::Document;
use pm_storyboard_view::board::{free_name, renamed};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Where Home notes the storyboards it moved to the Trash, in the profile.
const NOTES: &str = "storyboard-trash.json";
/// How long FSEvents gathers changes to the folder before it tells of them.
const LATENCY: f64 = 0.5;

/// The boards open in the app, which live on the main thread. The worker
/// asks before it changes a storyboard's file.
pub trait OpenBoards: Send + Sync {
    /// Writes the waiting edits of the board open for `path`, if one is;
    /// with `close`, every page showing it closes too, and the board writes
    /// nothing after.
    fn release(&self, path: &Path, close: bool) -> Result<(), Failure>;
    /// Renames the board open for `path`: its file follows and its pages
    /// keep showing it. Where the file went, or `None` when no board is
    /// open for `path`.
    fn rename(&self, path: &Path, name: &str) -> Option<Result<PathBuf, Failure>>;
}
/// No board is open: the worker on its own, in tests and tools.
impl OpenBoards for () {
    fn release(&self, _: &Path, _: bool) -> Result<(), Failure> {
        Ok(())
    }
    fn rename(&self, _: &Path, _: &str) -> Option<Result<PathBuf, Failure>> {
        None
    }
}

/// A storyboard's row id: its file, as its page's id is.
pub fn row_id(path: &Path) -> String {
    crate::storyboards::page_id(path)
}
/// The file a storyboard's row id names; none for a project's.
pub fn path_of(id: &str) -> Option<PathBuf> {
    crate::storyboards::path_of(id)
}

/// Moves the storyboard at `path` to the person's Trash and notes it in
/// `profile`, so Home's Trash lists it and Put Back returns it where it
/// was: Move to Trash from anywhere, once `storyboards::release` has let go
/// of the file. Where the Trash put it, or why it couldn't, in a sentence.
/// Blocking (the Trash and the notes are files): run it off the main thread.
pub fn trash(profile: &Path, path: &Path) -> Result<PathBuf, String> {
    Storyboards::library(profile, Arc::new(()))
        .trash(path)
        .map_err(|failure| match failure {
            Failure::File { detail, .. } => detail,
            _ => "The storyboard couldn’t be moved to the Trash.".to_owned(),
        })
}

/// One storyboard Home moved to the Trash.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    /// Its document's id.
    id: String,
    name: String,
    /// Where it was, and where the Trash put it.
    from: PathBuf,
    to: PathBuf,
    /// When it went, in milliseconds since 1970.
    at: i64,
}
/// The notes change under one worker at a time (each window's Home has
/// its own).
static NOTING: Mutex<()> = Mutex::new(());

/// The worker's half of Home's storyboards.
pub struct Storyboards {
    /// The folder storyboards are kept in, asked again at each load: the
    /// library's save folder follows where projects were last saved.
    folder: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    open: Arc<dyn OpenBoards>,
    /// Moves a file to the person's Trash and says where it went.
    trash: TrashHook,
    /// The file the Trash's storyboards are noted in.
    notes: PathBuf,
    /// Each file's id (none when it isn't a storyboard) with the time and
    /// length it was read at: a file that hasn't changed isn't read again.
    ids: HashMap<PathBuf, (SystemTime, u64, Option<String>)>,
    /// What hears that a storyboard in the folder changed on disk, and the
    /// watch on the folder.
    changed: Option<Arc<dyn Fn() + Send + Sync>>,
    watch: Option<(PathBuf, Watch)>,
}
impl Storyboards {
    /// The storyboards of the library at `profile`: its save folder, the
    /// person's Trash, and the boards `open` on the main thread.
    pub fn library(profile: &Path, open: Arc<dyn OpenBoards>) -> Self {
        let at = profile.to_owned();
        Self::new(
            Arc::new(move || crate::document_paths::save_folder(&at)),
            open,
            crate::file_coordination::trash(),
            profile.join(NOTES),
        )
    }
    pub fn new(
        folder: Arc<dyn Fn() -> PathBuf + Send + Sync>,
        open: Arc<dyn OpenBoards>,
        trash: TrashHook,
        notes: PathBuf,
    ) -> Self {
        Self {
            folder,
            open,
            trash,
            notes,
            ids: HashMap::new(),
            changed: None,
            watch: None,
        }
    }
    /// From the next load on, the folder is watched, and `changed` hears
    /// when a storyboard in it is added, written, renamed or removed.
    pub fn watching(&mut self, changed: Arc<dyn Fn() + Send + Sync>) {
        self.changed = Some(changed);
    }
    /// Adds the folder's storyboards to `snapshot`, all of them recent, and
    /// the ones in the Trash. A note of one put back or deleted elsewhere,
    /// or two weeks in the Trash, is forgotten.
    pub fn list(&mut self, snapshot: &mut Snapshot) {
        let folder = (self.folder)();
        self.watch(&folder);
        let mut read = HashMap::new();
        let entries = std::fs::read_dir(&folder).into_iter().flatten();
        for path in entries.filter_map(|e| Some(e.ok()?.path())) {
            if let Some(row) = self.live(&path, &mut read) {
                snapshot.recents.insert(row.id.clone());
                snapshot.rows.push(row);
            }
        }
        self.ids = read;
        let since = now_ms() - TRASH_RETENTION_MS as i64;
        let kept = self.change_notes(|notes| {
            notes.retain(|n| n.at >= since && n.to.exists());
            notes.clone()
        });
        snapshot
            .rows
            .extend(kept.unwrap_or_default().into_iter().map(trashed));
    }
    fn live(
        &self,
        path: &Path,
        read: &mut HashMap<PathBuf, (SystemTime, u64, Option<String>)>,
    ) -> Option<Row> {
        let hidden = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden || !pm_services::entrypoints::is_storyboard(path) {
            return None;
        }
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let written = meta.modified().ok()?;
        let board = match self.ids.get(path) {
            Some((at, length, board)) if *at == written && *length == meta.len() => board.clone(),
            _ => crate::storyboard_store::listed(path).map(|l| l.id),
        };
        read.insert(path.to_owned(), (written, meta.len(), board.clone()));
        Some(Row {
            id: row_id(path),
            name: stem(path),
            modified_ms: Some(ms(written)),
            deleted_ms: None,
            trashed: false,
            summary: None,
            file: Some(path.to_owned()),
            edited: false,
            open: false,
            kind: Kind::Storyboard { board: board? },
        })
    }
    /// Watches `folder` (and no other) while something hears of changes.
    fn watch(&mut self, folder: &Path) {
        let Some(changed) = self.changed.clone() else {
            return;
        };
        if self.watch.as_ref().is_some_and(|(at, _)| at == folder) {
            return;
        }
        let root = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
        let within = root.clone();
        let stream = Watch::new(&[root], LATENCY, move |events| {
            let ours = events.iter().any(|(path, flags)| {
                flags & (watch::MUST_SCAN | watch::ROOT_CHANGED) != 0
                    || (path.parent() == Some(within.as_path())
                        && pm_services::entrypoints::is_storyboard(path))
            });
            if ours {
                changed();
            }
        });
        self.watch = stream.map(|w| (folder.to_owned(), w));
    }
    /// Runs `command` on the storyboard its id names.
    pub fn execute(&mut self, command: Command) -> Result<Outcome, Failure> {
        let path = storyboard(&command).ok_or(Failure::Stale)?;
        match command {
            Command::Rename { name, .. } => {
                self.rename(&path, &name).map(|to| Outcome::Moved(row_id(&to)))
            }
            Command::Duplicate { .. } => self
                .duplicate(&path)
                .map(|to| Outcome::Duplicated(row_id(&to))),
            Command::Trash(_) => self.trash(&path).map(|_| Outcome::Changed),
            Command::PutBack(_) => self.put_back(&path).map(|_| Outcome::Changed),
            Command::Archive(_) => self.delete(&path).map(|()| Outcome::Changed),
            _ => Err(Failure::Unsupported(
                "A storyboard opens on the main thread, as a page of the editor window.",
            )),
        }
    }
    /// Renames the storyboard at `path` and its file, beside it, as a
    /// board renames itself (`board::renamed`); an open board renames
    /// itself, so its pages follow. Where it went.
    fn rename(&self, path: &Path, name: &str) -> Result<PathBuf, Failure> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Failure::Service(ServiceErrorCode::InvalidInput));
        }
        if let Some(renamed) = self.open.rename(path, name) {
            return renamed;
        }
        let mut doc = Document::load(path).map_err(read_failure)?;
        let (to, name) = renamed(path, name);
        if to != path {
            std::fs::rename(path, &to).map_err(file_failure)?;
        }
        doc.name = name;
        doc.save(&to).map_err(read_failure)?;
        Ok(to)
    }
    /// A copy of the storyboard at `path` beside it, as the title menu's
    /// Duplicate makes one (`board::duplicate`: "<name> copy", numbered
    /// when taken, with an id of its own). An open board's waiting edits are
    /// written first, so the copy has them.
    fn duplicate(&self, path: &Path) -> Result<PathBuf, Failure> {
        self.open.release(path, false)?;
        let doc = Document::load(path).map_err(read_failure)?;
        pm_storyboard_view::board::duplicate(&doc, path)
            .map(|(to, _)| to)
            .map_err(read_failure)
    }
    /// Moves the storyboard at `path` to the person's Trash, once every page
    /// showing it has closed, and notes where it went.
    pub fn trash(&self, path: &Path) -> Result<PathBuf, Failure> {
        let board = crate::storyboard_store::listed(path).map(|l| l.id);
        self.open.release(path, true)?;
        let to = (self.trash.0)(path).map_err(file_failure)?;
        let note = Note {
            id: board.unwrap_or_default(),
            name: stem(path),
            from: path.to_owned(),
            to: to.clone(),
            at: now_ms(),
        };
        self.change_notes(|notes| notes.push(note))?;
        Ok(to)
    }
    /// Puts the storyboard at `path` (where the Trash put it, or where it
    /// was) back where it was, numbered past a file that has taken its name
    /// since.
    fn put_back(&self, path: &Path) -> Result<PathBuf, Failure> {
        self.change_notes(|notes| {
            let at = notes
                .iter()
                .rposition(|n| n.to == path)
                .or_else(|| notes.iter().rposition(|n| n.from == path))
                .ok_or(Failure::Stale)?;
            let note = notes[at].clone();
            if !note.to.exists() {
                notes.remove(at);
                return Err(Failure::Service(ServiceErrorCode::NotFound));
            }
            let folder = note.from.parent().ok_or(Failure::Stale)?;
            std::fs::create_dir_all(folder).map_err(file_failure)?;
            let back = if note.from.exists() {
                free_name(folder, &stem(&note.from)).0
            } else {
                note.from.clone()
            };
            std::fs::rename(&note.to, &back).map_err(file_failure)?;
            notes.remove(at);
            Ok(back)
        })?
    }
    /// Deletes the storyboard the Trash holds at `path`.
    fn delete(&self, path: &Path) -> Result<(), Failure> {
        self.change_notes(|notes| {
            let at = notes
                .iter()
                .rposition(|n| n.to == path)
                .ok_or(Failure::Stale)?;
            remove(&notes[at].to)?;
            notes.remove(at);
            Ok(())
        })?
    }
    /// Deletes every storyboard Home moved to the Trash.
    pub fn empty_trash(&self) -> Result<(), Failure> {
        self.change_notes(|notes| {
            let mut failed = None;
            notes.retain(|n| match remove(&n.to) {
                Ok(()) => false,
                Err(e) => {
                    failed.get_or_insert(e);
                    true
                }
            });
            failed.map_or(Ok(()), Err)
        })?
    }
    /// Reads the notes, lets `change` change them, and writes them back
    /// when it did.
    fn change_notes<T>(&self, change: impl FnOnce(&mut Vec<Note>) -> T) -> Result<T, Failure> {
        let _noting = NOTING.lock().unwrap_or_else(|e| e.into_inner());
        let mut notes: Vec<Note> = std::fs::read(&self.notes)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let before = notes.clone();
        let answer = change(&mut notes);
        if notes != before {
            let temp = self.notes.with_extension(format!("json.{}", std::process::id()));
            let bytes = serde_json::to_vec_pretty(&notes).map_err(std::io::Error::from);
            bytes
                .and_then(|bytes| std::fs::write(&temp, bytes))
                .and_then(|()| std::fs::rename(&temp, &self.notes))
                .map_err(file_failure)?;
        }
        Ok(answer)
    }
}

/// The worker's whole library: the kernel's projects and the folder's
/// storyboards, listed together and each changed where it is kept.
pub struct Library {
    pub projects: KernelLibrary,
    pub storyboards: Storyboards,
}
impl Library {
    pub fn execute(&mut self, command: Command) -> Result<Outcome, Failure> {
        match command {
            Command::Load(query) => {
                let Outcome::Loaded { mut snapshot, .. } =
                    self.projects.execute(Command::Load(query.clone()))?
                else {
                    return Err(Failure::Service(ServiceErrorCode::Unavailable));
                };
                self.storyboards.list(&mut snapshot);
                let rows = query.apply(&snapshot);
                Ok(Outcome::Loaded { snapshot, rows })
            }
            Command::EmptyTrash => {
                let emptied = self.projects.execute(Command::EmptyTrash)?;
                self.storyboards.empty_trash()?;
                Ok(emptied)
            }
            command if storyboard(&command).is_some() => self.storyboards.execute(command),
            command => self.projects.execute(command),
        }
    }
}

/// The storyboard file a command names, when it names one.
fn storyboard(command: &Command) -> Option<PathBuf> {
    match command {
        Command::Open(id)
        | Command::Trash(id)
        | Command::PutBack(id)
        | Command::Archive(id)
        | Command::Rename { id, .. }
        | Command::Duplicate { id, .. } => path_of(id),
        Command::Load(_) | Command::Create(_) | Command::EmptyTrash => None,
    }
}
fn trashed(note: Note) -> Row {
    let written = std::fs::metadata(&note.to).and_then(|m| m.modified());
    Row {
        id: row_id(&note.to),
        name: note.name,
        modified_ms: written.ok().map(ms),
        deleted_ms: Some(note.at),
        trashed: true,
        summary: None,
        file: Some(note.to),
        edited: false,
        open: false,
        kind: Kind::Storyboard { board: note.id },
    }
}
/// A storyboard's name: its file's, as its page's title is (a ":" in a
/// file's name reads as "/", as in Finder).
fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().replace(':', "/"))
        .unwrap_or_default()
}
fn ms(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
fn now_ms() -> i64 {
    ms(SystemTime::now())
}
/// Deletes the file at `path`; one already gone is no failure.
fn remove(path: &Path) -> Result<(), Failure> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(file_failure(e)),
        _ => Ok(()),
    }
}
fn file_failure(e: std::io::Error) -> Failure {
    let code = match e.kind() {
        std::io::ErrorKind::NotFound => ServiceErrorCode::NotFound,
        std::io::ErrorKind::PermissionDenied => ServiceErrorCode::PermissionDenied,
        std::io::ErrorKind::StorageFull => ServiceErrorCode::DiskFull,
        _ => ServiceErrorCode::Unavailable,
    };
    Failure::File {
        code,
        detail: e.to_string(),
    }
}
fn read_failure(e: pm_storyboard::Error) -> Failure {
    let code = match e {
        pm_storyboard::Error::Io(e) => return file_failure(e),
        pm_storyboard::Error::Newer(_) => ServiceErrorCode::Unavailable,
        _ => ServiceErrorCode::InvalidData,
    };
    Failure::File {
        code,
        detail: e.to_string(),
    }
}

/// The storyboards of `folder`, for tests: no board is open, the Trash is
/// `<profile>/Trash` and the notes are kept in `profile`.
#[cfg(test)]
pub(crate) fn in_folder(folder: &Path, profile: &Path) -> Storyboards {
    let (folder, bin) = (folder.to_owned(), profile.join("Trash"));
    Storyboards::new(
        Arc::new(move || folder.clone()),
        Arc::new(()),
        TrashHook(Arc::new(move |path: &Path| {
            std::fs::create_dir_all(&bin)?;
            let (to, _) = free_name(&bin, &stem(path));
            std::fs::rename(path, &to)?;
            Ok(to)
        })),
        profile.join(NOTES),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn board(folder: &Path, name: &str) -> (PathBuf, Document) {
        let mut doc = Document::new(name);
        let path = folder.join(format!("{name}.{}", pm_storyboard::EXTENSION));
        doc.save(&path).unwrap();
        (path, doc)
    }
    fn rows(boards: &mut Storyboards) -> Vec<Row> {
        let mut snapshot = Snapshot {
            rows: Vec::new(),
            recents: Default::default(),
        };
        boards.list(&mut snapshot);
        snapshot.rows
    }
    fn trashed(boards: &mut Storyboards) -> Row {
        rows(boards).into_iter().find(|r| r.trashed).unwrap()
    }
    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_folders_storyboards_are_rows_and_nothing_else_is() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (path, doc) = board(dir.path(), "Opening");
        std::fs::write(dir.path().join("Notes.txt"), "x").unwrap();
        std::fs::write(dir.path().join("Broken.pmstoryboard"), "{").unwrap();
        std::fs::copy(&path, dir.path().join(".Hidden.pmstoryboard")).unwrap();
        std::fs::create_dir(dir.path().join("Folder.pmstoryboard")).unwrap();
        let mut boards = in_folder(dir.path(), profile.path());
        let mut snapshot = Snapshot {
            rows: Vec::new(),
            recents: Default::default(),
        };
        boards.list(&mut snapshot);
        assert_eq!(snapshot.rows.len(), 1);
        let row = &snapshot.rows[0];
        assert_eq!(row.id, crate::storyboards::page_id(&path));
        assert_eq!(path_of(&row.id).as_deref(), Some(path.as_path()));
        assert_eq!((row.name.as_str(), row.board()), ("Opening", Some(doc.id.as_str())));
        assert_eq!(row.file.as_deref(), Some(path.as_path()));
        assert!(!row.trashed && snapshot.recents.contains(&row.id));
        let written = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(row.modified_ms, Some(ms(written)));
        // A file written since is read again.
        std::fs::write(&path, "{").unwrap();
        let later = written + std::time::Duration::from_secs(1);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
        assert!(rows(&mut boards).is_empty(), "a file that's no longer a storyboard isn't one");
    }

    #[test]
    fn a_closed_storyboard_renames_with_its_file() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (path, doc) = board(dir.path(), "Opening");
        board(dir.path(), "Taken");
        let boards = in_folder(dir.path(), profile.path());
        let to = boards.rename(&path, "  Title Sequence ").unwrap();
        assert_eq!(to, dir.path().join("Title Sequence.pmstoryboard"));
        let renamed = Document::load(&to).unwrap();
        assert_eq!((renamed.name.as_str(), renamed.id), ("Title Sequence", doc.id));
        assert_eq!(names(dir.path()), ["Taken.pmstoryboard", "Title Sequence.pmstoryboard"]);
        // Only the case changes: the file keeps its place under the new case.
        let to = boards.rename(&to, "title sequence").unwrap();
        assert_eq!(Document::load(&to).unwrap().name, "title sequence");
        assert_eq!(names(dir.path()), ["Taken.pmstoryboard", "title sequence.pmstoryboard"]);
        // Another storyboard's name: numbered past it.
        let to = boards.rename(&to, "Taken").unwrap();
        assert_eq!(Document::load(&to).unwrap().name, "Taken 2");
        // A "/" is a ":" in the file's name, as Finder writes it, and the
        // row reads it as "/" again.
        let mut boards = boards;
        let to = boards.rename(&to, "Act 1/2").unwrap();
        assert_eq!(to, dir.path().join("Act 1:2.pmstoryboard"));
        let names: Vec<_> = rows(&mut boards).into_iter().map(|r| r.name).collect();
        assert_eq!(names.iter().filter(|n| *n == "Act 1/2").count(), 1, "{names:?}");
        assert!(matches!(
            boards.rename(&to, " "),
            Err(Failure::Service(ServiceErrorCode::InvalidInput))
        ));
    }

    #[test]
    fn a_duplicate_is_a_storyboard_of_its_own_beside_it() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (path, doc) = board(dir.path(), "Opening");
        board(dir.path(), "Opening copy");
        let mut boards = in_folder(dir.path(), profile.path());
        let outcome = boards.execute(Command::Duplicate {
            id: row_id(&path),
            name: "Opening copy".into(),
        });
        let to = dir.path().join("Opening copy 2.pmstoryboard");
        assert!(matches!(outcome, Ok(Outcome::Duplicated(id)) if id == row_id(&to)));
        let copy = Document::load(&to).unwrap();
        assert_eq!(copy.name, "Opening copy 2");
        assert_ne!(copy.id, doc.id);
        assert_eq!(Document::load(&path).unwrap().id, doc.id);
        assert_eq!(rows(&mut boards).len(), 3);
    }

    #[test]
    fn the_trash_keeps_a_note_put_back_returns_it_and_delete_forgets_it() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (path, doc) = board(dir.path(), "Opening");
        let mut boards = in_folder(dir.path(), profile.path());
        let id = row_id(&path);
        assert!(matches!(boards.execute(Command::Trash(id.clone())), Ok(Outcome::Changed)));
        assert!(!path.exists());
        let row = trashed(&mut boards);
        assert_eq!((row.name.as_str(), row.board()), ("Opening", Some(doc.id.as_str())));
        assert!(row.deleted_ms.is_some() && row.modified_ms.is_some());
        let bin = row.file.clone().unwrap();
        assert!(bin.starts_with(profile.path().join("Trash")) && bin.exists());
        assert_eq!(rows(&mut boards).len(), 1, "it's no longer among the folder's");
        // Put Back by its row in the Trash, or by the row it had (Undo).
        boards.execute(Command::PutBack(row.id)).unwrap();
        assert!(path.exists() && !bin.exists());
        boards.execute(Command::Trash(id.clone())).unwrap();
        boards.execute(Command::PutBack(id.clone())).unwrap();
        assert!(path.exists());
        // A file that took its name meanwhile: it comes back numbered.
        boards.execute(Command::Trash(id.clone())).unwrap();
        board(dir.path(), "Opening");
        let row = trashed(&mut boards);
        boards.execute(Command::PutBack(row.id)).unwrap();
        assert_eq!(names(dir.path()), ["Opening 2.pmstoryboard", "Opening.pmstoryboard"]);
        // Delete Forever, then Empty Trash.
        boards.execute(Command::Trash(id.clone())).unwrap();
        let row = trashed(&mut boards);
        boards.execute(Command::Archive(row.id)).unwrap();
        assert!(!row.file.unwrap().exists());
        assert!(rows(&mut boards).iter().all(|r| !r.trashed));
        let two = row_id(&dir.path().join("Opening 2.pmstoryboard"));
        boards.execute(Command::Trash(two)).unwrap();
        boards.empty_trash().unwrap();
        assert!(rows(&mut boards).is_empty());
        assert_eq!(names(&profile.path().join("Trash")), Vec::<String>::new());
        assert!(matches!(boards.execute(Command::PutBack(id)), Err(Failure::Stale)));
    }

    #[test]
    fn the_trash_forgets_what_left_it_and_what_stayed_two_weeks() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let bin = profile.path().join("Trash");
        std::fs::create_dir_all(&bin).unwrap();
        let (kept, _) = board(&bin, "Kept");
        let (old, _) = board(&bin, "Old");
        let note = |to: &Path, at: i64| Note {
            id: "B".into(),
            name: stem(to),
            from: dir.path().join(to.file_name().unwrap()),
            to: to.to_owned(),
            at,
        };
        let now = now_ms();
        let notes = vec![
            note(&kept, now),
            note(&old, now - TRASH_RETENTION_MS as i64 - 1),
            note(&bin.join("Gone.pmstoryboard"), now),
        ];
        let file = profile.path().join(NOTES);
        std::fs::write(&file, serde_json::to_vec(&notes).unwrap()).unwrap();
        let mut boards = in_folder(dir.path(), profile.path());
        let names: Vec<_> = rows(&mut boards).into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["Kept"]);
        let left: Vec<Note> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(left, [notes[0].clone()]);
        assert!(old.exists(), "Home forgets it; the Trash keeps it until it's emptied");
    }

    /// A board open on the main thread, as the worker sees it.
    #[derive(Default)]
    struct Open {
        asked: Mutex<Vec<(PathBuf, bool)>>,
        refuse: AtomicBool,
    }
    impl OpenBoards for Open {
        fn release(&self, path: &Path, close: bool) -> Result<(), Failure> {
            self.asked.lock().unwrap().push((path.to_owned(), close));
            if self.refuse.load(Ordering::Relaxed) {
                return Err(Failure::File {
                    code: ServiceErrorCode::DiskFull,
                    detail: "The disk is full.".into(),
                });
            }
            Ok(())
        }
        fn rename(&self, path: &Path, name: &str) -> Option<Result<PathBuf, Failure>> {
            Some(Ok(path.with_file_name(format!("{name}.pmstoryboard"))))
        }
    }

    #[test]
    fn an_open_board_writes_its_edits_and_closes_before_its_file_moves() {
        let (dir, profile) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (path, _) = board(dir.path(), "Opening");
        let open = Arc::new(Open::default());
        let mut boards = in_folder(dir.path(), profile.path());
        boards.open = open.clone();
        open.refuse.store(true, Ordering::Relaxed);
        assert!(matches!(boards.trash(&path), Err(Failure::File { .. })));
        assert!(path.exists(), "a board that couldn't write its edits stays where it is");
        assert!(rows(&mut boards).iter().all(|r| !r.trashed));
        open.refuse.store(false, Ordering::Relaxed);
        let copy = boards.duplicate(&path).unwrap();
        assert_eq!(copy, dir.path().join("Opening copy.pmstoryboard"));
        boards.trash(&path).unwrap();
        let (closes, writes) = ((path.clone(), true), (path.clone(), false));
        assert_eq!(*open.asked.lock().unwrap(), [closes.clone(), writes, closes]);
        // An open board renames itself, and its file with it.
        assert_eq!(
            boards.rename(&copy, "Named").unwrap(),
            dir.path().join("Named.pmstoryboard")
        );
        assert!(copy.exists(), "the worker leaves an open board's file to the board");
    }
}
