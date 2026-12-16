//! One open storyboard: its document, the file it lives in, undo and redo,
//! and saving. The canvas and the agent change it only through
//! [`Board::apply`]: one call is one undo step, written to disk a moment
//! later (atomically, off the main thread). A storyboard never asks to be
//! saved.
use gpui::*;
use pm_storyboard::{Change, Document, Error, History, Id, Op, View};

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// How long the board waits after a change before it writes the file, so a
/// burst of edits is one write.
const SAVE_AFTER: Duration = Duration::from_millis(400);
/// The undo steps a board keeps.
const UNDO_DEPTH: usize = 500;

/// What changed, for the canvas and anything else showing the board.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Elements or comments changed: what an edit touched, made and removed
    /// (an undo or redo names them too), and who made it.
    Changed {
        touched: Vec<Id>,
        created: Vec<Id>,
        removed: Vec<Id>,
        author: Author,
    },
    /// The storyboard has a new name (and its file a new path).
    Renamed,
    /// Writing the file failed: a sentence to show.
    SaveFailed(String),
    /// The file is written again after writing it failed.
    Saved,
}

/// Who made an edit. Undo and redo step through the person's edits and the
/// agent's alike; the canvas follows only its own selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Author {
    Person,
    Agent,
}

pub struct Board {
    path: PathBuf,
    /// Shared with each paint; an edit copies it only while a paint holds it.
    doc: Arc<Document>,
    history: History,
    /// Bumped by every change: caches keyed by it stay valid until then.
    version: u64,
    saved: u64,
    saving: Option<Task<()>>,
    failed: Option<String>,
    /// The file as its writes find it, held while it is written or renamed
    /// ([`Disk`]).
    writes: Arc<Mutex<Disk>>,
    /// Whole copies of the document made so far: an edit while something
    /// else still held it. Dragging on a big board must make none (the
    /// bench reports it).
    copies: u64,
    /// When the last write's `modified` stamp waits for the document:
    /// written in at once when nothing else holds it, else with the next
    /// edit, so a save never copies the board just to stamp it.
    stamp: Option<String>,
}

/// A board's file as its writes find it, behind the lock they take: where
/// it is, and the board's version written there last. A write meant for
/// where the file was before a rename, or of a version older than the one
/// written, writes nothing, so no save puts back what a later one wrote.
struct Disk {
    /// Nothing once the board has let go of its file ([`Board::release`]):
    /// nothing writes it again.
    path: Option<PathBuf>,
    /// The version written there last (the one read, until a write).
    version: u64,
}

impl EventEmitter<Event> for Board {}

