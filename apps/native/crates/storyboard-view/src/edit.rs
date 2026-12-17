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
use pm_storyboard::{Document, Element, Id, Kind, Op, Weight};
use std::{rc::Rc, sync::Arc};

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
    /// The board as editing began, and what a growing note has pushed
    /// down (or a frame grown) since: each goes back as the note settles.
    before: Arc<Document>,
    pushed: Vec<Id>,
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

/// The least gap a neighbour pushed down keeps under what pushes it (less
/// when it stood closer to start with).
const KEEP: f64 = 40.;

/// What makes room for a note growing to height `h`: how far each element
/// under it in its frame moves down (`moves`), and the frames that grow to
/// keep it and those inside them (`grows`), in turn pushing down what
/// stands under them. Measured from the board `doc` as editing began.
///
/// Everything that stood below the note's bottom edge, across the whole
/// frame, keeps its gap to what moves above it (`KEEP` at most), and a
/// row moves as one: what stood level with something that moves moves as
/// far, so rows stay in line.
#[derive(Debug, Default, PartialEq)]
pub struct Room {
    pub moves: Vec<(Id, f64)>,
    pub grows: Vec<(Id, f64)>,
}

pub fn room_for(doc: &Document, id: Id, h: f64) -> Room {
    let mut room = Room::default();
    make_room(doc, id, h, &mut room);
    room
}

