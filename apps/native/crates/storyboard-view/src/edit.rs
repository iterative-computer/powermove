//! Editing text where it stands on the board: a note's, a text's or a
//! shape's words, or a frame's title. An invisible AppKit text view owns
//! typing, input methods, dictation and spelling (`TextKind::Canvas`); the
//! board holds the text as it is typed, the canvas draws it exactly as it
//! reads, lays the selection under it and hands the system's insertion
//! point the caret's place. One editing session is one undo step.
use crate::{
    canvas::Canvas,
    paint::{self, Scene},
    theme,
};
use gpui::*;
use pm_storyboard::{Element, Id, Kind, Op, Weight};
use std::rc::Rc;

/// Which words of the element are being edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    /// A note's, a text's or a shape's text.
    Text,
    /// A frame's title.
    Title,
}

/// Where the text is laid out on screen, from the last paint.
struct Placed {
    shaped: Option<ShapedText>,
    origin: Point<Pixels>,
    line_height: Pixels,
    clip: Bounds<Pixels>,
    width: Pixels,
    align: TextAlign,
}

pub struct TextEditor {
    pub id: Id,
    pub field: Field,
    slot: Option<Rc<gpui_macos::native_text::NativeTextSlot>>,
    /// The coalescing key that keeps the session one undo step.
    pub key: String,
    /// The text as the editor holds it.
    pub value: String,
    /// The selection, in UTF-16 units (AppKit's).
    selection: (usize, usize),
    /// A drag selecting from this UTF-16 offset.
    anchor: Option<usize>,
    placed: Option<Placed>,
    /// Where the press that began editing landed: the caret goes there once
    /// the text is laid out.
    pending: Option<Point<Pixels>>,
    /// A text element's height its text needs (canvas units), for the
    /// canvas to apply after the paint that measured it.
    pub fit: Option<f64>,
    /// The height the element had when editing began: a note grows past
    /// it to show everything typed, and settles back to it as words go.
    user_h: f64,
    _wake: Option<Task<()>>,
}

/// The UTF-8 offset of UTF-16 offset `u` in `s`.
pub fn byte_of(s: &str, u: usize) -> usize {
    let mut units = 0;
    for (i, ch) in s.char_indices() {
        if units >= u {
            return i;
        }
        units += ch.len_utf16();
    }
    s.len()
}

/// The UTF-16 offset of UTF-8 offset `b` in `s`.
pub fn utf16_of(s: &str, b: usize) -> usize {
    s[..b.min(s.len())].encode_utf16().count()
}

/// The word round UTF-16 offset `u`, in UTF-16 offsets.
fn word_at(s: &str, u: usize) -> (usize, usize) {
    let b = byte_of(s, u);
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '\'';
    let start = s[..b].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(b, |(i, _)| i);
    let end = s[b..].char_indices().find(|(_, c)| !is_word(*c)).map_or(s.len(), |(i, _)| b + i);
    (utf16_of(s, start), utf16_of(s, end))
}

/// The text a field shows.
pub fn field_text(e: &Element, field: Field) -> Option<String> {
    match (&e.kind, field) {
        (Kind::Note(k), Field::Text) => Some(k.text.clone()),
        (Kind::Text(k), Field::Text) => Some(k.text.clone()),
        (Kind::Shape(k), Field::Text) => Some(k.text.clone().unwrap_or_default()),
        (Kind::Frame(k), Field::Title) => Some(k.title.clone()),
        _ => None,
    }
}

/// The width (canvas units) a hugging text's box takes for `body`: its
/// widest line, and room for the caret after it.
pub fn hug_width(ts: &WindowTextSystem, k: &pm_storyboard::Text, body: &str) -> f64 {
    let widest = body
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let runs = [paint::run(line.len(), hsla(0., 0., 1., 1.), paint::weight(k.weight))];
            f64::from(f32::from(ts.layout_line(line, px(k.size as f32), &runs).width))
        })
        .fold(0., f64::max);
    widest.ceil() + HUG_ROOM
}