impl Board {
    /// Reads the storyboard at `path`.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let doc = Document::load(path)?;
        Ok(Self::with(path.to_path_buf(), doc))
    }

    /// Writes a new, empty storyboard into `folder` named `name` (or
    /// "`name` 2", "`name` 3" … when a file of that name stands there,
    /// even one made at the same moment) and opens it.
    pub fn create(folder: &Path, name: &str) -> Result<Self, Error> {
        std::fs::create_dir_all(folder)?;
        let mut doc = Document::new(name);
        let path = publish(folder, name, &mut doc)?;
        Ok(Self::with(path, doc))
    }

    /// A storyboard read off the main thread (`Document::load`), opened.
    pub fn loaded(path: PathBuf, doc: Document) -> Self {
        Self::with(path, doc)
    }

    fn with(path: PathBuf, mut doc: Document) -> Self {
        // The file's name is the board's, as Home and the strip show it
        // (Finder's ":" reads as "/"): a file renamed in Finder names it.
        if let Some(shown) = path.file_stem().map(|s| s.to_string_lossy().replace(':', "/"))
            && !shown.trim().is_empty()
        {
            doc.name = shown;
        }
        let writes = Arc::new(Mutex::new(Disk { path: Some(path.clone()), version: 1 }));
        Self {
            path,
            doc: Arc::new(doc),
            history: History::new(UNDO_DEPTH),
            version: 1,
            saved: 1,
            saving: None,
            failed: None,
            writes,
            copies: 0,
            stamp: None,
        }
    }

    pub fn doc(&self) -> &Document {
        &self.doc
    }

    /// The document as it stands, to paint or read off the main thread.
    pub fn shared(&self) -> Arc<Document> {
        self.doc.clone()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> &str {
        &self.doc.name
    }

    /// Where the storyboard keeps the pictures it makes and is given, and
    /// the videos it downloads: a folder beside its file, named for the
    /// file ("Opening Media" beside "Opening.pmstoryboard"). Named for the
    /// file rather than the board, so a "/" in the board's name (a ":" in
    /// the file's) never makes folders of its own or leads elsewhere.
    pub fn media_folder(&self) -> PathBuf {
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        self.path.with_file_name(format!("{stem} Media"))
    }

    /// Bumped by every change.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whole copies of the document made so far (see the field).
    pub fn copies(&self) -> u64 {
        self.copies
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// The last write's failure, until a write succeeds.
    pub fn save_error(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Applies `ops`, all or none (the error says which op and why), as one
    /// undo step; edits made with the same `coalesce` key in a row (one
    /// drag) stay one step until [`Board::seal`].
    pub fn apply(
        &mut self,
        ops: &[Op],
        author: Author,
        coalesce: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<Change, Error> {
        if ops.is_empty() {
            return Ok(Change::default());
        }
        // A rename (an agent's) names the file too, as the bar's Rename
        // does, and is no undo step: the board and its file never part.
        let rename = ops.iter().rev().find_map(|op| match op {
            Op::Rename { name } => Some(name.clone()),
            _ => None,
        });
        if rename.as_ref().is_some_and(|name| name.trim().is_empty()) {
            return Err(Error::Invalid(vec!["a storyboard needs a name".into()]));
        }
        let rest: Vec<Op> = ops.iter().filter(|op| !matches!(op, Op::Rename { .. })).cloned().collect();
        if let Some(name) = rename {
            // All or nothing: the file is renamed only for edits that apply.
            if !rest.is_empty() {
                (*self.doc).clone().apply(&rest)?;
            }
            self.rename(&name, cx)?;
        }
        if rest.is_empty() {
            return Ok(Change::default());
        }
        let change = self.doc_mut().apply(&rest)?;
        self.history.record(&change, coalesce);
        self.changed(&change, author, cx);
        Ok(change)
    }

    /// Ends a coalescing step: the next edit is a step of its own.
    pub fn seal(&mut self) {
        self.history.seal();
    }

    /// Steps back one edit. Whether there was one.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> Result<bool, Error> {
        let Some(change) = self.history.undo(doc_mut(&mut self.doc, &mut self.copies, &mut self.stamp))? else {
            return Ok(false);
        };
        self.changed(&change, Author::Person, cx);
        Ok(true)
    }

    /// Steps forward again after an undo. Whether there was one.
    pub fn redo(&mut self, cx: &mut Context<Self>) -> Result<bool, Error> {
        let Some(change) = self.history.redo(doc_mut(&mut self.doc, &mut self.copies, &mut self.stamp))? else {
            return Ok(false);
        };
        self.changed(&change, Author::Person, cx);
        Ok(true)
    }

    /// Where the canvas looked when it last moved: kept with the file (no
    /// undo step), so the board opens where it was left.
    pub fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        if self.doc.view == view {
            return;
        }
        self.doc_mut().view = view;
        self.version += 1;
        self.schedule_save(cx);
    }

    /// Applies `ops` that finish something already on the board, such as a
    /// YouTube download landing (its title, its file): saved and shown like
    /// any edit, but no undo step. Undo takes back the edit that started it,
    /// and redo brings the element back as it landed.
    pub fn settle(&mut self, ops: &[Op], author: Author, cx: &mut Context<Self>) -> Result<Change, Error> {
        if ops.is_empty() {
            return Ok(Change::default());
        }
        let change = self.settle_ops(ops)?;
        self.changed(&change, author, cx);
        Ok(change)
    }

    /// The document's part of [`Board::settle`]: the ops, with no step.
    fn settle_ops(&mut self, ops: &[Op]) -> Result<Change, Error> {
        self.doc_mut().apply(ops)
    }

    /// Renames the storyboard and its file (in the same folder). Not an undo
    /// step: the file's name follows the board's. An empty name, or the one
    /// it has, changes nothing.
    pub fn rename(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), Error> {
        if name.trim().is_empty() {
            return Ok(());
        }
        let (path, name) = renamed(&self.path, name);
        if path == self.path && name == self.doc.name {
            return Ok(());
        }
        self.move_file(path)?;
        self.doc_mut().name = name;
        self.version += 1;
        self.schedule_save(cx);
        cx.emit(Event::Renamed);
        cx.notify();
        Ok(())
    }

    /// The file's part of [`Board::rename`]: moved to `path` once no write
    /// is under way, and written only there from then on, so no save brings
    /// the old name back.
    fn move_file(&mut self, path: PathBuf) -> Result<(), Error> {
        if path != self.path {
            let mut disk = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
            std::fs::rename(&self.path, &path)?;
            if let Some(file) = disk.path.as_mut() {
                *file = path.clone();
            }
        }
        self.path = path;
        Ok(())
    }

    /// Writes now when anything waits to be written (the window closing).
    pub fn flush(&mut self) -> Result<(), Error> {
        self.saving = None;
        if self.saved == self.version {
            return Ok(());
        }
        let lock = self.writes.clone();
        let mut disk = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if disk.path.is_none() {
            return Ok(());
        }
        let (modified, text) = self.doc.to_json_now();
        Document::write_text(&self.path, &text)?;
        disk.version = self.version;
        drop(disk);
        self.saved = self.version;
        self.failed = None;
        self.stamp(modified);
        Ok(())
    }

    /// Forgets what waits to be written: the file stays as it was last
    /// written, and closing the board writes nothing (an edit whose save
    /// failed, given up).
    pub fn discard(&mut self) {
        self.saving = None;
        self.saved = self.version;
    }

    /// Lets go of the file (it is going to the Trash): what waits to be
    /// written is written first, a write already under way finishes, and
    /// then nothing writes the file again. Later edits stay in memory.
    pub fn release(&mut self) -> Result<(), Error> {
        self.flush()?;
        self.writes.lock().unwrap_or_else(PoisonError::into_inner).path = None;
        Ok(())
    }

    fn changed(&mut self, change: &Change, author: Author, cx: &mut Context<Self>) {
        self.version += 1;
        self.schedule_save(cx);
        cx.emit(Event::Changed {
            touched: change.touched.clone(),
            created: change.created.clone(),
            removed: change.removed.clone(),
            author,
        });
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            // The document as it stands, shared (not copied): turned into
            // text off the main thread and let go before the disk write, so
            // an edit meanwhile rarely has to copy it.
            let Ok(Some((doc, path, version, writes))) = this.update(cx, |b, _| {
                (b.saved != b.version).then(|| (b.doc.clone(), b.path.clone(), b.version, b.writes.clone()))
            }) else {
                return;
            };
            let result = cx.background_spawn(async move { (write(doc, &path, version, &writes), path) }).await;
            let _ = this.update(cx, |b, cx| match result {
                (Ok(Some(modified)), path) if path == b.path => {
                    b.saved = b.saved.max(version);
                    b.stamp(modified);
                    if b.failed.take().is_some() {
                        cx.emit(Event::Saved);
                        cx.notify();
                    }
                }
                (Ok(_), _) => {}
                (Err(e), _) => {
                    let message = e.to_string();
                    b.failed = Some(message.clone());
                    cx.emit(Event::SaveFailed(message));
                    cx.notify();
                }
            });
        }));
    }
}

