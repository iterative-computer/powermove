//! One open storyboard: its document, the file it lives in, undo and redo,
//! and saving. The canvas and the agent change it only through
//! [`Board::apply`]: one call is one undo step, written to disk a moment
//! later (atomically, off the main thread). A storyboard never asks to be
//! saved.
use gpui::*;
use pm_storyboard::{Change, Document, Error, History, Id, Op, View};

use std::{
    path::{Path, PathBuf},
    sync::Arc,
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
}

impl EventEmitter<Event> for Board {}

impl Board {
    /// Reads the storyboard at `path`.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let doc = Document::load(path)?;
        Ok(Self::with(path.to_path_buf(), doc))
    }

    /// Writes a new, empty storyboard into `folder` named `name` (or
    /// "`name` 2", "`name` 3" … when a file of that name stands there)
    /// and opens it.
    pub fn create(folder: &Path, name: &str) -> Result<Self, Error> {
        std::fs::create_dir_all(folder)?;
        let (path, name) = free_name(folder, name);
        let mut doc = Document::new(name);
        doc.save(&path)?;
        Ok(Self::with(path, doc))
    }

    /// A storyboard read off the main thread (`Document::load`), opened.
    pub fn loaded(path: PathBuf, doc: Document) -> Self {
        Self::with(path, doc)
    }

    fn with(path: PathBuf, doc: Document) -> Self {
        Self {
            path,
            doc: Arc::new(doc),
            history: History::new(UNDO_DEPTH),
            version: 1,
            saved: 1,
            saving: None,
            failed: None,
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

    /// Bumped by every change.
    pub fn version(&self) -> u64 {
        self.version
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
        let change = Arc::make_mut(&mut self.doc).apply(ops)?;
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
        let Some(change) = self.history.undo(Arc::make_mut(&mut self.doc))? else {
            return Ok(false);
        };
        self.changed(&change, Author::Person, cx);
        Ok(true)
    }

    /// Steps forward again after an undo. Whether there was one.
    pub fn redo(&mut self, cx: &mut Context<Self>) -> Result<bool, Error> {
        let Some(change) = self.history.redo(Arc::make_mut(&mut self.doc))? else {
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
        Arc::make_mut(&mut self.doc).view = view;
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
        Arc::make_mut(&mut self.doc).apply(ops)
    }

    /// Renames the storyboard and its file (in the same folder). Not an undo
    /// step: the file's name follows the board's.
    pub fn rename(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), Error> {
        let name = name.trim();
        if name.is_empty() || name == self.doc.name {
            return Ok(());
        }
        let folder = self.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let (path, name) = free_name(&folder, name);
        std::fs::rename(&self.path, &path)?;
        self.path = path;
        Arc::make_mut(&mut self.doc).name = name;
        self.version += 1;
        self.schedule_save(cx);
        cx.emit(Event::Renamed);
        cx.notify();
        Ok(())
    }

    /// Writes now when anything waits to be written (the window closing).
    pub fn flush(&mut self) -> Result<(), Error> {
        self.saving = None;
        if self.saved == self.version {
            return Ok(());
        }
        let result = Arc::make_mut(&mut self.doc).save(&self.path);
        if result.is_ok() {
            self.saved = self.version;
            self.failed = None;
        }
        result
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
            let Ok(Some((mut doc, path, version))) = this.update(cx, |b, _| {
                (b.saved != b.version).then(|| ((*b.doc).clone(), b.path.clone(), b.version))
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move {
                    let result = doc.save(&path);
                    (result.map(|()| doc.modified.clone()), path)
                })
                .await;
            let _ = this.update(cx, |b, cx| match result {
                (Ok(modified), path) if path == b.path => {
                    b.saved = b.saved.max(version);
                    Arc::make_mut(&mut b.doc).modified = modified;
                    if b.failed.take().is_some() {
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

/// A board that closes with a change still waiting to be written (its
/// page or window closed within the autosave's moment) writes it first.
impl Drop for Board {
    fn drop(&mut self) {
        if let Err(e) = self.flush() {
            eprintln!("A storyboard couldn’t be written as it closed: {e}");
        }
    }
}

/// `name` in `folder` as a storyboard file, numbered past any file of
/// that name already there: the path and the name it ends up with.
pub fn free_name(folder: &Path, name: &str) -> (PathBuf, String) {
    let ext = pm_storyboard::EXTENSION;
    let base = name.trim().trim_end_matches(&format!(".{ext}")).to_string();
    let base = if base.is_empty() { "Untitled Storyboard".to_string() } else { base };
    let taken = |name: &str| folder.join(format!("{name}.{ext}")).exists();
    if !taken(&base) {
        return (folder.join(format!("{base}.{ext}")), base);
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .map(|name| (folder.join(format!("{name}.{ext}")), name))
        .expect("a free name")
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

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