/// Room a hugging text keeps after its words for the caret (canvas units).
const HUG_ROOM: f64 = 3.;

/// The op that sets a field to `value`.
fn set_op(id: Id, field: Field, value: &str) -> Op {
    let mut set = serde_json::Map::new();
    let name = if field == Field::Title { "title" } else { "text" };
    set.insert(name.into(), serde_json::Value::String(value.into()));
    Op::Update { id, set }
}

/// The height (canvas units) a note's words take inside its inset at
/// width `w`, measured at document size whatever the zoom.
pub fn note_text_height(ts: &WindowTextSystem, body: &str, w: f64) -> f64 {
    let ui = theme::ui();
    let line = theme::NOTE_TEXT * f64::from(ui.reading_leading);
    if body.is_empty() {
        return line;
    }
    let wrap = (w - 2. * theme::NOTE_PAD).max(1.);
    let runs = [paint::run(body.len(), hsla(0., 0., 1., 1.), ui.regular)];
    match ts.shape_text(body.to_string(), px(theme::NOTE_TEXT as f32), &runs, Some(px(wrap as f32)), None) {
        Ok(s) => f64::from(f32::from(s.size(px(line as f32)).height)).max(line),
        Err(_) => line,
    }
}

/// A note's height: the user's own, or taller when its words need more.
pub fn note_fit(user_h: f64, text_h: f64) -> f64 {
    user_h.max((text_h + 2. * theme::NOTE_PAD).ceil())
}

/// The height (canvas units) a text element's words need at its width.
pub fn text_height(body: &str, size: f64, w: Weight, width: f64, window: &mut Window, cx: &mut App) -> f64 {
    let _ = cx;
    let line = size * f64::from(theme::text_leading(size));
    if body.is_empty() {
        return line;
    }
    let shaped = window.text_system().shape_text(
        body.to_string(),
        px(size as f32),
        &[paint::run(body.len(), hsla(0., 0., 1., 1.), paint::weight(w))],
        Some(px(width as f32)),
        None,
    );
    match shaped {
        Ok(s) => f64::from(f32::from(s.size(px(line as f32)).height)).max(line),
        Err(_) => line,
    }
}

impl TextEditor {
    /// Whether a window position falls on the text being edited.
    pub fn contains(&self, at: Point<Pixels>) -> bool {
        self.placed.as_ref().is_some_and(|p| p.clip.contains(&at))
    }

    pub fn dragging(&self) -> bool {
        self.anchor.is_some()
    }

    fn index_at(&self, at: Point<Pixels>) -> usize {
        let Some(p) = &self.placed else { return 0 };
        let Some(shaped) = &p.shaped else { return 0 };
        let local = point(at.x - p.origin.x, at.y - p.origin.y);
        let b = match shaped.closest_byte_index_for_pixel_point(local, p.line_height) {
            Ok(i) | Err(i) => i,
        };
        utf16_of(&self.value, b)
    }

    /// A press on the text: the caret there, a word on a double click, all
    /// of it on a triple; Shift extends.
    pub fn press(&mut self, at: Point<Pixels>, clicks: usize, shift: bool, cx: &mut App) {
        let _ = cx;
        let u = self.index_at(at);
        let (a, b) = match clicks {
            2 => word_at(&self.value, u),
            n if n >= 3 => (0, self.value.encode_utf16().count()),
            _ if shift => (self.selection.0.min(u), self.selection.0.max(u)),
            _ => (u, u),
        };
        self.anchor = (clicks == 1).then_some(if shift { self.selection.0 } else { u });
        self.select(a, b);
    }

    pub fn drag_to(&mut self, at: Point<Pixels>, cx: &mut App) {
        let _ = cx;
        let Some(anchor) = self.anchor else { return };
        let u = self.index_at(at);
        self.select(anchor.min(u), anchor.max(u));
    }

