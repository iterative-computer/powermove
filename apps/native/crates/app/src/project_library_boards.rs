//! Home's Powermove Storyboards on the main thread: their pictures, and the
//! open boards the library's worker asks about
//! (`library_surface::storyboards::OpenBoards`).
//!
//! A storyboard's card shows the board as the canvas paints it
//! (`storyboard_store::thumbnail`) on the canvas's own dark ground. The
//! picture is kept beside the projects' posters
//! (`caches/thumbnails/storyboard_<board>.png`, its `.stamp` the time its
//! file was written and the build that drew it), so Home draws a board again
//! only once it has changed. The cache is read, the board read and the
//! picture waited for off the main thread, and boards are drawn one at a
//! time, a breath apart, so Home's own frames keep their pace.
use super::*;
use crate::library_surface::storyboards::OpenBoards;
use pm_services::ServiceErrorCode;
use pm_storyboard::{Document, Kind, Op};
use pm_storyboard_view::{camera::Rect, geometry};
use std::{
    collections::{HashSet, VecDeque},
    path::Path,
    time::Duration,
};

/// Width of a stored picture, as of a project's poster.
const WIDTH: u32 = 640;
/// What a stamp says drew its picture: one drawn by another build shows
/// until the board is drawn again.
const FORMAT: &str = "storyboard pictures 2";
/// The stamp of a board with nothing on it: no picture is kept.
const EMPTY: &str = "empty";
/// How long a picture may take: the images on the board decode first.
const PICTURE_WAIT: Duration = Duration::from_secs(60);
/// The pause before each board is drawn.
const BREATH: Duration = Duration::from_millis(120);
/// How long the worker waits for the main thread.
const MAIN_WAIT: Duration = Duration::from_secs(10);
/// The faint mark on a storyboard's card while its picture is on its way.
const MARK: &str = "rectangle.on.rectangle.angled";
const NOTE_GROUP_GAP: f64 = 48.;
/// The canvas's ground, under a storyboard's picture.
pub(super) const GROUND: u32 = pm_storyboard_view::theme::CANVAS;

/// The first cluster in canvas reading order, on a board made only of notes.
/// Other clusters stay out of the preview, including in its extra side room.
fn poster_subject(doc: Arc<Document>) -> (Arc<Document>, Option<Rect>) {
    let elements = doc.elements();
    if elements.iter().any(|e| !matches!(e.kind, Kind::Note(_))) {
        return (doc, None);
    }
    let mut notes: Vec<_> = elements.iter().map(|e| (e.id, geometry::element_rect(e))).collect();
    let Some((first, _)) = notes.iter().enumerate()
        .min_by(|(_, (_, a)), (_, (_, b))| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)))
    else {
        return (doc, None);
    };
    let (_, bounds) = notes.swap_remove(first);
    let mut group = vec![bounds];
    let mut bounds = bounds;
    let mut at = 0;
    while let Some(note) = group.get(at).copied() {
        let near = note.inset(-NOTE_GROUP_GAP);
        notes.retain(|(_, rect)| {
            if !near.intersects(rect) {
                return true;
            }
            group.push(*rect);
            bounds = bounds.union(rect);
            false
        });
        at += 1;
    }
    if notes.is_empty() {
        return (doc, Some(bounds));
    }
    let mut preview = (*doc).clone();
    let ops: Vec<_> = notes.into_iter().map(|(id, _)| Op::Remove { id }).collect();
    if preview.apply(&ops).is_ok() {
        (Arc::new(preview), Some(bounds))
    } else {
        (doc, None)
    }
}

/// Work the library's worker hands to the main thread.
pub(super) type MainCall = Box<dyn FnOnce(&mut App) + Send>;