fn make_room(doc: &Document, id: Id, h: f64, room: &mut Room) {
    let Some(e) = doc.element(id) else { return };
    if h <= e.h + 0.5 {
        return;
    }
    let level = |a: &Element, b: &Element| a.y < b.y + b.h - 0.5 && b.y < a.y + a.h - 0.5;
    let mut moving = vec![(e, e.y + h)];
    let mut under: Vec<&Element> =
        doc.elements().iter().filter(|o| o.frame == e.frame && o.id != id && !o.is_arrow() && o.y >= e.y + e.h - 0.5).collect();
    under.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut row: Vec<(&Element, f64)> = Vec::new();
    for o in under {
        let pushed = moving
            .iter()
            .filter(|(m, _)| o.y >= m.y + m.h - 0.5)
            .map(|(m, bottom)| bottom + (o.y - (m.y + m.h)).clamp(0., KEEP) - o.y)
            .fold(0., f64::max);
        let dy = row.iter().filter(|(m, _)| level(m, o)).map(|(_, dy)| *dy).fold(pushed, f64::max);
        if dy > 0.5 {
            room.moves.push((o.id, dy));
            moving.push((o, o.y + o.h + dy));
            row.push((o, dy));
        }
    }
    let Some(frame) = e.frame.and_then(|f| doc.element(f)) else { return };
    let was = doc.children(frame.id).filter(|c| !c.is_arrow()).map(|c| c.y + c.h).fold(f64::MIN, f64::max);
    let now = moving.iter().map(|(_, bottom)| *bottom).fold(was, f64::max);
    let margin = (frame.y + frame.h - was).max(0.);
    let fh = now + margin - frame.y;
    if fh > frame.h + 0.5 {
        room.grows.push((frame.id, fh));
        make_room(doc, frame.id, fh, room);
    }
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
            before: doc.clone(),
            pushed: Vec::new(),
            _wake: wake,
        });
        let ops = self.note_growth(id, None, cx);
        if !ops.is_empty() {
            let key = format!("text-{}", self.gestures);
            self.apply(ops, Some(&key), cx);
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
    /// current text when `None`), never shorter than the user made it, and
    /// the moves that make room for it under it: nothing it grows over is
    /// left under it, and what it pushed goes back as it settles.
    fn note_growth(&mut self, id: Id, body: Option<&str>, cx: &Context<Self>) -> Vec<Op> {
        let Some(editor) = self.editor.as_mut().filter(|e| e.id == id) else { return Vec::new() };
        let doc = self.board.read(cx).shared();
        let Some(e) = doc.element(id) else { return Vec::new() };
        let Kind::Note(k) = &e.kind else { return Vec::new() };
        let h = note_fit(editor.user_h, note_text_height(&self.text_system, body.unwrap_or(&k.text), e.w));
        let mut ops = Vec::new();
        if (h - e.h).abs() > 0.5 {
            ops.push(Op::Resize { id, x: e.x, y: e.y, w: e.w, h });
        }
        let room = room_for(&editor.before, id, h);
        for (o, _) in room.moves.iter().chain(&room.grows) {
            if !editor.pushed.contains(o) {
                editor.pushed.push(*o);
            }
        }
        for o in &editor.pushed {
            let (Some(was), Some(now)) = (editor.before.element(*o), doc.element(*o)) else { continue };
            let dy = room.moves.iter().find(|(m, _)| m == o).map_or(0., |(_, dy)| *dy);
            let fh = room.grows.iter().find(|(g, _)| g == o).map_or(was.h, |(_, h)| *h);
            let to = was.y + dy - now.y;
            if to.abs() > 0.01 {
                ops.push(Op::Move { ids: vec![*o], dx: 0., dy: to });
            }
            if (fh - now.h).abs() > 0.01 {
                ops.push(Op::Resize { id: *o, x: now.x, y: now.y + to, w: now.w, h: fh });
            }
        }
        ops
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

    /// A frame (0,0 600×600) holding notes A (40,40 200×200) and B under
    /// it (40,280), C beside A (280,40) and D far under (40,520 200×40),
    /// and a note E under the frame (0,700).
    fn stacked() -> (Document, [Id; 6]) {
        use pm_storyboard::Note;
        let ids = ["FrameAAA", "NoteAAAA", "NoteBBBB", "NoteCCCC", "NoteDDDD", "NoteEEEE"].map(|s| Id::parse(s).unwrap());
        let [f, a, b, c, d, e] = ids;
        let note = |id, x, y, h| {
            let mut n = Element::new(id, x, y, 200., h, Kind::Note(Note::default()));
            n.frame = Some(f);
            n
        };
        let mut below = Element::new(e, 0., 700., 200., 200., Kind::Note(Note::default()));
        below.frame = None;
        let elements = [
            Element::new(f, 0., 0., 600., 600., Kind::Frame(Default::default())),
            note(a, 40., 40., 200.),
            note(b, 40., 280., 200.),
            note(c, 280., 40., 200.),
            note(d, 40., 520., 40.),
            below,
        ];
        let mut doc = Document::new("Stacked");
        doc.apply(&elements.map(|element| Op::Add { element, index: None })).unwrap();
        (doc, ids)
    }

    #[test]
    fn a_growing_note_pushes_what_stands_under_it_down_and_never_rests_on_it() {
        let (doc, [f, a, b, c, d, e]) = stacked();
        assert_eq!(room_for(&doc, a, 200.), Room::default(), "a note at its own height moves nothing");
        // 30 taller: B keeps its 40 gap; D, 40 under B, keeps it too; C
        // beside A stays.
        let room = room_for(&doc, a, 230.);
        assert_eq!(room.moves, vec![(b, 30.), (d, 30.)]);
        assert!(!room.moves.iter().any(|(id, _)| *id == c));
        // The frame grows to keep its 40 margin under D, and pushes E,
        // 100 under it, once the 40 it keeps is used up.
        assert_eq!(room.grows, vec![(f, 630.)]);
        assert!(room.moves.iter().all(|(id, _)| *id != e));
        let room = room_for(&doc, a, 330.);
        assert_eq!(room.grows, vec![(f, 730.)]);
        assert!(room.moves.contains(&(e, 70.)), "{room:?}");
    }

    #[test]
    fn a_row_under_a_growing_note_moves_as_one_and_stays_in_line() {
        use pm_storyboard::Note;
        // The Type Specimen row: a 160 note, and under it, 40 apart, the big
        // note, a card beside it, and a circle whose top sits 6 lower; a
        // diamond off to the right, level with them.
        let ids = ["FrameAAA", "Note0000", "NoteBig1", "Rect0001", "Ellp0001", "Diam0001"].map(|s| Id::parse(s).unwrap());
        let [f, small, big, card, circle, diamond] = ids;
        let at = |id, x, y, w, h| {
            let mut n = Element::new(id, x, y, w, h, Kind::Note(Note::default()));
            n.frame = Some(f);
            n
        };
        let elements = [
            Element::new(f, 0., 0., 1280., 780., Kind::Frame(Default::default())),
            at(small, 40., 236., 160., 160.),
            at(big, 40., 436., 300., 300.),
            at(card, 380., 436., 260., 140.),
            at(circle, 680., 442., 160., 160.),
            at(diamond, 1080., 436., 160., 160.),
        ];
        let mut doc = Document::new("Row");
        doc.apply(&elements.map(|element| Op::Add { element, index: None })).unwrap();
        let room = room_for(&doc, small, 214.);
        let moved = |id| room.moves.iter().find(|(m, _)| *m == id).map(|(_, dy)| *dy);
        assert_eq!(moved(big), Some(54.));
        for other in [card, circle, diamond] {
            assert_eq!(moved(other), Some(54.), "{other} moves with its row");
        }
        assert_eq!(room.grows, vec![(f, 834.)], "the frame keeps its 44 margin under the big note");
    }

    #[test]
    fn a_double_click_takes_the_word() {
        assert_eq!(word_at("hold two beats", 6), (5, 8));
        assert_eq!(word_at("hold", 0), (0, 4));
    }
}
