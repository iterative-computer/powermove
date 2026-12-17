//! The app's open Powermove Storyboards, one `Board` per file. Every canvas
//! showing a storyboard and every agent reading or editing it go through
//! that board, so a file has one writer, an agent's edit shows at once in
//! the canvas, and both are saved the same way. Agents reach the boards from
//! MCP workers through [`Agents`], which runs each call on the main thread,
//! and see a board as a picture a window paints offscreen.
use gpui::*;
use pm_mcp::storyboard::{self as api, StoryboardHost};
use pm_storyboard::{Document, Op};
use pm_storyboard_view::{
    Board,
    board::Author,
    camera::Rect,
    snapshot::{self, Pictures, Subject},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Weak, mpsc},
    time::Duration,
};

/// How long an agent's call waits for the main thread.
const WAIT: Duration = Duration::from_secs(30);
/// How long an agent waits for a picture (its images decode first).
const PICTURE_WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Store {
    /// The open boards, the one shown last first.
    boards: Vec<WeakEntity<Board>>,
    /// Pictures agents wait for, painted by the next window that paints.
    pictures: Vec<PictureCall>,
    painter: Option<(Entity<Pictures>, Subscription)>,
}
impl Global for Store {}

struct PictureCall {
    doc: Arc<Document>,
    rect: Rect,
    pixels: (u32, u32),
    margin: Option<f64>,
    reply: mpsc::SyncSender<pm_mcp::Result<api::View>>,
    receiving: Weak<()>,
}

impl PictureCall {
    fn wanted(&self) -> bool {
        self.receiving.strong_count() > 0
    }
}

pub(crate) struct PictureAnswer {
    receiver: mpsc::Receiver<pm_mcp::Result<api::View>>,
    _receiving: Arc<()>,
}

impl PictureAnswer {
    pub(crate) fn recv_timeout(self, timeout: Duration) -> Result<pm_mcp::Result<api::View>, mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }
}

/// The open boards, the one shown last first.
pub(crate) fn open_boards(cx: &App) -> Vec<Entity<Board>> {
    cx.try_global::<Store>()
        .map(|s| s.boards.iter().filter_map(WeakEntity::upgrade).collect())
        .unwrap_or_default()
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The board open for the file at `path`.
pub(crate) fn find(path: &Path, cx: &App) -> Option<Entity<Board>> {
    open_boards(cx)
        .into_iter()
        .find(|b| same_file(b.read(cx).path(), path))
}

/// What says the file at `path` changed: when it was written, its length
/// and which file it is (a save replaces it). None when it isn't there.
pub(crate) fn file_stamp(path: &Path) -> Option<(std::time::SystemTime, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len(), meta.ino()))
}

/// `board`, open: the board already open for its file when there is one.
pub(crate) fn adopt(board: Board, cx: &mut App) -> Entity<Board> {
    if let Some(open) = find(board.path(), cx) {
        return open;
    }
    let entity = cx.new(|_| board);
    let store = cx.default_global::<Store>();
    store.boards.retain(|b| b.upgrade().is_some());
    store.boards.push(entity.downgrade());
    entity
}

/// `board` came forward (its page showed): an agent naming no board means it.
pub(crate) fn bring_forward(board: &Entity<Board>, cx: &mut App) {
    let store = cx.default_global::<Store>();
    store
        .boards
        .retain(|b| b.upgrade().is_some_and(|b| b.entity_id() != board.entity_id()));
    store.boards.insert(0, board.downgrade());
}

/// `board` let go of its file (it went to the Trash): agents no longer find
/// it, and whatever names the file next reads it afresh.
pub(crate) fn forget(board: &Entity<Board>, cx: &mut App) {
    let store = cx.default_global::<Store>();
    store
        .boards
        .retain(|b| b.upgrade().is_some_and(|b| b.entity_id() != board.entity_id()));
}

/// Writes every open board's waiting changes now (quitting): what couldn't be
/// written, one sentence each.
pub(crate) fn flush_all(cx: &mut App) -> Vec<String> {
    open_boards(cx)
        .into_iter()
        .filter_map(|board| {
            board.update(cx, |b, _| {
                b.flush()
                    .err()
                    .map(|e| format!("“{}” couldn’t be written: {e}", b.name()))
            })
        })
        .collect()
}