impl Board {
    /// The document to change (see [`doc_mut`]).
    fn doc_mut(&mut self) -> &mut Document {
        doc_mut(&mut self.doc, &mut self.copies, &mut self.stamp)
    }

    /// Stamps the document `modified` as a write left it: now, when
    /// nothing else holds it, else with the next edit (never a copy).
    fn stamp(&mut self, modified: String) {
        match Arc::get_mut(&mut self.doc) {
            Some(doc) => doc.modified = modified,
            None => self.stamp = Some(modified),
        }
    }
}

/// The document to change, copied first (and counted) while something
/// else still holds it, with a write's stamp still waiting written in.
fn doc_mut<'a>(doc: &'a mut Arc<Document>, copies: &mut u64, stamp: &mut Option<String>) -> &'a mut Document {
    if Arc::strong_count(doc) > 1 || Arc::weak_count(doc) > 0 {
        *copies += 1;
    }
    let doc = Arc::make_mut(doc);
    if let Some(modified) = stamp.take() {
        doc.modified = modified;
    }
    doc
}

/// A board that closes with a change still waiting to be written (its
/// page or window closed within the autosave's moment) writes it first.
impl Drop for Board {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            eprintln!("A storyboard couldn’t be written as it closed: {e}");
        }
    }
}

/// A save's write, off the main thread: `doc`, the board at `version`, as
/// the file's text, written to `path` once no other write or rename is
/// under way. The stamp it was written with, or nothing when it has nothing
/// to write: the file was renamed meanwhile (the rename saves the board
/// again) or let go of, or a later version is written there already (the
/// board closed meanwhile and wrote it).
fn write(doc: Arc<Document>, path: &Path, version: u64, writes: &Mutex<Disk>) -> Result<Option<String>, Error> {
    let mut disk = writes.lock().unwrap_or_else(PoisonError::into_inner);
    if disk.path.as_deref() != Some(path) || disk.version >= version {
        return Ok(None);
    }
    let (modified, text) = doc.to_json_now();
    drop(doc);
    Document::write_text(path, &text)?;
    disk.version = version;
    Ok(Some(modified))
}