/// The boards open on the main thread, for the library's worker: each call
/// runs there and the worker waits for its answer.
pub(super) struct MainBoards {
    pub(super) calls: async_channel::Sender<MainCall>,
}
impl MainBoards {
    fn on_main<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut App) -> T + Send + 'static,
    ) -> Result<T, Failure> {
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        self.calls
            .send_blocking(Box::new(move |cx| {
                let _ = reply.send(call(cx));
            }))
            .map_err(|_| Failure::Service(ServiceErrorCode::Unavailable))?;
        answer.recv_timeout(MAIN_WAIT).map_err(|_| Failure::Busy)
    }
}
impl OpenBoards for MainBoards {
    fn release(&self, path: &Path, close: bool) -> Result<(), Failure> {
        let path = path.to_owned();
        self.on_main(move |cx| release(&path, close, cx))?
    }
    fn rename(&self, path: &Path, name: &str) -> Option<Result<PathBuf, Failure>> {
        let (path, name) = (path.to_owned(), name.to_owned());
        let renamed = self.on_main(move |cx| {
            let board = crate::storyboard_store::find(&path, cx)?;
            Some(board.update(cx, |b, cx| {
                b.rename(&name, cx)
                    .map(|()| b.path().to_owned())
                    .map_err(|e| board_failure(&e))
            }))
        });
        renamed.unwrap_or_else(|failure| Some(Err(failure)))
    }
}
/// Writes the waiting edits of the board open for `path`, if one is. With
/// `close` the board lets go of its file, so nothing writes it again, and
/// every page showing it closes, in every window (`storyboards::release`).
fn release(path: &Path, close: bool, cx: &mut App) -> Result<(), Failure> {
    if close {
        return crate::storyboards::release(path, cx).map_err(|detail| Failure::File {
            code: ServiceErrorCode::Unavailable,
            detail,
        });
    }
    match crate::storyboard_store::find(path, cx) {
        Some(board) => board
            .update(cx, |b, _| b.flush())
            .map_err(|e| board_failure(&e)),
        None => Ok(()),
    }
}
fn board_failure(e: &pm_storyboard::Error) -> Failure {
    Failure::File {
        code: ServiceErrorCode::Unavailable,
        detail: e.to_string(),
    }
}

/// Home's pictures of storyboards: those looked for, waiting and drawn.
#[derive(Default)]
pub(super) struct Pictures {
    /// Boards whose kept picture has been looked for, by row and stamp.
    read: HashSet<(String, i64)>,
    /// Boards waiting to be drawn, and whether one is being drawn.
    waiting: VecDeque<Job>,
    drawing: bool,
    /// Rows whose board couldn't be drawn, and rows of boards with nothing
    /// on them.
    pub(super) failed: HashSet<String>,
    pub(super) empty: HashSet<String>,
}
impl Pictures {
    /// Home shows again: kept pictures are looked for once more, and boards
    /// that couldn't be drawn are tried again.
    pub(super) fn again(&mut self) {
        self.read.clear();
        self.failed.clear();
    }
}
#[derive(Clone)]
struct Job {
    /// The row, its board's id, its file and the time it was written.
    id: String,
    board: String,
    path: PathBuf,
    stamp: i64,
}
/// A picture kept on disk: the time its board was written when it was
/// drawn, whether this build drew it, and the picture (none for an empty
/// board).
struct Kept {
    stamp: i64,
    current: bool,
    png: Option<Vec<u8>>,
}

fn files(dir: &Path, board: &str) -> (PathBuf, PathBuf) {
    crate::poster::files(dir, &format!("storyboard-{board}"))
}
/// The build that draws pictures now.
fn identity() -> String {
    let build = objc2_foundation::NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&objc2_foundation::NSString::from_str("CFBundleVersion"))
        .and_then(|v| v.downcast::<objc2_foundation::NSString>().ok())
        .map(|v| v.to_string())
        .unwrap_or_default();
    format!("{} ({build}) {FORMAT}", crate::updates::current_version())
}
/// The picture kept for `board` in `dir`. Blocking.
fn kept(dir: &Path, board: &str) -> Option<Kept> {
    let (file, stamp_file) = files(dir, board);
    let text = std::fs::read_to_string(stamp_file).ok()?;
    let mut lines = text.lines().map(str::trim);
    let stamp = lines.next()?.parse().ok()?;
    let current = lines.next() == Some(identity().as_str());
    let png = match lines.next() {
        Some(EMPTY) => None,
        _ => Some(std::fs::read(file).ok()?),
    };
    Some(Kept {
        stamp,
        current,
        png,
    })
}
/// Keeps `png` (none: the board is empty) as `board`'s picture, drawn
/// from its file as written at `stamp`. Blocking.
fn keep(dir: &Path, board: &str, stamp: i64, png: Option<&[u8]>) {
    let (file, stamp_file) = files(dir, board);
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let what = match png {
        Some(png) if std::fs::write(&file, png).is_ok() => "board",
        Some(_) => return,
        None => {
            let _ = std::fs::remove_file(&file);
            EMPTY
        }
    };
    let _ = std::fs::write(stamp_file, format!("{stamp}\n{}\n{what}", identity()));
}

