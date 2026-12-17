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
use std::sync::Arc;
use std::time::Duration;

/// A storyboard page's id: the file it shows.
const PREFIX: &str = "storyboard:";
/// What New Storyboard names a board (a number follows when it is taken).
const UNTITLED: &str = "Untitled Storyboard";
/// How wide the picture of the board on Create Project's card is.
const CARD_WIDTH: u32 = 1024;
/// How long Create Project waits for that picture before going on without it.
const CARD_WAIT: Duration = Duration::from_secs(10);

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

/// The storyboard at `path` is leaving (it is going to the Trash): its
/// waiting edits are written, its board lets go of the file, so nothing
/// writes it again and agents no longer find it, and every page showing it
/// closes, in every window. An edit that can't be written is the error, and
/// then nothing has changed. It updates every editor, so it runs outside
/// their updates (from a task, or deferred).
pub(crate) fn release(path: &Path, cx: &mut App) -> Result<(), String> {
    let mut pages = vec![page_id(path)];
    if let Some(board) = crate::storyboard_store::find(path, cx) {
        let (name, at) = {
            let board = board.read(cx);
            (board.name().to_owned(), page_id(board.path()))
        };
        board
            .update(cx, |b, _| b.release())
            .map_err(|e| format!("“{name}” couldn’t be written: {e}"))?;
        crate::storyboard_store::forget(&board, cx);
        if !pages.contains(&at) {
            pages.push(at);
        }
    }
    for editor in crate::entry::editors(cx) {
        editor.update(cx, |v, cx| {
            for id in &pages {
                if v.pages.open.contains(id) || v.storyboards.contains_key(id) {
                    v.close_tab_page(id, cx);
                }
            }
        });
    }
    Ok(())
}

/// The title a storyboard's page reads in the strip: its file's name, while
/// the file is there.
pub(crate) fn title(id: &str) -> Option<String> {
    let path = path_of(id)?;
    if !path.is_file() {
        return None;
    }
    // Finder's way: a ":" in a file's name reads as "/".
    Some(path.file_stem()?.to_string_lossy().replace(':', "/"))
}

/// The file of the storyboard a project was made from: `path` while the
/// board there is still the one with `id`, else the library's board with
/// that id (moved or renamed since). A link with no id goes by its path.
/// Reads files: off the main thread.
pub(crate) fn linked_file(path: &Path, id: &str, folder: &Path) -> Option<PathBuf> {
    let here = crate::storyboard_store::listed(path);
    if here.is_some_and(|board| id.is_empty() || board.id == id) {
        return Some(path.to_owned());
    }
    if id.is_empty() {
        return None;
    }
    crate::storyboard_store::library(folder)
        .into_iter()
        .find(|board| board.id == id)
        .map(|board| board.path)
}

/// What closes over storyboards whose last edits couldn't be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Page,
    Window,
    Quit,
}

/// The person's answer about storyboards that couldn't be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unsaved {
    TryAgain,
    Cancel,
    LetGo,
}