/// Asks for a picture of `rect` of `doc`, `pixels` in size: the next window
/// that paints draws it offscreen, and the answer arrives on the receiver.
fn ask_picture(
    doc: Arc<Document>,
    rect: Rect,
    pixels: (u32, u32),
    margin: Option<f64>,
    cx: &mut App,
) -> PictureAnswer {
    let (reply, receiver) = mpsc::sync_channel(1);
    let receiving = Arc::new(());
    cx.default_global::<Store>().pictures.push(PictureCall { doc, rect, pixels, margin, reply, receiving: Arc::downgrade(&receiving) });
    cx.refresh_windows();
    PictureAnswer { receiver, _receiving: receiving }
}

/// A picture of everything on `doc`, `width` pixels wide, as an agent sees
/// it (Home's thumbnails, the card Create Project attaches). Wait for it off
/// the main thread.
pub(crate) fn picture(doc: Arc<Document>, width: u32, cx: &mut App) -> PictureAnswer {
    let rect = snapshot::subject(&doc, &Subject::Board).unwrap_or_default();
    let pixels = snapshot::pixels(&rect, width);
    ask_picture(doc, rect, pixels, None, cx)
}

/// The least of the canvas a card's picture shows, so a board with little
/// on it reads as a board and not as a close-up of one note.
const CARD_LEAST: f64 = 960.;

/// Home's 16:9 picture, optionally framing a note group with its own inset.
/// Wait for it off the main thread.
pub(crate) fn thumbnail(doc: Arc<Document>, width: u32, crop: Option<(Rect, f64)>, cx: &mut App) -> PictureAnswer {
    let (rect, margin) = match crop {
        Some((group, margin)) => (group, Some(margin)),
        None => (card(snapshot::subject(&doc, &Subject::Board).unwrap_or_default()), None),
    };
    let pixels = snapshot::pixels(&Rect::new(0., 0., 16., 9.), width);
    ask_picture(doc, rect, pixels, margin, cx)
}

/// `content` grown about its centre to a card's 16:9 shape, at least
/// [`CARD_LEAST`] wide.
fn card(content: Rect) -> Rect {
    let w = content.w.max(content.h * 16. / 9.).max(CARD_LEAST);
    let h = w * 9. / 16.;
    Rect::new(content.x + (content.w - w) / 2., content.y + (content.h - h) / 2., w, h)
}

/// What paints the pictures agents wait for, while any wait: a window's
/// frame paints them offscreen.
pub(crate) fn offscreen(cx: &App) -> Option<AnyElement> {
    let waiting = cx.try_global::<Store>().is_some_and(|s| !s.pictures.is_empty());
    waiting.then(|| {
        canvas(|_, _, _| (), |_, _, window, cx| paint_pictures(window, cx))
            .absolute()
            .size(px(1.))
            .into_any_element()
    })
}

fn paint_pictures(window: &mut Window, cx: &mut App) {
    let mut calls = std::mem::take(&mut cx.default_global::<Store>().pictures);
    calls.retain(PictureCall::wanted);
    if calls.is_empty() {
        return;
    }
    let painter = match cx.global::<Store>().painter.as_ref() {
        Some((painter, _)) => painter.clone(),
        None => {
            let painter = cx.new(|_| Pictures::default());
            // Each image a waiting picture asked for paints it again.
            let watch = cx.observe(&painter, |_, cx| cx.refresh_windows());
            cx.global_mut::<Store>().painter = Some((painter.clone(), watch));
            painter
        }
    };
    let mut waiting = Vec::new();
    for call in calls {
        if !call.wanted() {
            continue;
        }
        let painted = painter.update(cx, |p, cx| match call.margin {
            Some(margin) => p.paint_with_margin(&call.doc, &call.rect, call.pixels, margin, window, cx),
            None => p.paint(&call.doc, &call.rect, call.pixels, window, cx),
        });
        if !call.wanted() {
            continue;
        }
        match painted {
            Ok(Some((picture, covers))) => {
                std::thread::spawn(move || {
                    let _ = call.reply.send(read_back(picture, covers));
                });
            }
            Ok(None) => waiting.push(call),
            Err(e) => {
                let _ = call.reply.send(Err(pm_mcp::Error::invalid(format!(
                    "The storyboard couldn’t be pictured: {e}"
                ))));
            }
        }
    }
    cx.global_mut::<Store>().pictures.extend(waiting);
}

