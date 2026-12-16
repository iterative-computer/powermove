//! The keyboard on the canvas, with FigJam's and Figma's keys: a tool's
//! letter picks it (A again bends or straightens arrows), Space holds the
//! hand (and a tap of it shows the selection's files in Quick Look, as
//! Finder does), Escape steps back, the arrows nudge (Shift by 10) and the
//! edit keys act on the selection. The app's menus reach the same methods.
use crate::{canvas::Canvas, tool::Tool};
use gpui::*;
use pm_storyboard::{ArrowStyle, Id, Kind, Op};

/// A nudge, and a nudge with Shift (canvas units).
const NUDGE: f64 = 1.;
const NUDGE_FAR: f64 = 10.;
/// Space let go within this many seconds, with no drag, is a tap.
const TAP: f64 = 0.3;

impl Canvas {
    pub(crate) fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        let k = &e.keystroke;
        let m = k.modifiers;
        let key = k.key.as_str();
        let command = m.platform && !m.control && !m.alt;
        let plain = !m.platform && !m.control && !m.alt && !m.function;
        let handled = match key {
            "space" if plain => {
                if !self.space {
                    self.space = true;
                    self.space_tap = (!e.is_held).then(|| self.now());
                    cx.notify();
                }
                true
            }
            "escape" => {
                self.escape(cx);
                true
            }
            "backspace" | "delete" if plain => {
                self.delete_selection(cx);
                true
            }
            "left" | "right" | "up" | "down" if plain && !self.selected.is_empty() => {
                let d = if m.shift { NUDGE_FAR } else { NUDGE };
                let (dx, dy) = match key {
                    "left" => (-d, 0.),
                    "right" => (d, 0.),
                    "up" => (0., -d),
                    _ => (0., d),
                };
                self.nudge(dx, dy, e.is_held, cx);
                true
            }
            "enter" if plain => self.edit_selected(cx),
            _ if command => match (key, m.shift) {
                ("a", false) => {
                    self.select_all(cx);
                    true
                }
                ("c", false) => {
                    self.copy(cx);
                    true
                }
                ("x", false) => {
                    self.cut(cx);
                    true
                }
                ("v", false) => {
                    self.paste(window, cx);
                    true
                }
                ("d", false) => {
                    self.duplicate(cx);
                    true
                }
                ("z", false) => {
                    self.undo(cx);
                    true
                }
                ("z", true) => {
                    self.redo(cx);
                    true
                }
                ("=" | "+", _) => {
                    self.zoom_step(false, cx);
                    true
                }
                ("-", _) => {
                    self.zoom_step(true, cx);
                    true
                }
                ("0", false) => {
                    self.zoom_actual(cx);
                    true
                }
                _ => false,
            },
            // AppKit names a shifted digit by what it types ("!"), with no Shift.
            "1" | "!" if (m.shift || key == "!") && !m.platform => {
                self.zoom_fit(cx);
                true
            }
            "2" | "@" if (m.shift || key == "@") && !m.platform => {
                self.zoom_selection(cx);
                true
            }
            _ if plain && !m.shift => match Tool::for_key(key) {
                Some(tool) => {
                    if tool == Tool::Arrow && self.tool == Tool::Arrow {
                        self.toggle_arrow_style(cx);
                    }
                    self.set_tool(tool, cx);
                    true
                }
                None => false,
            },
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    pub(crate) fn key_up(&mut self, e: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "space" && self.space {
            self.space = false;
            let tapped = self.space_tap.take().is_some_and(|at| self.now() - at < TAP);
            if tapped && self.gesture.is_none() {
                self.quick_look(cx);
            }
            cx.notify();
        }
    }

    /// Quick Look of the selection's files (closed again if it shows them).
    pub fn quick_look(&mut self, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).shared();
        let files: Vec<(std::path::PathBuf, String)> = self
            .selected
            .iter()
            .filter_map(|id| doc.element(*id))
            .filter_map(|e| {
                let (media, title) = match &e.kind {
                    Kind::Footage(k) => (&k.media, None),
                    Kind::Image(k) => (&k.media, None),
                    Kind::Html(k) => (&k.media, None),
                    Kind::File(k) => (&k.media, None),
                    Kind::Youtube(k) => (k.media.as_ref()?, k.title.clone()),
                    _ => return None,
                };
                let name = e.name.clone().or(title).unwrap_or_else(|| media.file_name().to_string());
                Some((std::path::PathBuf::from(&media.path), name))
            })
            .collect();
        crate::quick_look::toggle(files, self.host.as_deref());
    }

