//! Powermove Storyboard in the editor window. A storyboard opens as a page
//! of its own in the toolbar's strip (as the Store does), its canvas drawn
//! in place of the docks; New Storyboard makes "Untitled Storyboard" in the
//! save folder and opens it at once, with no sheet. The canvas's Library
//! button goes to Home, as the toolbar's Home does. The board itself is the
//! app's (`storyboard_store`): a page shows it, and agents edit the same one.
use crate::session::Controller;
use gpui::{prelude::*, *};
use pm_storyboard::Document;
use pm_storyboard_view::{Board, Canvas, CanvasEvent, board::Event as BoardEvent};
use std::path::{Path, PathBuf};

/// A storyboard page's id: the file it shows.
const PREFIX: &str = "storyboard:";
/// What New Storyboard names a board (a number follows when it is taken).
const UNTITLED: &str = "Untitled Storyboard";

/// A storyboard page: its board, and its canvas once the page has shown.
pub(crate) struct Page {
    board: Entity<Board>,
    canvas: Option<Entity<Canvas>>,
    /// The canvas takes the keyboard the next time the page draws.
    focus: bool,
    _board: Subscription,
}

pub(crate) fn page_id(path: &Path) -> String {
    format!("{PREFIX}{}", path.display())
}

/// The file a storyboard page shows.
pub(crate) fn path_of(id: &str) -> Option<PathBuf> {
    id.strip_prefix(PREFIX).map(PathBuf::from)
}

/// Whether `path` names a storyboard file.
pub(crate) fn is_storyboard(path: &Path) -> bool {
    pm_services::entrypoints::is_storyboard(path)
}