/// A picture's pixels, read back off the main thread once the GPU has drawn
/// it, as a PNG.
fn read_back(picture: GpuSnapshot, covers: Rect) -> pm_mcp::Result<api::View> {
    let texture = &picture.texture;
    let (w, h) = (texture.width(), texture.height());
    let row = w * 4;
    let device = texture.device();
    let queue = device.new_command_queue();
    let command = queue.new_command_buffer();
    command.encode_wait_for_event(&picture.event, picture.value);
    let buffer = device.new_buffer(row * h, metal::MTLResourceOptions::StorageModeShared);
    let blit = command.new_blit_command_encoder();
    blit.copy_from_texture_to_buffer(
        texture,
        0,
        0,
        metal::MTLOrigin { x: 0, y: 0, z: 0 },
        metal::MTLSize { width: w, height: h, depth: 1 },
        &buffer,
        0,
        row,
        row * h,
        metal::MTLBlitOption::empty(),
    );
    blit.end_encoding();
    command.commit();
    command.wait_until_completed();
    let bytes = unsafe { std::slice::from_raw_parts(buffer.contents() as *const u8, (row * h) as usize) };
    let mut rgba = bytes.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let image = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| pm_mcp::Error::invalid("The storyboard’s picture came back the wrong size."))?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| pm_mcp::Error::invalid(format!("The storyboard’s picture couldn’t be encoded: {e}")))?;
    Ok(api::View {
        png,
        width: w as u32,
        height: h as u32,
        bounds: [covers.x, covers.y, covers.w, covers.h],
    })
}

/// Agents' way to the storyboards: each call runs on the main thread, where
/// the open boards live, and waits for its answer there.
#[derive(Clone)]
pub struct Agents {
    calls: async_channel::Sender<Call>,
    profile: PathBuf,
}

pub struct Call(Box<dyn FnOnce(&mut App) + Send>);

/// The agents' end, and the calls the main thread answers (`serve`).
pub fn channel(profile: PathBuf) -> (Agents, async_channel::Receiver<Call>) {
    let (calls, rx) = async_channel::unbounded();
    (Agents { calls, profile }, rx)
}

/// Answers agents' calls on the main thread for as long as the app runs.
pub fn serve(calls: async_channel::Receiver<Call>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(Call(call)) = calls.recv().await {
            cx.update(|cx| call(cx));
        }
    })
    .detach();
}

/// Where a board an agent named stands: open in the app, or only on disk.
enum Located {
    Open(Arc<Document>),
    File(PathBuf),
}

/// Which open board `board` means; `Ok(None)` when it names one that isn't
/// open.
fn open_match(board: &api::Board, cx: &App) -> pm_mcp::Result<Option<Entity<Board>>> {
    let boards = open_boards(cx);
    Ok(match board {
        api::Board::Frontmost => Some(boards.into_iter().next().ok_or_else(|| {
            api::not_found("No storyboard is open in Powermove. Open one, or name one with board.")
        })?),
        api::Board::Named(named) if Path::new(named).is_absolute() => {
            boards.into_iter().find(|b| same_file(b.read(cx).path(), Path::new(named)))
        }
        api::Board::Named(id) | api::Board::Linked { id, .. } => boards
            .into_iter()
            .find(|b| b.read(cx).doc().id.as_str() == id.as_str()),
    })
}

/// A storyboard file in the library folder.
pub(crate) struct Listed {
    pub(crate) path: PathBuf,
    pub(crate) id: String,
    pub(crate) name: String,
    /// When it was last saved, as the document says.
    pub(crate) modified: String,
    pub(crate) written: std::time::SystemTime,
}