/// The question for storyboards whose last edits couldn't be written as
/// `closing` closes them: each one's name, with why.
pub(crate) fn unsaved_alert(unsaved: &[(String, String)], closing: Closing) -> crate::alert::Alert<Unsaved> {
    use crate::alert::{Alert, Button, Key};
    let verb = if closing == Closing::Quit { "quit" } else { "close" };
    let (message, informative) = match unsaved {
        [(name, why)] => (
            format!("“{name}” couldn’t be saved."),
            format!(
                "{why}\n\nIts latest changes are only in Powermove. Try again once its folder can be written to, or {verb} and lose them."
            ),
        ),
        many => (
            format!("{} storyboards couldn’t be saved.", many.len()),
            format!(
                "{}\n\nTheir latest changes are only in Powermove. Try again once their folders can be written to, or {verb} and lose them.",
                many.iter()
                    .map(|(name, why)| format!("“{name}”: {why}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
        ),
    };
    let let_go = if closing == Closing::Quit { "Quit Without Saving" } else { "Close Without Saving" };
    Alert::new(
        message,
        informative,
        vec![
            Button::new("Try Again", Unsaved::TryAgain).default(),
            Button::new("Cancel", Unsaved::Cancel).key(Key::Escape),
            Button::new(let_go, Unsaved::LetGo).destructive(),
        ],
    )
    .critical()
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
                    async move {
                        let stamp = crate::storyboard_store::file_stamp(&path);
                        Document::load(&path).map(|doc| (doc, stamp))
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let board = match (read, crate::storyboard_store::find(&path, cx)) {
                    // Opened meanwhile (in another window, or by an agent's
                    // edit): that board.
                    (_, Some(open)) => Ok(open),
                    (Err(e), None) => Err(e.to_string()),
                    // Gone to the Trash meanwhile: nothing opens, so nothing
                    // writes it back.
                    (Ok(_), None) if !path.is_file() => Err("it was moved or deleted".to_owned()),
                    // Written meanwhile (an agent's edit was saved): read as it
                    // stands now, so no save brings the older one back.
                    (Ok((_, stamp)), None) if crate::storyboard_store::file_stamp(&path) != stamp => {
                        Board::open(&path)
                            .map(|board| crate::storyboard_store::adopt(board, cx))
                            .map_err(|e| e.to_string())
                    }
                    (Ok((doc, _)), None) => Ok(crate::storyboard_store::adopt(Board::loaded(path.clone(), doc), cx)),
                };
                match board {
                    Ok(board) => v.show_board(board, cx),
                    Err(e) => v.storyboard_notice(format!("Couldn’t open “{name}”: {e}"), cx),
                }
            });
        })
        .detach();
    }

    /// A storyboard card's Open, in the Agent panel: the board the project
    /// was made from (`args`: its file, id and name), found by its id once
    /// its file has moved or another board has taken its name.
    pub(crate) fn open_linked_storyboard(&mut self, args: &[serde_json::Value], cx: &mut Context<Self>) {
        let arg = |i: usize| args.get(i).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let (path, id, name) = (PathBuf::from(arg(0)), arg(1), arg(2));
        let open = crate::storyboard_store::open_boards(cx)
            .into_iter()
            .find(|board| !id.is_empty() && board.read(cx).doc().id.as_str() == id);
        if let Some(board) = open {
            self.show_board(board, cx);
            return;
        }
        let name = match name.trim() {
            "" => path.file_stem().map(|s| s.to_string_lossy().replace(':', "/")).unwrap_or_default(),
            name => name.to_owned(),
        };
        let folder = crate::document_paths::save_folder(&self.profile);
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { linked_file(&path, &id, &folder) })
                .await;
            let _ = this.update(cx, |v, cx| match found {
                Some(path) => v.open_storyboard(path, cx),
                None => v.storyboard_notice(
                    format!("Couldn’t open “{name}”: it was moved out of the library or deleted."),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// This window's storyboards (`only`: one page's) write their last
    /// edits now: each that couldn't, by name, with why.
    fn unsaved_storyboards(&mut self, only: Option<&str>, cx: &mut Context<Self>) -> Vec<(String, String)> {
        let boards: Vec<_> = self
            .storyboards
            .iter()
            .filter(|(id, _)| only.is_none_or(|only| only == id.as_str()))
            .map(|(_, page)| page.board.clone())
            .collect();
        let mut unsaved = Vec::new();
        for board in boards {
            let (name, written) = board.update(cx, |b, _| (b.name().to_owned(), b.flush()));
            match written {
                Ok(()) => self.clear_save_notice(&name, cx),
                Err(e) => unsaved.push((name, e.to_string())),
            }
        }
        unsaved
    }

    /// Whether the storyboard page `id` stays open because its last edits
    /// couldn't be written: a sheet asks to try again, keep it, or close it
    /// and lose them.
    pub(crate) fn hold_unsaved_page(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let unsaved = self.unsaved_storyboards(Some(id), cx);
        if unsaved.is_empty() {
            return false;
        }
        let id = id.to_owned();
        self.ask_unsaved(&unsaved, Closing::Page, cx, move |v, answer, cx| match answer {
            Unsaved::TryAgain => v.close_tab_page(&id, cx),
            Unsaved::LetGo => v.close_page_now(&id, cx),
            Unsaved::Cancel => {}
        });
        true
    }

    /// Before this window closes, or the app quits, its storyboards write
    /// their last edits. One that can't holds the close and asks; once the
    /// person lets them go, nothing holds it. Closing only the project
    /// leaves the storyboards open, and a quit signal never comes here.
    pub(crate) fn hold_unsaved_storyboards(
        &mut self,
        intent: crate::lifecycle::Intent,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::lifecycle::Intent;
        let closing = match intent {
            _ if self.storyboards_let_go => return false,
            Intent::Window => Closing::Window,
            Intent::Quit => Closing::Quit,
            Intent::Project => return false,
        };
        let unsaved = self.unsaved_storyboards(None, cx);
        if unsaved.is_empty() {
            return false;
        }
        if intent == Intent::Quit {
            crate::quit_limit::cancel();
            self.bring_forward();
        }
        self.ask_unsaved(&unsaved, closing, cx, move |v, answer, cx| match answer {
            Unsaved::TryAgain => v.request_close(intent, cx),
            Unsaved::LetGo => {
                v.storyboards_let_go = true;
                v.request_close(intent, cx);
            }
            Unsaved::Cancel if intent == Intent::Quit => crate::lifecycle::cancel_quit(cx),
            Unsaved::Cancel => {}
        });
        true
    }

    /// Asks about `unsaved` on this window and runs `then` with the answer
    /// (a dismissed sheet is Cancel). A question already on the window is
    /// answered first: nothing more is asked over it.
    fn ask_unsaved(
        &mut self,
        unsaved: &[(String, String)],
        closing: Closing,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Unsaved, &mut Context<Self>) + 'static,
    ) {
        let window = self.host.borrow().window.clone();
        if window.attachedSheet().is_some() {
            return;
        }
        let answer = unsaved_alert(unsaved, closing).sheet(&window);
        cx.spawn(async move |this, cx| {
            let answer = answer.recv().await.ok().flatten().unwrap_or(Unsaved::Cancel);
            let _ = this.update(cx, |v, cx| then(v, answer, cx));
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

    /// The storyboard page `id` stopped showing: its canvas stops what it
    /// plays.
    pub(crate) fn storyboard_hidden(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(canvas) = self.storyboards.get(id).and_then(|page| page.canvas.clone()) {
            canvas.update(cx, |c, cx| c.hidden(cx));
        }
    }

    /// The storyboard showing in this window, if any, is now the one an
    /// agent naming no board means (its tab was chosen, or its window
    /// became the key window).
    pub(crate) fn storyboard_forward(&self, cx: &mut App) {
        if let Some(page) = self.pages.shown.as_ref().and_then(|id| self.storyboards.get(id)) {
            crate::storyboard_store::bring_forward(&page.board, cx);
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
            BoardEvent::Saved => {
                let name = board.read(cx).name().to_owned();
                self.clear_save_notice(&name, cx);
            }
            BoardEvent::Changed { .. } => {
                if let Some(canvas) = self.storyboards.values().find(|page| page.board == board)
                    .and_then(|page| page.canvas.clone())
                {
                    self.storyboard_agent_choice_changed(&canvas, cx);
                }
            }
        }
    }

    /// A storyboard's page closed: its last edits are written, what its AI
    /// was making stops, and its canvas (and the native chrome over it) goes.
    pub(crate) fn close_storyboard(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.storyboards.remove(id) else { return };
        if let Some(canvas) = &page.canvas {
            self.stop_storyboard_jobs(canvas.entity_id());
        }
        if let Err(e) = page.board.update(cx, |b, _| b.flush()) {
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
        // The board in front of the key window is the one an agent naming no
        // board means; a window behind it showing another never takes that.
        if window.is_window_active() && crate::storyboard_store::open_boards(cx).first() != Some(&page.board) {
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
        // The board runs under the bar: a fit frames it below.
        let under = f64::from(self.host.borrow().toolbar_inset());
        canvas.update(cx, |c, _| c.set_top_inset(under));
        self.attach_storyboard_ai(&canvas, cx);
        Some(canvas.into_any_element())
    }

    /// A storyboard's page is showing: its board runs under the bar.
    pub(crate) fn storyboard_in_front(&self) -> bool {
        self.pages.shown.as_deref().is_some_and(|id| path_of(id).is_some())
    }

    /// A Storyboard, Edit or View row of the menu bar with a storyboard in front
    /// (`storyboard.edit`): a field being typed in takes the Edit rows
    /// first, as it does over a project; the rest act on the board.
    pub(crate) fn storyboard_edit(&mut self, row: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if row.starts_with("context") && self.host.borrow().system(row) {
            return true;
        }
        let Some(canvas) = self
            .pages
            .shown
            .as_ref()
            .and_then(|id| self.storyboards.get(id))
            .and_then(|page| page.canvas.clone())
        else {
            return false;
        };
        // Words being typed on the board, or a comment: only the zoom rows
        // reach past them, so Delete never takes the element being typed in.
        let typing = canvas.read(cx).editing().is_some() || canvas.read(cx).composing();
        if typing && !row.starts_with("storyboard.zoom")
            && !matches!(row, "zoomIn" | "zoomOut" | "actualSize" | "fitComposition")
        {
            return true;
        }
        canvas.update(cx, |c, cx| match row {
            "contextUndo" => c.undo(cx),
            "contextRedo" => c.redo(cx),
            "contextCut" => c.cut(cx),
            "contextCopy" => c.copy(cx),
            "contextPaste" => c.paste(window, cx),
            "delete" => c.delete_selection(cx),
            "contextSelectAll" => c.select_all(cx),
            "deselect" => c.select_none(cx),
            "duplicate" => c.duplicate(cx),
            "bringForward" => c.restack(pm_storyboard::Order::Forward, cx),
            "sendBackward" => c.restack(pm_storyboard::Order::Backward, cx),
            "bringToFront" => c.restack(pm_storyboard::Order::Front, cx),
            "sendToBack" => c.restack(pm_storyboard::Order::Back, cx),
            "zoomIn" | "storyboard.zoomIn" => c.zoom_step(false, cx),
            "zoomOut" | "storyboard.zoomOut" => c.zoom_step(true, cx),
            "actualSize" | "storyboard.zoomActual" => c.zoom_actual(cx),
            "fitComposition" | "storyboard.zoomFit" => c.zoom_fit(cx),
            "storyboard.zoomSelection" => c.zoom_selection(cx),
            "storyboard.insertFiles" => c.insert(pm_storyboard_view::import::Insert::Files, window, cx),
            "storyboard.insertYouTube" => c.insert(pm_storyboard_view::import::Insert::YouTube, window, cx),
            "storyboard.generate" => c.begin_prompt(cx),
            "storyboard.showResolved" => c.set_show_resolved(!c.shows_resolved(), cx),
            _ => {}
        });
        true
    }

    /// The storyboard page showing, and its board.
    fn shown_storyboard(&self) -> Option<(String, Entity<Board>)> {
        let id = self.pages.shown.clone()?;
        let board = self.storyboards.get(&id)?.board.clone();
        Some((id, board))
    }

    /// The name typed over the storyboard's in the bar (`renameTitle:`): the
    /// storyboard and its file take it. An empty name, or the one it has,
    /// leaves it as it was. The canvas has the keyboard again.
    pub(crate) fn rename_storyboard(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some((id, board)) = self.shown_storyboard() {
            if let Err(e) = board.update(cx, |b, cx| b.rename(name, cx)) {
                let name = name.trim().to_owned();
                self.storyboard_notice(format!("Couldn’t rename the storyboard “{name}”: {e}"), cx);
            }
            self.storyboard_shown(&id);
        }
        self.host.borrow().end_title_rename();
        cx.notify();
    }

    /// Show in Finder: the storyboard's file, selected in its folder.
    pub(crate) fn reveal_storyboard(&mut self, cx: &mut Context<Self>) {
        if let Some((_, board)) = self.shown_storyboard() {
            crate::platform::reveal(board.read(cx).path());
        }
    }

    /// Duplicate: a copy beside it, a storyboard of its own, opens in a page
    /// of its own with its name ready to be typed over, as a duplicated
    /// document's title is. The original stays open, unchanged.
    pub(crate) fn duplicate_storyboard(&mut self, cx: &mut Context<Self>) {
        let Some((_, board)) = self.shown_storyboard() else {
            return;
        };
        let (doc, path) = {
            let board = board.read(cx);
            (board.shared(), board.path().to_owned())
        };
        cx.spawn(async move |this, cx| {
            let made = cx
                .background_executor()
                .spawn(async move { pm_storyboard_view::board::duplicate(&doc, &path) })
                .await;
            let _ = this.update(cx, |v, cx| match made {
                Ok((path, doc)) => {
                    let board = crate::storyboard_store::adopt(Board::loaded(path, doc), cx);
                    v.show_board(board, cx);
                    v.host.borrow().rename_title();
                }
                Err(e) => v.storyboard_notice(format!("Couldn’t duplicate the storyboard: {e}"), cx),
            });
        })
        .detach();
    }

    /// Move to Trash: the storyboard lets go of its file with its last edits
    /// written and its pages close in every window ([`release`]), then the
    /// file goes to the Trash as Home's Move to Trash sends it, so Home's
    /// Trash lists it and Put Back returns it. Release updates this editor
    /// too, so it runs once this update is over; the Trash is files, so it
    /// is moved off the main thread.
    pub(crate) fn trash_storyboard(&mut self, cx: &mut Context<Self>) {
        let Some((_, board)) = self.shown_storyboard() else {
            return;
        };
        let (name, path) = {
            let board = board.read(cx);
            (board.name().to_owned(), board.path().to_owned())
        };
        let profile = self.profile.clone();
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let failed = move |e: String, this: WeakEntity<Controller>, cx: &mut App| {
                let _ = this.update(cx, |v, cx| {
                    v.storyboard_notice(format!("Couldn’t move “{name}” to the Trash: {e}"), cx)
                });
            };
            if let Err(e) = release(&path, cx) {
                failed(e, this, cx);
                return;
            }
            let trashed = cx.background_executor().spawn(async move {
                crate::library_surface::storyboards::trash(&profile, &path)
            });
            cx.spawn(async move |cx| {
                if let Err(e) = trashed.await {
                    let _ = cx.update(|cx| failed(e, this, cx));
                }
            })
            .detach();
        });
    }

    /// Create Project: a new project from the board as it stands, its agent
    /// on the board's model with the board attached and a picture of it on
    /// the card (`storyboard_project`). The board itself never changes, and
    /// it can make any number of projects.
    pub(crate) fn create_project_from_shown_storyboard(&mut self, cx: &mut Context<Self>) {
        let Some((_, board)) = self.shown_storyboard() else {
            return;
        };
        let (doc, path) = {
            let board = board.read(cx);
            (board.shared(), board.path().to_owned())
        };
        let model = self.storyboard_model(&doc);
        let picture = crate::storyboard_store::picture(doc.clone(), CARD_WIDTH, cx);
        self.message = format!("Creating a project from “{}”…", doc.name);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let request = cx
                .background_executor()
                .spawn(async move {
                    let picture = picture.recv_timeout(CARD_WAIT).ok().and_then(Result::ok);
                    crate::storyboard_project::FromStoryboard {
                        path,
                        board: doc.to_value(),
                        model,
                        summary: Some(pm_storyboard::flow::describe(&doc)),
                        picture: picture.map(|view| view.png),
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| v.create_project_from_storyboard(request, cx));
        })
        .detach();
    }

    /// The AI a project made from `doc` runs: the one its model picker
    /// chose, else the provider the person chose for agents (each on its
    /// default model).
    fn storyboard_model(&self, doc: &Arc<Document>) -> crate::storyboard_project::ModelChoice {
        match &doc.model {
            Some(choice) => crate::storyboard_project::ModelChoice {
                provider: choice.provider.name().to_owned(),
                model: choice.model.clone(),
                effort: choice.effort.clone().unwrap_or_default(),
            },
            None => crate::storyboard_project::ModelChoice {
                provider: self
                    .kernel
                    .state()
                    .settings
                    .get("agentProvider")
                    .and_then(|v| v.as_str())
                    .unwrap_or("aero")
                    .to_owned(),
                model: String::new(),
                effort: String::new(),
            },
        }
    }

    /// Something about a storyboard the person should hear: the window's
    /// status line, and a row in the Error Log.
    fn storyboard_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.errors.borrow_mut().push("Storyboard", &message);
        self.message = message;
        cx.notify();
    }

    /// A storyboard that couldn't be written is saved now: the status stops
    /// saying it couldn't (the Error Log keeps what happened).
    fn clear_save_notice(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.message.starts_with(&format!("Couldn’t save “{name}”")) {
            self.message.clear();
            cx.notify();
        }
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

    fn write_board(path: &Path, id: &str) {
        let json = format!(r#"{{"format":"powermove.storyboard","version":1,"id":"{id}","name":"Ent"}}"#);
        std::fs::write(path, json).unwrap();
    }

    #[test]
    fn a_card_finds_its_board_where_it_was_or_by_its_id_once_it_moved() {
        let dir = tempfile::tempdir().unwrap();
        let was = dir.path().join("Ent.pmstoryboard");
        write_board(&was, "ent00001");
        assert_eq!(linked_file(&was, "ent00001", dir.path()).as_deref(), Some(was.as_path()));
        // Renamed in Finder: found by its id.
        let now = dir.path().join("Ent Final.pmstoryboard");
        std::fs::rename(&was, &now).unwrap();
        assert_eq!(linked_file(&was, "ent00001", dir.path()).as_deref(), Some(now.as_path()));
        // Another board took its old name: still the one with its id.
        write_board(&was, "other001");
        assert_eq!(linked_file(&was, "ent00001", dir.path()).as_deref(), Some(now.as_path()));
        // A card with no id goes by its path; a board that's gone is none.
        assert_eq!(linked_file(&was, "", dir.path()).as_deref(), Some(was.as_path()));
        std::fs::remove_file(&now).unwrap();
        assert_eq!(linked_file(&now, "ent00001", dir.path()), None);
    }

    #[test]
    fn a_storyboard_that_couldnt_be_saved_asks_before_it_closes() {
        let one = vec![("Ent".to_owned(), "The storyboard could not be read or written: Permission denied (os error 13).".to_owned())];
        let alert = unsaved_alert(&one, Closing::Page);
        assert_eq!(alert.message, "“Ent” couldn’t be saved.");
        assert!(alert.informative.starts_with("The storyboard could not be read or written"), "{}", alert.informative);
        assert!(alert.informative.ends_with("or close and lose them."), "{}", alert.informative);
        assert_eq!(alert.labels(), ["Try Again", "Cancel", "Close Without Saving"]);
        assert!(alert.critical && alert.buttons[0].default && alert.buttons[2].destructive);
        let two = vec![one[0].clone(), ("Opening".to_owned(), "No space left.".to_owned())];
        let alert = unsaved_alert(&two, Closing::Quit);
        assert_eq!(alert.message, "2 storyboards couldn’t be saved.");
        assert!(alert.informative.contains("“Opening”: No space left."), "{}", alert.informative);
        assert!(alert.informative.ends_with("or quit and lose them."), "{}", alert.informative);
        assert_eq!(alert.labels(), ["Try Again", "Cancel", "Quit Without Saving"]);
    }

    #[test]
    fn a_page_is_titled_by_its_file_while_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Opening.pmstoryboard");
        assert_eq!(title(&page_id(&path)), None);
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(title(&page_id(&path)).as_deref(), Some("Opening"));
        let act = dir.path().join("Act 1:2.pmstoryboard");
        std::fs::write(&act, "{}").unwrap();
        assert_eq!(title(&page_id(&act)).as_deref(), Some("Act 1/2"));
    }
}