    /// The pointer can change with a modifier (Option to copy as it drags).
    pub(crate) fn modifiers_changed(&mut self, _e: &ModifiersChangedEvent, _window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// Escape steps back one thing: a drag, a page in use, a comment, a
    /// tool, the selection.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if self.live.is_some() {
            self.close_live(cx);
        } else if self.gesture.take().is_some() {
            self.draft = None;
            self.marquee = None;
            self.guides.clear();
            self.magnets = None;
            self.bind = None;
            self.seal(cx);
        } else if self.composing.is_some() {
            self.close_comment(cx);
        } else if self.tool != Tool::Select {
            self.set_tool(Tool::Select, cx);
        } else {
            self.selected.clear();
        }
        cx.notify();
    }

    /// The A key on the arrow tool: new arrows bend or run straight, and so
    /// do the selected ones.
    pub(crate) fn toggle_arrow_style(&mut self, cx: &mut Context<Self>) {
        let style = match self.arrow_style {
            ArrowStyle::Curved => ArrowStyle::Straight,
            ArrowStyle::Straight => ArrowStyle::Curved,
        };
        self.set_arrow_style(style, cx);
    }

    /// The style new arrows take, given to the selected arrows too (one undo
    /// step); the arrow tool's button and menu show it.
    pub(crate) fn set_arrow_style(&mut self, style: ArrowStyle, cx: &mut Context<Self>) {
        self.arrow_style = style;
        let doc = self.board.read(cx).doc();
        let value = serde_json::to_value(style).unwrap_or_default();
        let ops: Vec<Op> = self
            .selected
            .iter()
            .filter_map(|id| doc.element(*id))
            .filter(|e| matches!(&e.kind, Kind::Arrow(a) if a.style != style))
            .map(|e| {
                let mut set = serde_json::Map::new();
                set.insert("style".into(), value.clone());
                Op::Update { id: e.id, set }
            })
            .collect();
        if !ops.is_empty() {
            self.apply(ops, None, cx);
        }
        cx.notify();
    }

    /// Moves the selection by a step; a held key is one undo step.
    fn nudge(&mut self, dx: f64, dy: f64, held: bool, cx: &mut Context<Self>) {
        let ids: Vec<Id> = self.movable(self.board.read(cx).doc());
        if ids.is_empty() {
            return;
        }
        if !held {
            self.gestures += 1;
            self.seal(cx);
        }
        let key = format!("nudge-{}", self.gestures);
        self.apply(vec![Op::Move { ids, dx, dy }], Some(&key), cx);
    }

    /// The selected elements a move carries: not locked, and not inside a
    /// frame that is itself selected (the frame carries them).
    pub(crate) fn movable(&self, doc: &pm_storyboard::Document) -> Vec<Id> {
        self.selected
            .iter()
            .copied()
            .filter(|id| {
                doc.element(*id)
                    .is_some_and(|e| !e.locked && !e.frame.is_some_and(|f| self.selected.contains(&f)))
            })
            .collect()
    }

    /// Return edits the one selected note, text or shape (or frame title).
    fn edit_selected(&mut self, cx: &mut Context<Self>) -> bool {
        let [id] = self.selected[..] else { return false };
        let editable = matches!(
            self.board.read(cx).doc().element(id).map(|e| &e.kind),
            Some(Kind::Note(_) | Kind::Text(_) | Kind::Shape(_) | Kind::Frame(_))
        );
        if editable {
            self.edit_text(id, None, cx);
        }
        editable
    }

    /// Selects everything on the board (frames carry what is in them).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = self.board.read(cx).doc().elements().iter().filter(|e| e.frame.is_none()).map(|e| e.id).collect();
        cx.notify();
    }

    /// Removes the selection (a frame takes its elements), as one undo step.
    pub fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).doc();
        let ops: Vec<Op> = self
            .selected
            .iter()
            .filter_map(|id| doc.element(*id))
            .filter(|e| !e.locked && !e.frame.is_some_and(|f| self.selected.contains(&f)))
            .map(|e| Op::Remove { id: e.id })
            .collect();
        if ops.is_empty() {
            return;
        }
        self.seal(cx);
        if self.apply(ops, None, cx).is_some() {
            self.selected.clear();
        }
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.finish_editing(cx);
        self.seal(cx);
        if let Err(e) = self.board.update(cx, |b, cx| b.undo(cx)) {
            cx.emit(crate::canvas::CanvasEvent::Notice(e.to_string()));
        }
        cx.notify();
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.finish_editing(cx);
        if let Err(e) = self.board.update(cx, |b, cx| b.redo(cx)) {
            cx.emit(crate::canvas::CanvasEvent::Notice(e.to_string()));
        }
        cx.notify();
    }
}