/// The storyboard files in `folder`, the one written last first.
pub(crate) fn library(folder: &Path) -> Vec<Listed> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<Listed> = entries
        .filter_map(Result::ok)
        .filter_map(|e| listed(&e.path()))
        .collect();
    found.sort_by(|a, b| b.written.cmp(&a.written));
    found
}

/// The storyboard file at `path`, read only as far as its id, name and
/// date (the elements are skipped, not kept); none when it isn't one.
pub(crate) fn listed(path: &Path) -> Option<Listed> {
    #[derive(serde::Deserialize)]
    struct Header {
        format: String,
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        modified: String,
    }
    if !pm_services::entrypoints::is_storyboard(path) {
        return None;
    }
    let header: Header = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (header.format == "powermove.storyboard").then_some(())?;
    Some(Listed {
        written: std::fs::metadata(path).and_then(|m| m.modified()).ok()?,
        path: path.to_owned(),
        id: header.id,
        name: header.name,
        modified: header.modified,
    })
}

fn file_id(path: &Path) -> Option<String> {
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    value["id"].as_str().map(str::to_owned)
}

impl Agents {
    /// Runs `call` on the main thread and waits up to `limit` for its answer.
    fn on_main<T: Send + 'static>(
        &self,
        limit: Duration,
        call: impl FnOnce(&mut App) -> pm_mcp::Result<T> + Send + 'static,
    ) -> pm_mcp::Result<T> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.calls
            .send_blocking(Call(Box::new(move |cx| {
                let _ = reply.send(call(cx));
            })))
            .map_err(|_| pm_mcp::Error::invalid("Powermove is closing."))?;
        answer
            .recv_timeout(limit)
            .map_err(|_| pm_mcp::Error::invalid("Powermove took too long to answer about the storyboard. Try again."))?
    }

    /// The file a board that isn't open lives in.
    fn file(&self, board: &api::Board) -> pm_mcp::Result<PathBuf> {
        let by_id = |id: &str| {
            let folder = crate::document_paths::save_folder(&self.profile);
            library(&folder).into_iter().find(|f| f.id == id).map(|f| f.path)
        };
        match board {
            api::Board::Frontmost => Err(api::not_found(
                "No storyboard is open in Powermove. Open one, or name one with board.",
            )),
            api::Board::Named(named) if Path::new(named).is_absolute() => {
                let path = PathBuf::from(named);
                if path.is_file() {
                    Ok(path)
                } else {
                    Err(api::not_found(format!("There’s no storyboard at {named}.")))
                }
            }
            api::Board::Named(id) => by_id(id)
                .ok_or_else(|| api::not_found(format!("There’s no storyboard with the id {id} in the library."))),
            api::Board::Linked { id, path, name } => {
                if path.is_file() && file_id(path).as_deref() == Some(id.as_str()) {
                    return Ok(path.clone());
                }
                by_id(id).ok_or_else(|| {
                    api::not_found(format!(
                        "The storyboard “{name}” this project was made from isn’t at {} any more, and the library has no storyboard with its id.",
                        path.display()
                    ))
                })
            }
        }
    }

    /// The board as it stands: the open one's document, else its file's.
    fn locate(&self, board: &api::Board) -> pm_mcp::Result<Located> {
        let named = board.clone();
        let open = self.on_main(WAIT, move |cx| {
            Ok(open_match(&named, cx)?.map(|b| b.read(cx).shared()))
        })?;
        Ok(match open {
            Some(doc) => Located::Open(doc),
            None => Located::File(self.file(board)?),
        })
    }

    fn document(&self, board: &api::Board) -> pm_mcp::Result<Arc<Document>> {
        match self.locate(board)? {
            Located::Open(doc) => Ok(doc),
            Located::File(path) => Document::load(&path)
                .map(Arc::new)
                .map_err(|e| api::rejected(format!("This storyboard can’t be read: {e}"))),
        }
    }
}