    pub fn release(&mut self) {
        self.anchor = None;
    }

    fn select(&mut self, a: usize, b: usize) {
        self.selection = (a, b);
        if let Some(slot) = &self.slot {
            slot.set_selection(a, b);
        }
    }

    /// Draws the selection under the caret, places the system's insertion
    /// point and the invisible text view, and measures a text element.
    pub fn paint(&mut self, scene: &Scene<'_>, window: &mut Window, cx: &mut App) {
        let _ = cx;
        let Some(e) = scene.doc.element(self.id) else { return };
        let placed = match self.field {
            Field::Title => title_place(scene, e, &self.value, window),
            Field::Text => text_place(scene, e, &self.value, window),
        };
        let Some(placed) = placed else {
            if let Some(slot) = &self.slot {
                slot.hide();
            }
            return;
        };
        self.placed = Some(placed);
        if let Some(at) = self.pending.take() {
            let u = self.index_at(at);
            self.select(u, u);
        }
        let Some(placed) = self.placed.take() else { return };
        if let Kind::Text(t) = &e.kind {
            let h = placed
                .shaped
                .as_ref()
                .map_or(placed.line_height, |s| s.size(placed.line_height).height.max(placed.line_height));
            let h = f64::from(f32::from(h)) / scene.zoom();
            let _ = t;
            if (h - e.h).abs() > 0.5 {
                self.fit = Some(h);
            }
        }
        let (a, b) = self.selection;
        let pos = |u: usize| -> Point<Pixels> {
            let byte = byte_of(&self.value, u);
            let local = placed
                .shaped
                .as_ref()
                .and_then(|s| s.visual_position_for_byte_index(byte, placed.line_height))
                .unwrap_or_else(|| empty_caret(&placed));
            point(placed.origin.x + local.x, placed.origin.y + local.y)
        };
        let lh = placed.line_height;
        let caret = if a == b {
            let p = pos(a);
            Some(Bounds::new(p, size(px(2.), lh)))
        } else {
            let (p, q) = (pos(a), pos(b));
            let fill = theme::accent(0.35);
            let left = placed.origin.x;
            let right = placed.origin.x + placed.width;
            let mut y = p.y;
            while y <= q.y + px(0.5) {
                let x0 = if y == p.y { p.x } else { left };
                let x1 = if (y - q.y).abs() < px(0.5) { q.x } else { right };
                if x1 > x0 {
                    window.paint_quad(PaintQuad::new(Bounds::new(point(x0, y), size(x1 - x0, lh))).background(fill));
                }
                y += lh;
            }
            None
        };
        if let Some(slot) = &self.slot {
            let rect = |b: Bounds<Pixels>| crate::chrome::ns_rect(b);
            slot.stage(rect(placed.clip), rect(scene.whole()));
            slot.stage_caret(caret.map(|c| (rect(c), rect(placed.clip.dilate(px(4.))))));
            slot.stage_input_rect(caret.map(rect));
        }
        self.placed = Some(placed);
    }
}

fn empty_caret(p: &Placed) -> Point<Pixels> {
    match p.align {
        TextAlign::Center => point(p.width / 2., px(0.)),
        TextAlign::Right => point(p.width, px(0.)),
        _ => point(px(0.), px(0.)),
    }
}

/// Where an element's words are laid out on screen.
fn text_place(scene: &Scene<'_>, e: &Element, body: &str, window: &mut Window) -> Option<Placed> {
    let laid = paint::layout_text(scene, e, body, window)?;
    Some(Placed {
        shaped: laid.shaped,
        origin: laid.origin,
        line_height: laid.line_height,
        clip: laid.clip,
        width: laid.width,
        align: laid.align,
    })
}