/// The title a storyboard's page reads in the strip: its file's name, while
/// the file is there.
pub(crate) fn title(id: &str) -> Option<String> {
    let path = path_of(id)?;
    if !path.is_file() {
        return None;
    }
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

impl Controller {
    /// File ▸ New Storyboard and Home's Create menu.
    pub(crate) fn new_storyboard(&mut self, cx: &mut Context<Self>) {
        let profile = self.profile.clone();
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move {
                    let folder = crate::document_paths::save_folder(&profile);
                    Board::create(&folder, UNTITLED).map(|b| (b.path().to_owned(), b.doc().clone()))
                })
                .await;
            let _ = this.update(cx, |v, cx| match made {
                Ok((path, doc)) => {
                    let board = crate::storyboard_store::adopt(Board::loaded(path, doc), cx);
                    v.show_board(board, cx);
                }
                Err(e) => v.storyboard_notice(format!("Couldn’t make a storyboard: {e}"), cx),
            });
        })
        .detach();
    }

    /// Opens the storyboard at `path` in its page, or brings it forward. The
    /// file is read off the main thread; one that can't be read says why and
    /// opens no page.
    pub(crate) fn open_storyboard(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(board) = crate::storyboard_store::find(&path, cx) {
            self.show_board(board, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { Document::load(&path) }
                })
                .await;
            let _ = this.update(cx, |v, cx| match read {
                Ok(doc) => {
                    let board = crate::storyboard_store::adopt(Board::loaded(path, doc), cx);
                    v.show_board(board, cx);
                }
                Err(e) => {
                    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    v.storyboard_notice(format!("Couldn’t open “{name}”: {e}"), cx);
                }
            });
        })
        .detach();
    }

    /// Shows `board` in its page; its canvas is made as the page first draws.
    fn show_board(&mut self, board: Entity<Board>, cx: &mut Context<Self>) {
        let id = page_id(board.read(cx).path());
        self.track_board(&id, board, cx);
        self.open_tab_page(&id, cx);
    }

    fn track_board(&mut self, id: &str, board: Entity<Board>, cx: &mut Context<Self>) {
        if self.storyboards.contains_key(id) {
            return;
        }
        let watch = cx.subscribe(&board, |v, board, event: &BoardEvent, cx| v.board_event(board, event, cx));
        self.storyboards.insert(id.to_owned(), Page { board, canvas: None, focus: true, _board: watch });
    }

    /// A storyboard page came forward: its canvas takes the keyboard.
    pub(crate) fn storyboard_shown(&mut self, id: &str) {
        if let Some(page) = self.storyboards.get_mut(id) {
            page.focus = true;
        }
    }

    fn board_event(&mut self, board: Entity<Board>, event: &BoardEvent, cx: &mut Context<Self>) {
        match event {
            // The file's name follows the board's: the page keeps its place
            // in the strip under its new name.
            BoardEvent::Renamed => {
                let to = page_id(board.read(cx).path());
                let from = self
                    .storyboards
                    .iter()
                    .find(|(id, page)| page.board == board && **id != to)
                    .map(|(id, _)| id.clone());
                if let Some(from) = from
                    && let Some(page) = self.storyboards.remove(&from)
                {
                    self.storyboards.insert(to.clone(), page);
                    self.pages.rename(&from, &to);
                    self.sync_pages();
                    cx.notify();
                }
            }
            BoardEvent::SaveFailed(why) => {
                let name = board.read(cx).name().to_owned();
                self.storyboard_notice(format!("Couldn’t save “{name}”: {why}"), cx);
            }
            BoardEvent::Changed { .. } => {}
        }
    }

    /// A storyboard's page closed: its last edits are written and its canvas
    /// (and the native chrome over it) goes.
    pub(crate) fn close_storyboard(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.storyboards.remove(id)
            && let Err(e) = page.board.update(cx, |b, _| b.flush())
        {
            self.storyboard_notice(format!("Couldn’t save the storyboard: {e}"), cx);
        }
    }

    /// The canvas a storyboard page shows, made the first time it shows.
    pub(crate) fn storyboard_element(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.storyboards.contains_key(id) {
            // A page restored at launch: its board opens as it first shows.
            let path = path_of(id)?;
            let board = match crate::storyboard_store::find(&path, cx) {
                Some(board) => board,
                None => match Board::open(&path) {
                    Ok(board) => crate::storyboard_store::adopt(board, cx),
                    Err(e) => {
                        self.storyboard_notice(format!("Couldn’t open the storyboard: {e}"), cx);
                        return None;
                    }
                },
            };
            self.track_board(id, board, cx);
        }
        let tokens = self.host.borrow().tokens.clone();
        let page = self.storyboards.get_mut(id)?;
        if crate::storyboard_store::open_boards(cx).first() != Some(&page.board) {
            crate::storyboard_store::bring_forward(&page.board, cx);
        }
        let canvas = match page.canvas.clone() {
            Some(canvas) => canvas,
            None => {
                let board = page.board.clone();
                let canvas = cx.new(|cx| Canvas::new(board, tokens, window, cx));
                cx.subscribe_in(&canvas, window, |v, _, event: &CanvasEvent, _, cx| v.canvas_event(event, cx))
                    .detach();
                page.canvas = Some(canvas.clone());
                canvas
            }
        };
        if std::mem::take(&mut page.focus) {
            let focus = canvas.focus_handle(cx);
            window.focus(&focus, cx);
        }
        self.attach_storyboard_ai(&canvas, cx);
        Some(canvas.into_any_element())
    }

    /// Something about a storyboard the person should hear: the window's
    /// status line, and a row in the Error Log.
    fn storyboard_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.errors.borrow_mut().push("Storyboard", &message);
        self.message = message;
        cx.notify();
    }

    fn canvas_event(&mut self, event: &CanvasEvent, cx: &mut Context<Self>) {
        match event {
            CanvasEvent::Library => {
                self.surface_command("home", cx);
            }
            CanvasEvent::Notice(text) => self.storyboard_notice(text.clone(), cx),
            CanvasEvent::Model { .. } | CanvasEvent::Redraw(_) | CanvasEvent::Generate { .. } | CanvasEvent::Stop(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn a_page_names_its_file() {
        let path = Path::new("/Users/x/Movies/Powermove/Ent.pmstoryboard");
        let id = page_id(path);
        assert_eq!(id, "storyboard:/Users/x/Movies/Powermove/Ent.pmstoryboard");
        assert_eq!(path_of(&id).as_deref(), Some(path));
        assert_eq!(path_of("store"), None);
        assert!(is_storyboard(path));
        assert!(is_storyboard(Path::new("/a/B.PMSTORYBOARD")));
        assert!(!is_storyboard(Path::new("/a/B.pmv")));
    }

    #[test]
    fn a_page_is_titled_by_its_file_while_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Opening.pmstoryboard");
        assert_eq!(title(&page_id(&path)), None);
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(title(&page_id(&path)).as_deref(), Some("Opening"));
    }
}