impl StoryboardHost for Agents {
    fn list(&self) -> pm_mcp::Result<Value> {
        let open = self.on_main(WAIT, |cx| {
            Ok(open_boards(cx)
                .into_iter()
                .map(|b| {
                    let b = b.read(cx);
                    (b.doc().id.as_str().to_owned(), b.name().to_owned(), b.path().to_owned(), b.doc().modified.clone())
                })
                .collect::<Vec<_>>())
        })?;
        let mut boards: Vec<Value> = open
            .iter()
            .map(|(id, name, path, modified)| {
                json!({"id": id, "name": name, "path": path, "open": true, "modified": modified})
            })
            .collect();
        let folder = crate::document_paths::save_folder(&self.profile);
        for f in library(&folder) {
            if open.iter().any(|o| o.0 == f.id || same_file(&o.2, &f.path)) {
                continue;
            }
            boards.push(json!({"id": f.id, "name": f.name, "path": f.path, "open": false, "modified": f.modified}));
        }
        Ok(Value::Array(boards))
    }

    fn get(&self, board: &api::Board) -> pm_mcp::Result<Value> {
        Ok(self.document(board)?.to_value())
    }

    fn view(&self, board: &api::Board, target: &api::Target, width: Option<u32>) -> pm_mcp::Result<api::View> {
        let doc = self.document(board)?;
        let id = |id: &str| {
            id.parse::<pm_storyboard::Id>()
                .ok()
                .filter(|id| doc.element(*id).is_some())
                .ok_or_else(|| api::not_found(format!("There’s no element “{id}” on this storyboard.")))
        };
        let subject = match target {
            api::Target::Board => Subject::Board,
            api::Target::Frame(frame) => {
                let frame = id(frame)?;
                if !doc.element(frame).is_some_and(|e| e.is_frame()) {
                    return Err(api::rejected(format!(
                        "“{frame}” isn’t a frame. Use element for any other element."
                    )));
                }
                Subject::Element(frame)
            }
            api::Target::Element(element) => Subject::Element(id(element)?),
            api::Target::Region { x, y, w, h } => Subject::Region(Rect::new(*x, *y, *w, *h)),
        };
        let rect = snapshot::subject(&doc, &subject)
            .ok_or_else(|| api::not_found("That isn’t on this storyboard."))?;
        let pixels = snapshot::pixels(&rect, width.unwrap_or(snapshot::WIDTH));
        let answer = self.on_main(WAIT, move |cx| Ok(ask_picture(doc, rect, pixels, None, cx)))?;
        answer.recv_timeout(PICTURE_WAIT).map_err(|_| {
            pm_mcp::Error::invalid(
                "Powermove couldn’t draw the storyboard in time: no window drew a frame. Bring Powermove forward and try again.",
            )
        })?
    }

    fn edit(&self, board: &api::Board, ops: &[Value], author: &api::Author) -> pm_mcp::Result<Value> {
        let ops = Arc::new(
            Op::list_from_value(Value::Array(ops.to_vec())).map_err(|e| api::rejected(e.to_string()))?,
        );
        let undo = undo_name(&ops, &author.name);
        // An open board is found and edited in one go on the main thread, so
        // the board edited is the one named (or in front) as it's edited.
        let (named, first, label) = (board.clone(), ops.clone(), undo.clone());
        let done = self.on_main(WAIT, move |cx| {
            open_match(&named, cx)?
                .map(|board| apply_edit(&board, &first, false, label, cx))
                .transpose()
        })?;
        if let Some(done) = done {
            return Ok(done);
        }
        // It isn't open: its file, opened for the edit (unless a page has
        // opened it meanwhile).
        let path = self.file(board)?;
        self.on_main(WAIT, move |cx| match find(&path, cx) {
            Some(open) => apply_edit(&open, &ops, false, undo, cx),
            None => {
                let board = Board::open(&path).map_err(|e| api::rejected(format!("This storyboard can’t be read: {e}")))?;
                apply_edit(&adopt(board, cx), &ops, true, undo, cx)
            }
        })
    }
}

/// The Undo step an agent's `ops` make, by its name: none when they only
/// rename, since a rename names the file and is no Undo step.
fn undo_name(ops: &[Op], agent: &str) -> Option<String> {
    (!ops.iter().all(|op| matches!(op, Op::Rename { .. }))).then(|| format!("{agent}’s Edit"))
}