impl ProjectLibrary {
    /// A storyboard's picture: the kept one is looked for off the main
    /// thread on first sight, and the board drawn when none was kept for
    /// its file as it is now. The one shown stays until the new one comes,
    /// which then fades in.
    pub(super) fn board_picture(&mut self, row: &Row, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        let board = row.board()?.to_owned();
        let (id, stamp) = (row.id.clone(), row.modified_ms.unwrap_or(0));
        let shown = self.thumbs.get(&id).cloned();
        let image = shown.as_ref().and_then(|(_, image)| image.clone());
        if shown.is_some_and(|(at, _)| at as i64 == stamp) {
            return image;
        }
        let (Some(source), Some(path)) = (&self.thumbnails, row.file.clone()) else {
            return image;
        };
        if !self.pictures.read.insert((id.clone(), stamp)) {
            return image;
        }
        let dir = source.dir.clone();
        let job = Job {
            id,
            board,
            path,
            stamp,
        };
        cx.spawn(async move |this, cx| {
            let found = {
                let (dir, board) = (dir.clone(), job.board.clone());
                cx.background_executor()
                    .spawn(async move { kept(&dir, &board) })
                    .await
            };
            let _ = this.update(cx, |v, cx| {
                let fresh = found
                    .as_ref()
                    .is_some_and(|k| k.stamp == job.stamp && k.current);
                match found {
                    Some(Kept { png: Some(png), stamp, .. }) => v.take_picture(job.id.clone(), stamp, png),
                    Some(Kept { png: None, .. }) if fresh => v.take_empty(job.id.clone(), job.stamp),
                    _ => {}
                }
                if !fresh {
                    v.pictures.waiting.push_back(job);
                    v.draw_next_board(cx);
                }
                cx.notify();
            });
        })
        .detach();
        image
    }
    /// Shows `png` as the picture of row `id`, drawn from its file as
    /// written at `stamp`: it fades in where there was none, and takes the
    /// place of an older one at once.
    fn take_picture(&mut self, id: String, stamp: i64, png: Vec<u8>) {
        self.pictures.empty.remove(&id);
        self.pictures.failed.remove(&id);
        let fade = kit::key(&format!("poster-{id}"));
        let had = self.thumbs.get(&id).is_some_and(|(_, image)| image.is_some());
        self.thumbs.insert(
            id,
            (
                stamp as usize,
                Some(Arc::new(Image::from_bytes(ImageFormat::Png, png))),
            ),
        );
        if !had {
            self.motion
                .values
                .borrow_mut()
                .insert(fade, pm_design::motion::Animated::unit(0.));
        }
    }
    fn take_empty(&mut self, id: String, stamp: i64) {
        self.pictures.failed.remove(&id);
        self.pictures.empty.insert(id.clone());
        self.thumbs.insert(id, (stamp as usize, None));
    }
    /// Draws the next waiting board: its document (the open board's, else
    /// read from its file off the main thread) painted offscreen by the
    /// next frame, then kept.
    fn draw_next_board(&mut self, cx: &mut Context<Self>) {
        if self.pictures.drawing {
            return;
        }
        let Some(dir) = self.thumbnails.as_ref().map(|s| s.dir.clone()) else {
            return;
        };
        let Some(job) = self.pictures.waiting.pop_front() else {
            return;
        };
        self.pictures.drawing = true;
        let inset = f64::from(self.tokens.space.lg);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BREATH).await;
            let open = cx.update(|cx| {
                crate::storyboard_store::find(&job.path, cx).map(|b| b.read(cx).shared())
            });
            let doc = match open {
                Some(doc) => Some(doc),
                None => {
                    let path = job.path.clone();
                    cx.background_executor()
                        .spawn(async move { Document::load(&path).ok().map(Arc::new) })
                        .await
                }
            };
            let drawn = match doc {
                // Only a board with nothing on it, not even a comment, is empty.
                Some(doc) if doc.elements().is_empty() && doc.comments().is_empty() => Some(None),
                Some(doc) => {
                    let (doc, crop) = cx.background_executor().spawn(async move { poster_subject(doc) }).await;
                    let answer = cx.update(|cx| crate::storyboard_store::thumbnail(doc, WIDTH, crop.map(|rect| (rect, inset)), cx));
                    cx.background_executor()
                        .spawn(async move { answer.recv_timeout(PICTURE_WAIT).ok()?.ok() })
                        .await
                        .map(|view| Some(view.png))
                }
                None => None,
            };
            if let Some(png) = &drawn {
                let (dir, board, stamp, png) = (dir.clone(), job.board.clone(), job.stamp, png.clone());
                cx.background_executor()
                    .spawn(async move { keep(&dir, &board, stamp, png.as_deref()) })
                    .await;
            }
            let _ = this.update(cx, |v, cx| {
                v.pictures.drawing = false;
                match drawn {
                    Some(Some(png)) => v.take_picture(job.id, job.stamp, png),
                    Some(None) => v.take_empty(job.id, job.stamp),
                    None => {
                        v.pictures.failed.insert(job.id);
                    }
                }
                cx.notify();
                v.draw_next_board(cx);
            });
        })
        .detach();
    }
    /// A storyboard's `page` on its card: the picture filling it, or until
    /// it comes the canvas's ground with a faint mark (an empty board says
    /// so; one that couldn't be drawn too).
    pub(super) fn board_page(
        &self,
        kit: &Kit,
        page: Div,
        row: &Row,
        picture: Option<Arc<Image>>,
        radius: f32,
        fade: f32,
    ) -> Div {
        let t = &kit.t;
        let page = page.bg(rgb(GROUND));
        if let Some(image) = picture {
            return page.child(
                img(ImageSource::Image(image))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(radius))
                    .opacity(fade.clamp(0., 1.)),
            );
        }
        let says = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(t.space.xs))
            .text_role(t, Text::Caption)
            .text_color(ink(0xffffff, t.translucency.faint));
        let symbol = |name: &str| kit.symbol(name, t.metrics.symbol_toolbar, Weight::Regular, 0x8e8e93);
        page.child(if self.pictures.empty.contains(&row.id) {
            says.child(symbol("rectangle.dashed")).child("Empty")
        } else if self.pictures.failed.contains(&row.id) {
            says.child("No Preview")
        } else {
            says.opacity(0.5).child(symbol(MARK))
        })
    }
    /// A storyboard's frame in a list row: its picture on the canvas's
    /// ground, edged as a project's frame is. Until the picture comes, one
    /// faint mark says which it is: drawing, an empty board, or a board that
    /// couldn't be drawn (as the grid's card says in words).
    pub(super) fn board_frame(
        &self,
        kit: &Kit,
        row: &Row,
        picture: Option<Arc<Image>>,
        radius: f32,
        (width, height): (f32, f32),
    ) -> Div {
        let t = &kit.t;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let state = picture.is_none().then(|| {
            if self.pictures.empty.contains(&row.id) {
                ("rectangle.dashed", "Empty storyboard", 1.)
            } else if self.pictures.failed.contains(&row.id) {
                ("exclamationmark.triangle", "No preview", 1.)
            } else {
                (MARK, "Drawing preview", 0.5)
            }
        });
        div()
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .rounded(px(radius))
            .overflow_hidden()
            .bg(rgb(GROUND))
            .children(picture.map(|image| {
                img(ImageSource::Image(image))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(radius))
            }))
            .children(state.map(|(symbol, label, opacity)| {
                div()
                    .id(format!("board-preview-{}", row.id))
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .role(Role::Image)
                    .aria_label(label)
                    .opacity(opacity)
                    .child(kit.symbol(symbol, t.metrics.symbol_inline, Weight::Regular, 0x8e8e93))
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(radius))
                    .shadow(vec![BoxShadow {
                        color: ink(if dark { 0xffffff } else { 0x000000 }, 0.1).into(),
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.5),
                        inset: true,
                    }]),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use pm_storyboard::{Element, Id, Note};

    #[test]
    fn a_note_poster_shows_the_first_group_without_changing_the_board() {
        let mut doc = Document::new("Notes");
        let notes = [(2000., 98.), (280., 52.), (20., 20.), (540., 80.)];
        let ops = notes.map(|(x, y)| Op::Add {
            element: Element::new(Id::random(), x, y, 240., 240., Kind::Note(Note::default())),
            index: None,
        });
        doc.apply(&ops).unwrap();
        let doc = Arc::new(doc);
        let (preview, crop) = poster_subject(doc.clone());
        assert_eq!(crop, Some(Rect::new(20., 20., 760., 300.)));
        assert_eq!(preview.elements().len(), 3);
        assert_eq!(doc.elements().len(), 4);
        assert_eq!(preview.view, doc.view);
    }

    #[test]
    fn a_lone_note_is_the_whole_crop_and_other_boards_keep_their_normal_poster() {
        let mut doc = Document::new("Note");
        let note = Element::new(Id::random(), 25., 60., 100., 800., Kind::Note(Note::default()));
        let bounds = geometry::element_rect(&note);
        doc.apply(&[Op::Add { element: note, index: None }]).unwrap();
        let (same, crop) = poster_subject(Arc::new(doc));
        assert_eq!(crop, Some(bounds));
        let mut mixed = (*same).clone();
        mixed.apply(&[Op::Add {
            element: Element::new(Id::random(), 0., 0., 60., 60., Kind::Shape(Default::default())),
            index: None,
        }]).unwrap();
        assert_eq!(poster_subject(Arc::new(mixed)).1, None);
        assert_eq!(poster_subject(Arc::new(Document::new("Empty"))).1, None);
    }
}