/// `name` in `folder` as a storyboard file, numbered past any file of
/// that name already there: the path and the name it ends up with.
pub fn free_name(folder: &Path, name: &str) -> (PathBuf, String) {
    names(name)
        .map(|name| (file_named(folder, &name), name))
        .find(|(path, _)| !path.exists())
        .expect("a free name")
}

/// The names a storyboard named `name` takes, in turn: `name` itself
/// (without the extension; "Untitled Storyboard" when it is empty), then
/// "`name` 2", "`name` 3" ….
fn names(name: &str) -> impl Iterator<Item = String> {
    let ext = pm_storyboard::EXTENSION;
    let base = name.trim().trim_end_matches(&format!(".{ext}")).to_string();
    let base = if base.is_empty() { "Untitled Storyboard".to_string() } else { base };
    std::iter::once(base.clone()).chain((2..).map(move |n| format!("{base} {n}")))
}

/// Writes `doc` into `folder` as a new storyboard file under the first of
/// `name`'s free names ([`free_name`]'s), named for it and stamped. The
/// file is made only where none stands, so storyboards made at once (New
/// in two windows, one board duplicated twice) never share one: the one
/// that finds its name taken takes the next. Where it went.
fn publish(folder: &Path, name: &str, doc: &mut Document) -> Result<PathBuf, Error> {
    for name in names(name).filter(|name| !file_named(folder, name).exists()) {
        let path = file_named(folder, &name);
        doc.name = name;
        match doc.save_new(&path) {
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            saved => return saved.map(|()| path),
        }
    }
    unreachable!("a storyboard's names never run out")
}

/// The storyboard file named `name` in `folder`. A "/" in the name is a
/// ":" in the file's, as Finder writes it (and shows it as "/" again).
fn file_named(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{}.{}", name.replace('/', ":"), pm_storyboard::EXTENSION))
}