/// An agent's `ops` on `board`, as one Undo step named `undo`: what they
/// touched and made. A board opened only for this edit (`only_for_this`) is
/// written before the agent hears the edit applied; when that fails, the
/// edit is given up (closing the board writes nothing) and the agent hears
/// why.
fn apply_edit(
    board: &Entity<Board>,
    ops: &[Op],
    only_for_this: bool,
    undo: Option<String>,
    cx: &mut App,
) -> pm_mcp::Result<Value> {
    let change = board
        .update(cx, |b, cx| b.apply(ops, Author::Agent, None, cx))
        .map_err(|e| api::rejected(e.to_string()))?;
    if only_for_this {
        board.update(cx, |b, _| match b.flush() {
            Ok(()) => Ok(()),
            Err(e) => {
                b.discard();
                Err(api::rejected(format!("The edit couldn’t be saved, so it wasn’t made: {e}")))
            }
        })?;
    }
    let mut seen = HashSet::new();
    let touched: Vec<String> = change
        .touched
        .iter()
        .chain(&change.created)
        .filter(|id| seen.insert(**id))
        .map(|id| id.as_str().to_owned())
        .collect();
    Ok(json!({"applied": ops.len(), "touched": touched, "undo": undo}))
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn an_edit_that_only_renames_names_no_undo_step() {
        let ops = |v: Value| Op::list_from_value(v).unwrap();
        let rename = ops(json!([{"op": "rename", "name": "ENT"}]));
        assert_eq!(undo_name(&rename, "Codex"), None);
        let mixed = ops(json!([{"op": "rename", "name": "ENT"}, {"op": "remove", "id": "a1B2c3D4"}]));
        assert_eq!(undo_name(&mixed, "Codex").as_deref(), Some("Codex’s Edit"));
    }

    #[test]
    fn a_storyboard_saved_again_reads_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Opening.pmstoryboard");
        let mut doc = Document::new("Opening");
        doc.save(&path).unwrap();
        let read = file_stamp(&path);
        assert!(read.is_some());
        assert_eq!(file_stamp(&path), read);
        doc.name = "Opening, cut".into();
        doc.save(&path).unwrap();
        assert_ne!(file_stamp(&path), read);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(file_stamp(&path), None);
    }

    #[test]
    fn the_library_lists_storyboards_newest_first_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let older = dir.path().join("Older.pmstoryboard");
        let mut doc = Document::new("Older");
        doc.save(&older).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let newer = dir.path().join("Newer.pmstoryboard");
        let mut second = Document::new("Newer");
        second.save(&newer).unwrap();
        std::fs::write(dir.path().join("Notes.pmstoryboard"), "not json").unwrap();
        std::fs::write(dir.path().join("Film.pmv"), "{}").unwrap();
        let found = library(dir.path());
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Newer", "Older"]);
        assert_eq!(found[1].id, doc.id.as_str());
        assert_eq!(found[1].modified, doc.modified);
        assert_eq!(file_id(&older).as_deref(), Some(doc.id.as_str()));
    }

    #[test]
    fn a_cards_picture_frames_the_board_in_sixteen_by_nine_and_never_too_close() {
        let wide = card(Rect::new(0., 0., 1920., 1080.));
        assert_eq!(wide, Rect::new(0., 0., 1920., 1080.));
        // A tall board is framed whole, its middle in the middle.
        let tall = card(Rect::new(0., 0., 100., 1000.));
        assert!((tall.w / tall.h - 16. / 9.).abs() < 1e-9);
        assert_eq!((tall.h, tall.x + tall.w / 2., tall.y + tall.h / 2.), (1000., 50., 500.));
        // One small note shows as a note on a board, not filling the card.
        let note = card(Rect::new(10., 20., 200., 200.));
        assert_eq!((note.w, note.h), (CARD_LEAST, CARD_LEAST * 9. / 16.));
        assert_eq!((note.x + note.w / 2., note.y + note.h / 2.), (110., 120.));
    }
}