/// Where a frame's title is laid out on screen.
fn title_place(scene: &Scene<'_>, e: &Element, body: &str, window: &mut Window) -> Option<Placed> {
    let b = scene.bounds(&crate::geometry::element_rect(e));
    let size_ = theme::ui().label;
    let line_height = px(size_ * 1.25);
    let origin = point(b.origin.x, b.origin.y - px(theme::FRAME_TITLE_GAP) - line_height);
    let width = b.size.width.max(px(120.));
    let shaped = (!body.is_empty())
        .then(|| {
            window
                .text_system()
                .shape_text(body.to_string(), px(size_), &[paint::run(body.len(), theme::white(1.), theme::ui().medium)], None, None)
                .ok()
        })
        .flatten();
    Some(Placed {
        shaped,
        origin,
        line_height,
        clip: Bounds::new(origin, size(width, line_height)),
        width,
        align: TextAlign::Left,
    })
}

impl Canvas {
    /// Starts editing element `id`'s words (a frame's title), the caret
    /// where the press at `at` (window points) landed, or at the end.
    pub(crate) fn edit_text(&mut self, id: Id, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.id == id) {
            return;
        }
        self.finish_editing(cx);
        let doc = self.board.read(cx).shared();
        let Some(e) = doc.element(id) else { return };
        let field = if e.is_frame() { Field::Title } else { Field::Text };
        let Some(value) = field_text(e, field) else { return };
        let slot = self.host.as_ref().map(|view| {
            Rc::new(gpui_macos::native_text::NativeTextSlot::new(
                view,
                gpui_macos::native_text::TextKind::Canvas,
                if field == Field::Title { "Frame title" } else { "Text" },
                &value,
            ))
        });
        let wake = slot.as_ref().map(|slot| {
            let (tx, rx) = async_channel::bounded::<()>(1);
            slot.on_event(Rc::new(move || {
                let _ = tx.try_send(());
            }));
            cx.spawn(async move |this, cx| {
                while rx.recv().await.is_ok() {
                    if this.update(cx, |c, cx| c.editor_events(cx)).is_err() {
                        break;
                    }
                }
            })
        });
        let end = value.encode_utf16().count();
        let selection = if field == Field::Title { (0, end) } else { (end, end) };
        if let Some(slot) = &slot {
            slot.begin_editing();
            slot.set_selection(selection.0, selection.1);
        }
        self.gestures += 1;
        self.editor = Some(TextEditor {
            id,
            field,
            slot,
            key: format!("text-{}", self.gestures),
            value,
            selection,
            anchor: None,
            placed: None,
            pending: at,
            fit: None,
            user_h: e.h,
            _wake: wake,
        });
        if let Some(op) = self.note_growth(id, None, cx) {
            let key = format!("text-{}", self.gestures);
            self.apply(vec![op], Some(&key), cx);
        }
        cx.notify();
    }

    /// What the text view reported: typing goes to the board, the
    /// selection is drawn, Escape, Return-to-commit and leaving end editing.
    pub(crate) fn editor_events(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let Some(slot) = editor.slot.clone() else { return };
        let mut finish = false;
        let mut changed = None;
        for event in slot.take_events() {
            match event {
                gpui_macos::native_text::TextEvent::Changed(text) => changed = Some(text),
                gpui_macos::native_text::TextEvent::Selection { start, end } => editor.selection = (start, end),
                gpui_macos::native_text::TextEvent::Key(key) => {
                    if matches!(key, "commit" | "escape") {
                        finish = true;
                    }
                }
                gpui_macos::native_text::TextEvent::Blurred
                | gpui_macos::native_text::TextEvent::Committed(_)
                | gpui_macos::native_text::TextEvent::Cancelled => finish = true,
                gpui_macos::native_text::TextEvent::Submitted(_) => finish = true,
            }
        }
        if let Some(text) = changed
            && text != editor.value
        {
            editor.value = text.clone();
            let (id, field, key) = (editor.id, editor.field, editor.key.clone());
            let mut ops = vec![set_op(id, field, &text)];
            if let Some(e) = self.board.read(cx).doc().element(id)
                && let Kind::Text(k) = &e.kind
                && k.hug
            {
                let w = hug_width(&self.text_system, k, &text);
                let x = match k.align {
                    pm_storyboard::Align::Left => e.x,
                    pm_storyboard::Align::Center => e.x + (e.w - w) / 2.,
                    pm_storyboard::Align::Right => e.x + e.w - w,
                };
                ops.push(Op::Resize { id, x, y: e.y, w, h: e.h });
            }
            ops.extend(self.note_growth(id, Some(&text), cx));
            self.apply(ops, Some(&key), cx);
        }
        if finish {
            self.finish_editing(cx);
        }
        cx.notify();
    }

    /// The resize a note being edited needs to show all of `body` (its
    /// current text when `None`): never shorter than the user made it.
    fn note_growth(&self, id: Id, body: Option<&str>, cx: &Context<Self>) -> Option<Op> {
        let user_h = self.editor.as_ref().filter(|e| e.id == id)?.user_h;
        let e = self.board.read(cx).doc().element(id)?;
        let Kind::Note(k) = &e.kind else { return None };
        let h = note_fit(user_h, note_text_height(&self.text_system, body.unwrap_or(&k.text), e.w));
        ((h - e.h).abs() > 0.5).then_some(Op::Resize { id, x: e.x, y: e.y, w: e.w, h })
    }

    /// Applies a text element's measured height (from the paint).
    pub(crate) fn fit_edited(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else { return };
        let Some(h) = editor.fit.take() else { return };
        let (id, key) = (editor.id, editor.key.clone());
        let at = self.board.read(cx).doc().element(id).map(|e| (e.x, e.y, e.w));
        if let Some((x, y, w)) = at {
            self.apply(vec![Op::Resize { id, x, y, w, h }], Some(&key), cx);
        }
    }

    /// Ends editing: the session becomes one undo step, and a text left
    /// empty goes.
    pub(crate) fn finish_editing(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.take() else { return };
        if let Some(slot) = &editor.slot {
            slot.blur();
            slot.hide();
        }
        let empty = matches!(
            self.board.read(cx).doc().element(editor.id).map(|e| &e.kind),
            Some(Kind::Text(t)) if t.text.trim().is_empty()
        );
        if empty {
            self.apply(vec![Op::Remove { id: editor.id }], Some(&editor.key), cx);
            self.selected.retain(|id| *id != editor.id);
        }
        self.seal(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn offsets_convert_between_utf8_and_utf16() {
        let s = "a😀b";
        assert_eq!(byte_of(s, 0), 0);
        assert_eq!(byte_of(s, 1), 1);
        assert_eq!(byte_of(s, 3), 5);
        assert_eq!(utf16_of(s, 5), 3);
        assert_eq!(utf16_of(s, 99), 4);
    }

    #[test]
    fn a_note_grows_to_its_words_and_settles_back_to_the_users_height() {
        let line = theme::NOTE_TEXT * f64::from(theme::ui().reading_leading);
        let pad = 2. * theme::NOTE_PAD;
        assert_eq!(note_fit(66., line), 66., "one line sits in the height the user drew");
        assert_eq!(note_fit(66., line * 2.), (line * 2. + pad).ceil(), "a second line typed past the bottom grows the note");
        assert_eq!(note_fit(66., line * 12.), (line * 12. + pad).ceil(), "a pasted paragraph shows in full");
        assert_eq!(note_fit(240., line * 2.), 240., "a tall note keeps the height it was given");
        assert!(note_fit(66., line * 2.) > note_fit(66., line), "deleting words lets a grown note settle back");
    }

    #[test]
    fn a_double_click_takes_the_word() {
        assert_eq!(word_at("hold two beats", 6), (5, 8));
        assert_eq!(word_at("hold", 0), (0, 4));
    }
}