/// Where the storyboard at `path` goes when it is named `name`, and the
/// name it gets: beside it, numbered past any other file of that name, but
/// never past itself (its own name in another case, on a volume that
/// ignores case, is still its own).
pub fn renamed(path: &Path, name: &str) -> (PathBuf, String) {
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let ext = pm_storyboard::EXTENSION;
    let base = name.trim().trim_end_matches(&format!(".{ext}")).trim().to_string();
    let wanted = file_named(&folder, &base);
    if !base.is_empty() && (wanted == path || same_file(&wanted, path)) {
        return (wanted, base);
    }
    free_name(&folder, &base)
}

/// Whether two paths name one file.
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Duplicate: a copy of the storyboard at `path` beside it, a storyboard of
/// its own ("<name> copy", numbered when that is taken; a new id; created
/// now), written before it is returned. Read and write off the main thread.
pub fn duplicate(doc: &Document, path: &Path) -> Result<(PathBuf, Document), Error> {
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().replace(':', "/"));
    let name = format!("{} copy", stem.unwrap_or_else(|| doc.name.clone()));
    let fresh = Document::new(name.as_str());
    let mut copy = doc.clone();
    copy.id = fresh.id;
    copy.created = fresh.created;
    let path = publish(&folder, &name, &mut copy)?;
    Ok((path, copy))
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn a_storyboard_renamed_to_its_own_name_keeps_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = free_name(dir.path(), "Opening");
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(renamed(&path, " Opening "), (path.clone(), "Opening".to_owned()));
        assert_eq!(renamed(&path, "Opening.pmstoryboard").0, path);
        // Another file's name is numbered past it.
        std::fs::write(free_name(dir.path(), "Ending").0, "{}").unwrap();
        assert_eq!(renamed(&path, "Ending").1, "Ending 2");
        // A "/" is written as Finder writes it.
        assert_eq!(
            renamed(&path, "Act 1/2"),
            (dir.path().join("Act 1:2.pmstoryboard"), "Act 1/2".to_owned())
        );
        // Its own name in capitals, where the volume ignores case (as a
        // Mac's does), is still its own file.
        let capitals = dir.path().join("OPENING.pmstoryboard");
        if capitals.exists() {
            assert_eq!(renamed(&path, "OPENING"), (capitals, "OPENING".to_owned()));
        }
    }

    #[test]
    fn a_duplicate_is_a_storyboard_of_its_own_beside_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = free_name(dir.path(), "Opening");
        let mut doc = Document::new("Opening");
        doc.save(&path).unwrap();
        let (copy, made) = duplicate(&doc, &path).unwrap();
        assert_eq!(copy, dir.path().join("Opening copy.pmstoryboard"));
        assert_eq!(made.name, "Opening copy");
        assert_ne!(made.id, doc.id);
        assert_eq!(Document::load(&copy).unwrap().id, made.id);
        // A second one is numbered.
        let (again, made) = duplicate(&doc, &path).unwrap();
        assert_eq!(again, dir.path().join("Opening copy 2.pmstoryboard"));
        assert_eq!(made.name, "Opening copy 2");
    }

    #[test]
    fn a_released_board_never_writes_its_file_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut board = Board::create(dir.path(), "Opening").unwrap();
        let path = board.path().to_owned();
        // What waits to be written is written as it lets go.
        Arc::make_mut(&mut board.doc).name = "Waiting".into();
        board.version += 1;
        board.release().unwrap();
        assert_eq!(Document::load(&path).unwrap().name, "Waiting");
        // The file goes to the Trash: no later edit, flush or close brings it back.
        std::fs::remove_file(&path).unwrap();
        Arc::make_mut(&mut board.doc).name = "Later".into();
        board.version += 1;
        board.flush().unwrap();
        drop(board);
        assert!(!path.exists());
    }

    #[test]
    fn a_storyboard_renamed_while_it_saves_leaves_no_copy_under_its_old_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut board = Board::create(dir.path(), "Opening").unwrap();
        let id = board.doc().id;
        let files = || {
            let mut names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name()).collect();
            names.sort();
            names
        };
        // A save took the board after an edit, and its write gets its turn
        // only after the board is renamed: it writes nothing.
        Arc::make_mut(&mut board.doc).name = "Edited".into();
        board.version += 1;
        let (doc, path, version, writes) = (board.shared(), board.path().to_owned(), board.version, board.writes.clone());
        board.move_file(dir.path().join("Middle.pmstoryboard")).unwrap();
        let written = write(doc, &path, version, &writes).unwrap();
        assert_eq!(files(), ["Middle.pmstoryboard"]);
        assert_eq!(written, None);
        // A write under way as the board is renamed finishes first, and the
        // file it wrote is the one that moves.
        let (doc, path, writes) = (board.shared(), board.path().to_owned(), board.writes.clone());
        let (writing, started) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let _turn = writes.lock().unwrap_or_else(PoisonError::into_inner);
            writing.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            doc.write(&path).unwrap();
        });
        started.recv().unwrap();
        board.move_file(dir.path().join("Ending.pmstoryboard")).unwrap();
        writer.join().unwrap();
        assert_eq!(files(), ["Ending.pmstoryboard"]);
        assert_eq!(Document::load(board.path()).unwrap().id, id);
        // Later writes go to the new name.
        Arc::make_mut(&mut board.doc).name = "Ending".into();
        board.version += 1;
        board.flush().unwrap();
        assert_eq!(files(), ["Ending.pmstoryboard"]);
        assert_eq!(Document::load(board.path()).unwrap().name, "Ending");
    }

    #[test]
    fn a_save_that_waited_its_turn_never_writes_over_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut board = Board::create(dir.path(), "Opening").unwrap();
        let path = board.path().to_owned();
        // An autosave takes the board as it stands after an edit, and its
        // write waits for its turn...
        Arc::make_mut(&mut board.doc).name = "Edited".into();
        board.version += 1;
        let (doc, version, writes) = (board.shared(), board.version, board.writes.clone());
        // ...while the person edits again and closes the board, which
        // writes the later edit.
        Arc::make_mut(&mut board.doc).name = "Edited again".into();
        board.version += 1;
        board.flush().unwrap();
        // Its turn comes: it writes nothing, and the later edit stays.
        assert_eq!(write(doc, &path, version, &writes).unwrap(), None);
        assert_eq!(Document::load(&path).unwrap().name, "Edited again");
    }

    #[test]
    fn storyboards_made_at_once_never_share_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let original = Board::create(dir.path(), "Opening").unwrap();
        let (doc, path) = (original.shared(), original.path().to_owned());
        // New in some windows and Duplicate in others, all at the same moment.
        let start = std::sync::Barrier::new(16);
        let made: Vec<(PathBuf, Id)> = std::thread::scope(|s| {
            let making: Vec<_> = (0..16)
                .map(|n| {
                    let (start, dir, doc, path) = (&start, dir.path(), doc.clone(), path.clone());
                    s.spawn(move || {
                        start.wait();
                        if n % 2 == 0 {
                            let board = Board::create(dir, "Untitled Storyboard").unwrap();
                            (board.path().to_owned(), board.doc().id)
                        } else {
                            let (path, copy) = duplicate(&doc, &path).unwrap();
                            (path, copy.id)
                        }
                    })
                })
                .collect();
            making.into_iter().map(|m| m.join().unwrap()).collect()
        });
        // Each has a file of its own, and the file holds it.
        let paths: std::collections::HashSet<_> = made.iter().map(|(path, _)| path).collect();
        assert_eq!(paths.len(), made.len());
        for (path, id) in &made {
            assert_eq!(Document::load(path).unwrap().id, *id);
        }
    }

    #[test]
    fn a_boards_media_stays_in_one_folder_beside_it_whatever_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let media = |file: &str| Board::loaded(dir.path().join(file), Document::new("Board")).media_folder();
        // A plain name keeps the folder boards have always had.
        assert_eq!(media("Opening.pmstoryboard"), dir.path().join("Opening Media"));
        // Named "Client/Rough Cut": one folder, named as its file is.
        assert_eq!(media("Client:Rough Cut.pmstoryboard"), dir.path().join("Client:Rough Cut Media"));
        // A name that starts with "/", or climbs, stays beside the board.
        assert_eq!(media(":Users.pmstoryboard"), dir.path().join(":Users Media"));
        assert_eq!(media("..:..:Elsewhere.pmstoryboard"), dir.path().join("..:..:Elsewhere Media"));
    }

    #[test]
    fn a_board_is_named_by_its_file() {
        let dir = tempfile::tempdir().unwrap();
        // Renamed in Finder: the file's name wins over the one written in it.
        let board = Board::loaded(dir.path().join("Studio B-Roll.pmstoryboard"), Document::new("Studio Session"));
        assert_eq!(board.name(), "Studio B-Roll");
        let board = Board::loaded(dir.path().join("Act 1:2.pmstoryboard"), Document::new("Act"));
        assert_eq!(board.name(), "Act 1/2");
    }

    #[test]
    fn free_names_number_past_files_that_stand_there() {
        let dir = tempfile::tempdir().unwrap();
        let (first, name) = free_name(dir.path(), "Untitled Storyboard");
        assert_eq!(name, "Untitled Storyboard");
        std::fs::write(&first, "{}").unwrap();
        let (second, name) = free_name(dir.path(), "Untitled Storyboard");
        assert_eq!(name, "Untitled Storyboard 2");
        assert_ne!(first, second);
        assert_eq!(free_name(dir.path(), "  ").1, "Untitled Storyboard 2");
    }

    #[test]
    fn a_settled_download_is_no_undo_step_and_redo_brings_it_back_as_it_landed() {
        use pm_storyboard::{Download, Element, Kind, Youtube};
        let dir = tempfile::tempdir().unwrap();
        let mut board = Board::loaded(dir.path().join("Board.pmstoryboard"), Document::new("Board"));
        let id = board.doc.fresh_id();
        let video = Youtube {
            url: "https://youtu.be/aqz-KE-bpKQ".into(),
            video: "aqz-KE-bpKQ".into(),
            download: Download::Downloading,
            ..Default::default()
        };
        let element = Element::new(id, 0., 0., 480., 270., Kind::Youtube(video));
        let pasted = Arc::make_mut(&mut board.doc).apply(&[Op::Add { element, index: None }]).unwrap();
        board.history.record(&pasted, None);
        let mut set = serde_json::Map::new();
        set.insert("title".into(), "Big Buck Bunny".into());
        set.insert("thumbnail".into(), "/Board Media/aqz-KE-bpKQ.jpg".into());
        set.insert("download".into(), "ready".into());
        let landed = board.settle_ops(&[Op::Update { id, set }]).unwrap();
        assert_eq!(landed.touched, vec![id]);
        let landed_as = |board: &Board| match board.doc.element(id).map(|e| &e.kind) {
            Some(Kind::Youtube(k)) => Some((k.download, k.title.clone(), k.thumbnail.clone())),
            _ => None,
        };
        let expected = Some((
            Download::Ready,
            Some("Big Buck Bunny".to_string()),
            Some("/Board Media/aqz-KE-bpKQ.jpg".to_string()),
        ));
        assert_eq!(landed_as(&board), expected);
        // Undo takes back the paste: the landing was no step of its own.
        board.history.undo(Arc::make_mut(&mut board.doc)).unwrap().unwrap();
        assert!(board.doc.element(id).is_none());
        assert!(!board.history.can_undo());
        // Redo brings the element back as it landed, not waiting to download.
        board.history.redo(Arc::make_mut(&mut board.doc)).unwrap().unwrap();
        assert_eq!(landed_as(&board), expected);
    }
}
