//! The pointer and the trackpad on the canvas: what a press lands on, the
//! drag it starts (moving, resizing, sweeping, panning, drawing), and the
//! ops a finished gesture leaves on the board.
use crate::{
    camera::Rect,
    canvas::{Canvas, CanvasEvent, Hover},
    geometry::{self, Handle, P},
    paint::{self, Draft, DraftBox, Fix},
    theme,
    tool::Tool,
};
use gpui::*;
use pm_storyboard::{
    Anchor, Arrow, Color, Document, Element, End, Id, Kind, Op, ShapeKind, Side, Sketch, Stroke,
    freehand,
    geometry::{self as model, ArrowEnd, HitTest, Part},
    kurbo,
};

/// How far the pointer moves before a press becomes a drag (screen).
const DRAG_FROM: f32 = 3.;
/// A corner handle's reach, and an edge's (screen).
const HANDLE_REACH: f64 = 7.;
const EDGE_REACH: f64 = 4.;
/// Edges resize only along a side at least this long (screen): room for
/// an edge between the corners' reach, so a line of 12 pt text keeps its
/// sides to set its width by.
const EDGE_FROM: f64 = 2. * HANDLE_REACH + 8.;
/// A magnet catches the pointer this near (screen).
const MAGNET_REACH: f64 = 14.;
/// The smallest box a resize leaves (canvas units).
const LEAST: f64 = 8.;
/// A drawn box shorter than this (screen) is a click: the default size.
const CLICK_BOX: f64 = 4.;
/// Strokes join the sketch they start this near (canvas units).
const SKETCH_JOIN: f64 = 400.;

/// What a press landed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Target {
    Empty,
    /// An element's body (a frame's: its empty inside).
    Body(Id),
    /// A frame's title strip.
    Title(Id),
    /// A handle of the selection box.
    Handle(Handle),
    /// An end of a selected arrow.
    End(Id, ArrowEnd),
    /// A frame's AI button.
    Sparkle(Id),
    /// A comment pin.
    Pin(Id),
    /// A clip's play mark.
    Play(Id),
    /// A playing clip's speaker mark.
    Sound(Id),
    /// Locate… or Try Again on a tile whose file couldn't be shown.
    Fix(Id, Fix),
}

pub(crate) enum Gesture {
    /// Pressed, not yet dragged.
    Press { at: Point<Pixels>, from: P, target: Target, alt: bool },
    Move {
        from: P,
        applied: (f64, f64),
        ids: Vec<Id>,
        key: String,
        start: Rect,
        others: Vec<kurbo::Rect>,
    },
    Resize { handle: Handle, start: Rect, items: Vec<(Id, Rect)>, key: String, keep: bool },
    Marquee { from: P, base: Vec<Id> },
    Pan { last: Point<Pixels> },
    Draw { kind: DraftBox, from: P, to: P },
    Arrow { from: End, start: P },
    ArrowEnd { id: Id, end: ArrowEnd, key: String },
    Stroke { points: Vec<[f64; 3]> },
}

impl Gesture {
    /// The pointer the gesture shows while it lasts.
    pub(crate) fn cursor(&self) -> Option<CursorStyle> {
        match self {
            Gesture::Move { .. } => Some(CursorStyle::Arrow),
            Gesture::Resize { handle, .. } => Some(handle.cursor()),
            Gesture::Pan { .. } => Some(CursorStyle::ClosedHand),
            Gesture::Draw { .. } | Gesture::Arrow { .. } | Gesture::Stroke { .. } => Some(CursorStyle::Crosshair),
            _ => None,
        }
    }
}

fn distance(a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let (dx, dy) = (f32::from(a.x - b.x), f32::from(a.y - b.y));
    (dx * dx + dy * dy).sqrt()
}

/// Footage, or a YouTube video that has landed: what plays inline and skims
/// under the pointer.
pub(crate) fn plays(e: &Element) -> bool {
    match &e.kind {
        Kind::Footage(_) => true,
        Kind::Youtube(k) => k.download == pm_storyboard::Download::Ready && k.media.is_some(),
        _ => false,
    }
}

/// Media keep their aspect when resized; everything else when Shift is down.
fn keeps_aspect(e: &Element) -> bool {
    matches!(e.kind, Kind::Footage(_) | Kind::Image(_) | Kind::Youtube(_) | Kind::Html(_))
}

impl Canvas {
    fn hit_test(&self, doc: &Document, p: P) -> Option<model::Hit> {
        let test = HitTest::new(self.camera.zoom).with_selection(&self.selected);
        model::hit_test(doc, geometry::kpoint(p), &test)
    }

    /// The selection's box (outlines included), in canvas units, when it
    /// can be resized: not empty, not all arrows, not all locked.
    pub(crate) fn selection_box(&self, doc: &Document) -> Option<Rect> {
        let pad = f64::from(theme::SELECTION_PAD) / self.camera.zoom;
        let boxes: Vec<Rect> = self
            .selected
            .iter()
            .filter_map(|id| doc.element(*id))
            .filter(|e| !e.is_arrow() && !e.locked)
            .map(|e| {
                let b = geometry::bounds(e);
                match e.kind {
                    Kind::Text(_) | Kind::Note(_) | Kind::Shape(_) | Kind::Sketch(_) => {
                        Rect::new(b.x - pad, b.y - pad, b.w + 2. * pad, b.h + 2. * pad)
                    }
                    _ => b,
                }
            })
            .collect();
        let first = *boxes.first()?;
        Some(boxes.iter().skip(1).fold(first, |a, b| a.union(b)))
    }

    /// What lies under the pointer at window position `at` (canvas `p`).
    pub(crate) fn target_at(&self, at: Point<Pixels>, p: P, doc: &Document) -> Target {
        if let Some((id, _)) = self.ai.buttons.iter().chain(&self.sparkles).find(|(_, b)| b.contains(&at)) {
            return Target::Sparkle(*id);
        }
        if let Some((id, _)) = self.pins.iter().rev().find(|(_, b)| b.contains(&at)) {
            return Target::Pin(*id);
        }
        if let Some((id, fix, _)) = self.fixes.iter().find(|(_, _, b)| b.contains(&at)) {
            return Target::Fix(*id, *fix);
        }
        let zoom = self.camera.zoom;
        if self.tool == Tool::Select
            && self.editor.is_none()
            && let Some(b) = self.selection_box(doc)
        {
            let near = |h: &Point<Pixels>| {
                let reach = px(HANDLE_REACH as f32);
                (h.x - at.x).abs() <= reach && (h.y - at.y).abs() <= reach
            };
            if let Some((corner, _)) = self.handles.iter().find(|(_, h)| near(h)) {
                return Target::Handle(Handle::corner(*corner));
            }
            let single = self.selected.len() == 1;
            let reach = HANDLE_REACH / zoom;
            let edge = if single { EDGE_REACH / zoom } else { 0. };
            if let Some(h) = Handle::find(&b, p, reach, edge, EDGE_FROM / zoom) {
                return Target::Handle(h);
            }
        }
        match self.hit_test(doc, p) {
            Some(model::Hit { id, part: Part::End(end) }) => Target::End(id, end),
            Some(model::Hit { part: Part::Corner(c), .. }) => Target::Handle(Handle::corner(c)),
            Some(model::Hit { id, part: Part::Title }) => Target::Title(id),
            Some(model::Hit { id, part: Part::Body }) => {
                if let Some(e) = doc.element(id)
                    && plays(e)
                    && let Some(target) = self.on_badges(e, at)
                {
                    return target;
                }
                Target::Body(id)
            }
            None => Target::Empty,
        }
    }

    /// The clip mark under `at`, if the clip shows one there: play (or
    /// pause), or the speaker of a playing clip with sound; a narrow clip's
    /// one mark plays or pauses. None on a clip that can't play.
    fn on_badges(&self, e: &Element, at: Point<Pixels>) -> Option<Target> {
        if self.media.cannot_play(e.id) || self.media.failure(e.id).is_some() {
            return None;
        }
        let tl = self.window_point((e.x, e.y));
        let br = self.window_point((e.x + e.w, e.y + e.h));
        let tile = Bounds::new(tl, size(br.x - tl.x, br.y - tl.y));
        if f32::from(tile.size.width) < theme::BADGE_FROM {
            let mark = paint::compact_badge(tile)?;
            return mark.dilate(px(3.)).contains(&at).then_some(Target::Play(e.id));
        }
        let (play, sound) = paint::badge_bounds(tile);
        let reach = |b: Bounds<Pixels>| b.dilate(px(4.)).contains(&at);
        if reach(play) {
            return Some(Target::Play(e.id));
        }
        let speaker = self.playing.contains(&e.id) && self.media.has_sound(e.id);
        (speaker && reach(sound)).then_some(Target::Sound(e.id))
    }

    pub(crate) fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let was_live = self.live.is_some();
        self.close_live(cx);
        self.skim = None;
        self.space_tap = None;
        let p = self.canvas_point(e.position);
        if let Some(editor) = self.editor.as_mut() {
            if editor.contains(e.position) {
                editor.press(e.position, e.click_count, e.modifiers.shift, cx);
                cx.notify();
                return;
            }
            self.finish_editing(cx);
        }
        let was_open = self.open_comment;
        self.close_comment(cx);
        self.close_prompt(cx);
        // A secondary click: Locate… and Try Again on a file that couldn't
        // be shown, else a note's or text's style.
        if e.button == MouseButton::Right || (e.button == MouseButton::Left && e.modifiers.control) {
            if self.element_menu_offers(e.position, cx).is_some() {
                self.open_element_menu(e.position, cx);
            } else if let Target::Body(id) | Target::Title(id) = self.target_at(e.position, p, self.board.read(cx).doc()) {
                self.style_menu(e.position, id, window, cx);
            }
            return;
        }
        if e.button == MouseButton::Middle || self.space || self.tool == Tool::Hand {
            self.gesture = Some(Gesture::Pan { last: e.position });
            cx.notify();
            return;
        }
        if e.button != MouseButton::Left {
            return;
        }
        let target = self.target_at(e.position, p, self.board.read(cx).doc());
        // The press that puts a page's picture back grabs none of the
        // handles hidden while it ran.
        if was_live && matches!(target, Target::Handle(_)) {
            cx.notify();
            return;
        }
        if let Target::Pin(id) = target
            && was_open == Some(id)
        {
            // A press on the open thread's pin closes it.
            cx.notify();
            return;
        }
        self.gestures += 1;
        match self.tool {
            Tool::Select | Tool::Hand => self.press_select(e, p, target, cx),
            Tool::Frame => self.gesture = Some(Gesture::Draw { kind: DraftBox::Frame, from: p, to: p }),
            Tool::Rectangle => self.gesture = Some(Gesture::Draw { kind: DraftBox::Shape(ShapeKind::Rectangle), from: p, to: p }),
            Tool::Ellipse => self.gesture = Some(Gesture::Draw { kind: DraftBox::Shape(ShapeKind::Ellipse), from: p, to: p }),
            Tool::Note => self.gesture = Some(Gesture::Draw { kind: DraftBox::Note, from: p, to: p }),
            Tool::Text => {
                self.add_text(p, window, cx);
            }
            Tool::Arrow => {
                let from = self.arrow_end_at(p, self.board.read(cx).doc(), None);
                self.gesture = Some(Gesture::Arrow { from, start: p });
            }
            Tool::Sketch => self.gesture = Some(Gesture::Stroke { points: vec![[p.0, p.1, 0.5]] }),
            Tool::Comment => match target {
                Target::Pin(id) => self.open_thread(id, cx),
                _ => {
                    let on = self.anchor_at(p, self.board.read(cx).doc());
                    self.start_comment(on, window, cx);
                }
            },
        }
        cx.notify();
    }

    fn press_select(&mut self, e: &MouseDownEvent, p: P, target: Target, cx: &mut Context<Self>) {
        let shift = e.modifiers.shift;
        if e.click_count >= 2 {
            match target {
                Target::Body(id) | Target::Title(id) => {
                    if let Some(el) = self.board.read(cx).doc().element(id).cloned() {
                        match el.kind {
                            Kind::Note(_) | Kind::Text(_) | Kind::Shape(_) => {
                                self.selected = vec![id];
                                self.edit_text(id, Some(e.position), cx);
                                return;
                            }
                            Kind::Frame(_) if target == Target::Title(id) => {
                                self.selected = vec![id];
                                self.edit_text(id, None, cx);
                                return;
                            }
                            _ if plays(&el) => {
                                self.selected = vec![id];
                                self.listen(id, cx);
                                return;
                            }
                            Kind::Youtube(_) if self.retry_download(id, cx) => return,
                            Kind::Html(_) => {
                                if self.open_live(id, cx) {
                                    return;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Target::Empty => {
                    self.add_text_at(p, cx);
                    return;
                }
                _ => {}
            }
        }
        let doc = self.board.read(cx).doc();
        match target {
            Target::Handle(handle) => {
                let Some(start) = self.selection_box(doc) else { return };
                let items: Vec<(Id, Rect)> = self
                    .selected
                    .iter()
                    .filter_map(|id| doc.element(*id))
                    .filter(|e| !e.is_arrow() && !e.locked)
                    .map(|e| (e.id, geometry::element_rect(e)))
                    .collect();
                let keep = items.len() == 1 && doc.element(items[0].0).is_some_and(keeps_aspect);
                let start = if items.len() == 1 { items[0].1 } else { start };
                self.gesture = Some(Gesture::Resize {
                    handle,
                    start,
                    items,
                    key: format!("resize-{}", self.gestures),
                    keep: keep != shift,
                });
            }
            Target::End(id, end) => {
                self.gesture = Some(Gesture::ArrowEnd { id, end, key: format!("end-{}", self.gestures) });
            }
            Target::Body(id) | Target::Title(id) => {
                let frame_inside = self.frame_inside(target, doc);
                if shift {
                    if let Some(i) = self.selected.iter().position(|s| *s == id) {
                        self.selected.remove(i);
                        return;
                    }
                    if !frame_inside {
                        self.selected.push(id);
                    }
                } else if frame_inside {
                    self.selected.clear();
                } else if !self.selected.contains(&id) {
                    self.selected = vec![id];
                }
                self.gesture = Some(Gesture::Press { at: e.position, from: p, target, alt: e.modifiers.alt });
            }
            Target::Empty => {
                if !shift {
                    self.selected.clear();
                }
                self.gesture = Some(Gesture::Press { at: e.position, from: p, target, alt: false });
            }
            Target::Sparkle(_) | Target::Pin(_) | Target::Play(_) | Target::Sound(_) | Target::Fix(..) => {
                self.gesture = Some(Gesture::Press { at: e.position, from: p, target, alt: false });
            }
        }
    }

    pub(crate) fn mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut()
            && e.pressed_button == Some(MouseButton::Left)
            && editor.dragging()
        {
            if let Some(editor) = self.editor.as_mut() {
                editor.drag_to(e.position, cx);
            }
            cx.notify();
            return;
        }
        let p = self.canvas_point(e.position);
        let Some(gesture) = self.gesture.take() else {
            if e.pressed_button.is_none() {
                self.hover_at(e.position, p, cx);
            }
            return;
        };
        // Each step reads the board in its own scope: a read handle held
        // across an edit would make the edit copy the whole document.
        let next = match gesture {
            Gesture::Press { at, from, target, alt } => {
                if distance(at, e.position) < DRAG_FROM {
                    Some(Gesture::Press { at, from, target, alt })
                } else {
                    self.begin_drag(from, target, alt, cx)
                }
            }
            Gesture::Move { from, applied, ids, key, start, others } => {
                let mut d = (p.0 - from.0, p.1 - from.1);
                if e.modifiers.shift {
                    if d.0.abs() > d.1.abs() { d.1 = 0. } else { d.0 = 0. }
                }
                self.guides.clear();
                if !e.modifiers.platform {
                    let moved = kurbo::Rect::new(start.x + d.0, start.y + d.1, start.right() + d.0, start.bottom() + d.1);
                    let snap = model::snap(moved, &others, theme::SNAP / self.camera.zoom);
                    d.0 += snap.offset.x;
                    d.1 += snap.offset.y;
                    self.guides = snap.guides;
                }
                let step = (d.0 - applied.0, d.1 - applied.1);
                if step.0 != 0. || step.1 != 0. {
                    self.apply(vec![Op::Move { ids: ids.clone(), dx: step.0, dy: step.1 }], Some(&key), cx);
                }
                self.drop_frame = self.landing_frame(self.board.read(cx).doc(), &ids);
                Some(Gesture::Move { from, applied: d, ids, key, start, others })
            }
            Gesture::Resize { handle, start, items, key, keep } => {
                let keep_now = keep != e.modifiers.shift;
                let mut to = handle.drag(&start, p, keep_now, LEAST / self.camera.zoom.max(0.01));
                self.guides.clear();
                let doc = self.board.read(cx).doc();
                if !e.modifiers.platform && !keep_now && let Some(corner) = handle.model_corner() {
                    let ids: Vec<Id> = items.iter().map(|i| i.0).collect();
                    let others = model::snap_targets(doc, &ids);
                    let (snapped, guides) = model::snap_resize(geometry::krect(&to), corner, &others, theme::SNAP / self.camera.zoom);
                    to = geometry::rect(snapped);
                    self.guides = guides;
                }
                let mut ops: Vec<Op> = if items.len() == 1 {
                    vec![Op::Resize { id: items[0].0, x: to.x, y: to.y, w: to.w, h: to.h }]
                } else {
                    items
                        .iter()
                        .map(|(id, r)| {
                            let n = geometry::scale_into(&start, &to, r);
                            Op::Resize { id: *id, x: n.x, y: n.y, w: n.w.max(1.), h: n.h.max(1.) }
                        })
                        .collect()
                };
                for (id, _) in &items {
                    if doc.element(*id).is_some_and(|e| matches!(&e.kind, Kind::Text(k) if k.hug)) {
                        let mut set = serde_json::Map::new();
                        set.insert("hug".into(), false.into());
                        ops.push(Op::Update { id: *id, set });
                    }
                }
                self.apply(ops, Some(&key), cx);
                Some(Gesture::Resize { handle, start, items, key, keep })
            }
            Gesture::Marquee { from, base } => {
                let r = geometry::swept(from, p);
                let mut selected = base.clone();
                for id in geometry::marquee(self.board.read(cx).doc(), &r) {
                    if !selected.contains(&id) {
                        selected.push(id);
                    }
                }
                self.selected = selected;
                self.marquee = Some(r);
                Some(Gesture::Marquee { from, base })
            }
            Gesture::Pan { last } => {
                let d = e.position - last;
                self.camera.pan(f64::from(f32::from(d.x)), f64::from(f32::from(d.y)));
                Some(Gesture::Pan { last: e.position })
            }
            Gesture::Draw { kind, from, .. } => {
                let to = if e.modifiers.shift { square(from, p) } else { p };
                self.draft = Some(Draft::Box(kind, geometry::swept(from, to)));
                Some(Gesture::Draw { kind, from, to })
            }
            Gesture::Arrow { from, start } => {
                let doc = self.board.read(cx).doc();
                let to = self.arrow_end_at(p, doc, from.attached());
                self.draft = self.arrow_draft(doc, &from, &to);
                Some(Gesture::Arrow { from, start })
            }
            Gesture::ArrowEnd { id, end, key } => {
                let doc = self.board.read(cx).doc();
                let moved = match doc.element(id).map(|el| &el.kind) {
                    Some(Kind::Arrow(a)) => {
                        let other = match end {
                            ArrowEnd::From => a.to.attached(),
                            ArrowEnd::To => a.from.attached(),
                        };
                        Some(self.arrow_end_at(p, doc, other))
                    }
                    _ => None,
                };
                if let Some(to) = moved {
                    let field = if end == ArrowEnd::From { "from" } else { "to" };
                    let mut set = serde_json::Map::new();
                    set.insert(field.into(), serde_json::to_value(&to).unwrap_or_default());
                    self.apply(vec![Op::Update { id, set }], Some(&key), cx);
                }
                Some(Gesture::ArrowEnd { id, end, key })
            }
            Gesture::Stroke { mut points } => {
                let last = points.last().copied().unwrap_or([p.0, p.1, 0.5]);
                if ((last[0] - p.0).powi(2) + (last[1] - p.1).powi(2)).sqrt() * self.camera.zoom >= 0.75 {
                    points.push([p.0, p.1, 0.5]);
                }
                let width = theme::SKETCH_WIDTH;
                let outline = freehand::outline(&points, &freehand::Options::live(width, &points));
                self.draft = Some(Draft::Stroke(outline, Color(0xFFFFFF)));
                Some(Gesture::Stroke { points })
            }
        };
        self.gesture = next;
        let _ = window;
        cx.notify();
    }

    /// A press that moved far enough: the drag its target starts.
    fn begin_drag(&mut self, from: P, target: Target, alt: bool, cx: &mut Context<Self>) -> Option<Gesture> {
        match target {
            Target::Body(_) | Target::Title(_) => {
                let doc = self.board.read(cx).doc();
                if self.frame_inside(target, doc) {
                    return Some(Gesture::Marquee { from, base: self.selected.clone() });
                }
                let mut ids: Vec<Id> = self
                    .selected
                    .iter()
                    .copied()
                    .filter(|id| doc.element(*id).is_some_and(|e| !e.locked))
                    .collect();
                if ids.is_empty() {
                    return None;
                }
                let key = format!("move-{}", self.gestures);
                if alt {
                    ids = self.duplicate_in_place(&ids, &key, cx);
                }
                let doc = self.board.read(cx).doc();
                let start = geometry::union(doc, &ids)?;
                let others = model::snap_targets(doc, &ids);
                Some(Gesture::Move { from, applied: (0., 0.), ids, key, start, others })
            }
            Target::Empty => Some(Gesture::Marquee { from, base: self.selected.clone() }),
            _ => None,
        }
    }

    /// A press inside a frame that is not selected, off its title: it
    /// selects the frame on release, or sweeps a marquee in it (FigJam's
    /// sections). A selected frame drags from anywhere in it.
    fn frame_inside(&self, target: Target, doc: &Document) -> bool {
        matches!(target, Target::Body(id) if !self.selected.contains(&id) && doc.element(id).is_some_and(Element::is_frame))
    }

    /// Copies `ids` where they stand (Option-drag); the copies are selected
    /// and are what the drag moves.
    fn duplicate_in_place(&mut self, ids: &[Id], key: &str, cx: &mut Context<Self>) -> Vec<Id> {
        let copies = crate::clipboard::copies(self.board.read(cx).doc(), ids, (0., 0.));
        let new: Vec<Id> = copies.iter().filter_map(|op| match op {
            Op::Add { element, .. } => Some(element.id),
            _ => None,
        }).collect();
        if self.apply(copies, Some(key), cx).is_some() {
            self.selected = new.clone();
            new
        } else {
            ids.to_vec()
        }
    }

    /// The frame the moving elements would land in, if any of them is not a
    /// frame and its centre is over one.
    fn landing_frame(&self, doc: &Document, ids: &[Id]) -> Option<Id> {
        if ids.iter().filter_map(|id| doc.element(*id)).all(|e| e.is_frame() || e.is_arrow()) {
            return None;
        }
        let r = geometry::union(doc, ids)?;
        geometry::frame_under(doc, &r, ids)
    }

    pub(crate) fn mouse_up(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.release();
        }
        let Some(gesture) = self.gesture.take() else { return };
        let p = self.canvas_point(e.position);
        self.guides.clear();
        self.marquee = None;
        self.draft = None;
        self.bind = None;
        match gesture {
            Gesture::Press { target, .. } => match target {
                Target::Sparkle(id) if self.is_working(id) => cx.emit(CanvasEvent::Stop(id)),
                Target::Sparkle(id) => self.ask_redraw(id, cx),
                Target::Pin(id) => self.open_thread(id, cx),
                Target::Play(id) => self.toggle_play(id, cx),
                Target::Sound(id) => self.toggle_sound(id, cx),
                Target::Fix(id, Fix::Locate) => self.locate(id, window, cx),
                Target::Fix(id, Fix::TryAgain) => self.try_again(id, cx),
                Target::Body(id) if self.board.read(cx).doc().element(id).is_some_and(Element::is_frame) => {
                    if !e.modifiers.shift {
                        self.selected = vec![id];
                    } else if !self.selected.contains(&id) {
                        self.selected.push(id);
                    }
                }
                _ => {}
            },
            Gesture::Move { ids, key, .. } => {
                let ops = frame_membership(self.board.read(cx).doc(), &ids, self.drop_frame);
                if !ops.is_empty() {
                    self.apply(ops, Some(&key), cx);
                }
                self.drop_frame = None;
                self.seal(cx);
            }
            Gesture::Resize { items, key, .. } => {
                let ops = {
                    let doc = self.board.read(cx).shared();
                    fit_text(&doc, &items.iter().map(|i| i.0).collect::<Vec<_>>(), window, cx)
                };
                if !ops.is_empty() {
                    self.apply(ops, Some(&key), cx);
                }
                self.seal(cx);
            }
            Gesture::Pan { .. } => self.remember_view(cx),
            Gesture::Draw { kind, from, to } => self.finish_draw(kind, from, to, window, cx),
            Gesture::Arrow { from, start } => {
                let to = self.arrow_end_at(p, self.board.read(cx).doc(), from.attached());
                let dragged = ((start.0 - p.0).powi(2) + (start.1 - p.1).powi(2)).sqrt() * self.camera.zoom > CLICK_BOX * 2.;
                let same = from.attached().is_some() && from.attached() == to.attached();
                if dragged && !same {
                    self.add_arrow(from, to, cx);
                }
                self.magnets = None;
            }
            Gesture::ArrowEnd { .. } => self.seal(cx),
            Gesture::Stroke { points } => self.finish_stroke(points, cx),
            Gesture::Marquee { .. } => {}
        }
        cx.notify();
    }

    /// The pointer over the canvas with nothing pressed: the outline, the
    /// cursor and the magnets it shows.
    fn hover_at(&mut self, at: Point<Pixels>, p: P, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).shared();
        let now = self.now();
        let mut hovered = None;
        let mut cursor = None;
        let mut sparkle = None;
        let mut fix = None;
        let mut magnets = None;
        let mut skim = None;
        match self.tool {
            Tool::Select => match self.target_at(at, p, &doc) {
                Target::Handle(h) => cursor = Some(h.cursor()),
                Target::End(..) => cursor = Some(CursorStyle::PointingHand),
                Target::Body(id) | Target::Title(id) => {
                    hovered = Some(id);
                    if let Some(e) = doc.element(id).filter(|e| plays(e) && e.w > 0.) {
                        skim = Some((id, ((p.0 - e.x) / e.w).clamp(0., 1.)));
                    }
                }
                Target::Sparkle(id) => {
                    sparkle = Some(id);
                    hovered = Some(id);
                }
                Target::Play(id) | Target::Sound(id) => {
                    cursor = Some(CursorStyle::PointingHand);
                    hovered = Some(id);
                }
                Target::Fix(id, f) => {
                    cursor = Some(CursorStyle::PointingHand);
                    hovered = Some(id);
                    fix = Some((id, f));
                }
                Target::Pin(_) => cursor = Some(CursorStyle::PointingHand),
                Target::Empty => {}
            },
            Tool::Arrow => {
                if let Some(id) = self.attachable_at(&doc, p, None) {
                    magnets = Some((id, self.near_side(&doc, id, p)));
                }
            }
            _ => {}
        }
        let mut changed = false;
        match (&mut self.hover, hovered) {
            (Some(h), Some(id)) if h.id == id => {
                if h.left.take().is_some() {
                    changed = true;
                }
            }
            (_, Some(id)) => {
                self.hover = Some(Hover { id, left: None });
                changed = true;
            }
            (Some(h), None) => {
                if h.left.is_none() {
                    h.left = Some(now);
                    changed = true;
                }
            }
            (None, None) => {}
        }
        if self.hover_cursor != cursor
            || self.sparkle_hover != sparkle
            || self.fix_hover != fix
            || self.magnets != magnets
            || self.skim != skim
        {
            changed = true;
        }
        self.skim = skim;
        self.hover_cursor = cursor;
        self.sparkle_hover = sparkle;
        self.fix_hover = fix;
        self.magnets = magnets;
        if changed {
            cx.notify();
        }
    }

    /// The element an arrow end at `p` would attach to (never `except`,
    /// nor an arrow).
    fn attachable_at(&self, doc: &Document, p: P, except: Option<Id>) -> Option<Id> {
        let test = HitTest::new(self.camera.zoom);
        model::hits(doc, geometry::kpoint(p), &test)
            .into_iter()
            .map(|h| h.id)
            .find(|id| Some(*id) != except && doc.element(*id).is_some_and(|e| !e.is_arrow()))
    }

    /// The side of element `id` whose magnet is within reach of `p`.
    fn near_side(&self, doc: &Document, id: Id, p: P) -> Option<Side> {
        let e = doc.element(id)?;
        let r = geometry::krect(&geometry::element_rect(e));
        let reach = MAGNET_REACH / self.camera.zoom;
        [Side::Top, Side::Right, Side::Bottom, Side::Left].into_iter().find(|s| {
            let m = model::side_point(r, *s);
            ((m.x - p.0).powi(2) + (m.y - p.1).powi(2)).sqrt() <= reach
        })
    }

    /// The arrow end at `p`: attached to the element there (at a side when
    /// a magnet holds it), or a free point.
    fn arrow_end_at(&mut self, p: P, doc: &Document, except: Option<Id>) -> End {
        match self.attachable_at(doc, p, except) {
            Some(id) => {
                let side = self.near_side(doc, id, p);
                self.magnets = Some((id, side));
                self.bind = Some(id);
                match side {
                    Some(side) => End::side(id, side),
                    None => End::element(id),
                }
            }
            None => {
                self.magnets = None;
                self.bind = None;
                End::point(p.0, p.1)
            }
        }
    }

    fn arrow_draft(&self, doc: &Document, from: &End, to: &End) -> Option<Draft> {
        let r = |end: &End| end.attached().and_then(|id| doc.element(id)).map(|e| e.rect());
        let (a, b) = model::resolve_ports(from, r(from), to, r(to));
        Some(Draft::Arrow(model::arrow_path_between(a, b, self.arrow_style, model::ARROW_WIDTH)))
    }

    fn add_arrow(&mut self, from: End, to: End, cx: &mut Context<Self>) {
        let id = self.board.read(cx).doc().fresh_id();
        let arrow = Arrow { from, to, style: self.arrow_style, label: None, color: None };
        let element = Element::new(id, 0., 0., 0., 0., Kind::Arrow(arrow));
        if self.apply(vec![Op::Add { element, index: None }], None, cx).is_some() {
            self.selected = vec![id];
            self.set_tool(Tool::Select, cx);
        }
    }

    /// Where a comment at `p` is pinned: on the front-most element under it
    /// (an arrow, a frame by its title too), or the canvas.
    pub(crate) fn anchor_at(&self, p: P, doc: &Document) -> Anchor {
        crate::comments::anchor_at(doc, p, self.camera.zoom)
    }

    fn finish_draw(&mut self, kind: DraftBox, from: P, to: P, window: &mut Window, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).doc();
        let mut r = geometry::swept(from, to);
        let clicked = r.w * self.camera.zoom < CLICK_BOX && r.h * self.camera.zoom < CLICK_BOX;
        let id = doc.fresh_id();
        let kind_ = match kind {
            DraftBox::Frame => Kind::Frame(pm_storyboard::Frame { title: next_frame_title(&doc), ..Default::default() }),
            DraftBox::Shape(shape) => Kind::Shape(pm_storyboard::Shape { shape, ..Default::default() }),
            DraftBox::Note => Kind::Note(Default::default()),
        };
        if clicked {
            let (w, h) = kind_.default_size();
            r = Rect::new(from.0 - w / 2., from.1 - h / 2., w, h);
        }
        let element = Element::new(id, r.x, r.y, r.w, r.h, kind_);
        let mut ops = Vec::new();
        if kind == DraftBox::Frame {
            ops.push(Op::Add { element, index: Some(0) });
            let inside = geometry::adopted(&doc, &r);
            if !inside.is_empty() {
                ops.push(Op::Frame { ids: inside, frame: Some(id) });
            }
        } else {
            ops.push(Op::Add { element, index: None });
            if let Some(frame) = geometry::frame_under(&doc, &r, &[]) {
                ops.push(Op::Frame { ids: vec![id], frame: Some(frame) });
            }
        }
        if self.apply(ops, None, cx).is_some() {
            self.selected = vec![id];
            self.set_tool(Tool::Select, cx);
            if kind == DraftBox::Note {
                self.edit_text(id, None, cx);
            }
        }
        let _ = window;
    }

    /// A text element at a click of the text tool, and its editor.
    fn add_text(&mut self, p: P, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        self.add_text_at(p, cx);
    }

    pub(crate) fn add_text_at(&mut self, p: P, cx: &mut Context<Self>) {
        let doc = self.board.read(cx).doc();
        let id = doc.fresh_id();
        let text = pm_storyboard::Text { hug: true, ..Default::default() };
        let h = text.size * f64::from(theme::text_leading(text.size));
        let w = crate::edit::hug_width(&self.text_system, &text, "");
        let element = Element::new(id, p.0, p.1 - h / 2., w, h, Kind::Text(text));
        let mut ops = vec![Op::Add { element, index: None }];
        if let Some(frame) = geometry::frame_under(&doc, &Rect::new(p.0, p.1, 1., 1.), &[]) {
            ops.push(Op::Frame { ids: vec![id], frame: Some(frame) });
        }
        if self.apply(ops, None, cx).is_some() {
            self.selected = vec![id];
            self.set_tool(Tool::Select, cx);
            self.edit_text(id, None, cx);
        }
    }

    fn finish_stroke(&mut self, points: Vec<[f64; 3]>, cx: &mut Context<Self>) {
        if points.is_empty() {
            return;
        }
        let width = theme::SKETCH_WIDTH;
        let baked = freehand::compact(
            &freehand::simplify(
                &freehand::bake(&points, &freehand::Options::live(width, &points)),
                width,
                0.5 / self.camera.zoom,
            ),
            width,
        );
        let doc = self.board.read(cx).doc();
        let stroke_box = stroke_bounds(&baked, width);
        let join = self.sketch_into.and_then(|id| doc.element(id)).filter(|e| {
            let r = geometry::element_rect(e);
            let near = Rect::new(r.x - SKETCH_JOIN, r.y - SKETCH_JOIN, r.w + 2. * SKETCH_JOIN, r.h + 2. * SKETCH_JOIN);
            near.intersects(&stroke_box)
        });
        let (element, created) = match join {
            Some(e) => {
                let Kind::Sketch(sketch) = &e.kind else { return };
                let mut strokes: Vec<Stroke> = sketch
                    .strokes
                    .iter()
                    .map(|s| Stroke {
                        points: s.points.iter().map(|q| [q[0] + e.x, q[1] + e.y, q[2]]).collect(),
                        ..s.clone()
                    })
                    .collect();
                strokes.push(Stroke { points: baked, color: Color(0xFFFFFF), width, extra: Default::default() });
                (sketch_element(e.id, strokes, e), false)
            }
            None => {
                let id = doc.fresh_id();
                let stroke = Stroke { points: baked, color: Color(0xFFFFFF), width, extra: Default::default() };
                let blank = Element::new(id, 0., 0., 0., 0., Kind::Sketch(Sketch::default()));
                (sketch_element(id, vec![stroke], &blank), true)
            }
        };
        let id = element.id;
        let mut ops = vec![Op::Put { element, index: None }];
        if created && let Some(frame) = geometry::frame_under(&doc, &stroke_box, &[]) {
            ops.push(Op::Frame { ids: vec![id], frame: Some(frame) });
        }
        if self.apply(ops, None, cx).is_some() {
            self.sketch_into = Some(id);
        }
    }

    pub(crate) fn scroll(&mut self, e: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = e.position - self.bounds.origin;
        let at = (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)));
        let zooming = e.modifiers.platform || e.modifiers.control;
        match e.delta {
            ScrollDelta::Pixels(d) => {
                let (dx, dy) = (f64::from(f32::from(d.x)), f64::from(f32::from(d.y)));
                if zooming {
                    self.zoom_about(at, (dy * 0.01).exp(), cx);
                } else {
                    self.zoom_to = None;
                    self.camera.pan(dx, dy);
                    cx.notify();
                }
            }
            ScrollDelta::Lines(l) => {
                let (dx, dy) = (f64::from(l.x), f64::from(l.y));
                if zooming {
                    self.zoom_about(at, 1.1f64.powf(dy), cx);
                } else if e.modifiers.shift {
                    self.camera.pan(dy * 40., 0.);
                    cx.notify();
                } else {
                    self.camera.pan(dx * 40., dy * 40.);
                    cx.notify();
                }
            }
        }
        self.remember_view(cx);
        let _ = window;
    }

    pub(crate) fn pinch(&mut self, e: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = e.position - self.bounds.origin;
        let at = (f64::from(f32::from(at.x)), f64::from(f32::from(at.y)));
        self.zoom_about(at, f64::from(1. + e.delta).max(0.01), cx);
        self.remember_view(cx);
        let _ = window;
    }
}

/// The frame each moved element now sits in: `landing` for the elements
/// whose centre is over it, none for those carried out of their frame.
pub(crate) fn frame_membership(doc: &Document, ids: &[Id], landing: Option<Id>) -> Vec<Op> {
    let mut into = Vec::new();
    let mut out = Vec::new();
    for e in ids.iter().filter_map(|id| doc.element(*id)) {
        if e.is_frame() || e.is_arrow() {
            continue;
        }
        let here = geometry::frame_under(doc, &geometry::element_rect(e), &[e.id]);
        let target = landing.filter(|f| Some(*f) == here).or(here);
        match (e.frame, target) {
            (Some(a), Some(b)) if a == b => {}
            (_, Some(_)) if target == landing => into.push(e.id),
            (Some(_), None) => out.push(e.id),
            (_, Some(b)) => {
                let _ = b;
                into.push(e.id)
            }
            (None, None) => {}
        }
    }
    let mut ops = Vec::new();
    if !into.is_empty() {
        let frame = landing.or_else(|| {
            into.first()
                .and_then(|id| doc.element(*id))
                .and_then(|e| geometry::frame_under(doc, &geometry::element_rect(e), &[e.id]))
        });
        ops.push(Op::Frame { ids: into, frame });
    }
    if !out.is_empty() {
        ops.push(Op::Frame { ids: out, frame: None });
    }
    ops
}

/// After a resize, text elements take the height their text needs.
fn fit_text(doc: &Document, ids: &[Id], window: &mut Window, cx: &mut App) -> Vec<Op> {
    ids.iter()
        .filter_map(|id| doc.element(*id))
        .filter_map(|e| {
            let Kind::Text(t) = &e.kind else { return None };
            let h = crate::edit::text_height(&t.text, t.size, t.weight, e.w, window, cx);
            ((h - e.h).abs() > 0.5).then(|| Op::Resize { id: e.id, x: e.x, y: e.y, w: e.w, h })
        })
        .collect()
}

/// The next frame's title: "Frame 1", "Frame 2" … past those on the board.
fn next_frame_title(doc: &Document) -> String {
    let taken = doc
        .elements()
        .iter()
        .filter_map(|e| match &e.kind {
            Kind::Frame(f) => f.title.strip_prefix("Frame ").and_then(|n| n.parse::<u32>().ok()),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    format!("Frame {}", taken + 1)
}

fn square(from: P, to: P) -> P {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let s = dx.abs().max(dy.abs());
    (from.0 + s * dx.signum(), from.1 + s * dy.signum())
}

/// The box round a stroke's points, with its width.
fn stroke_bounds(points: &[[f64; 3]], width: f64) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for p in points {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    let pad = width;
    Rect::new(x0 - pad, y0 - pad, (x1 - x0) + 2. * pad, (y1 - y0) + 2. * pad)
}

/// A sketch holding `strokes` (canvas coordinates), its box fitted round
/// them and its points made local to it; the rest of `like` is kept.
fn sketch_element(id: Id, strokes: Vec<Stroke>, like: &Element) -> Element {
    let all: Vec<[f64; 3]> = strokes.iter().flat_map(|s| s.points.iter().copied()).collect();
    let width = strokes.iter().map(|s| s.width).fold(0., f64::max);
    let r = stroke_bounds(&all, width);
    let local = strokes
        .into_iter()
        .map(|s| Stroke { points: s.points.iter().map(|q| [q[0] - r.x, q[1] - r.y, q[2]]).collect(), ..s })
        .collect();
    let mut e = like.clone();
    e.id = id;
    e.x = r.x;
    e.y = r.y;
    e.w = r.w.max(1.);
    e.h = r.h.max(1.);
    e.kind = Kind::Sketch(Sketch { strokes: local, ..Default::default() });
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;
    use pm_storyboard::Note;

    #[test]
    fn frames_are_titled_past_the_highest_number() {
        let mut doc = Document::new("t");
        assert_eq!(next_frame_title(&doc), "Frame 1");
        let id = doc.fresh_id();
        let f = Element::new(id, 0., 0., 10., 10., Kind::Frame(pm_storyboard::Frame { title: "Frame 4".into(), ..Default::default() }));
        doc.apply(&[Op::Add { element: f, index: None }]).unwrap();
        assert_eq!(next_frame_title(&doc), "Frame 5");
    }

    #[test]
    fn moving_into_and_out_of_frames_changes_membership() {
        let mut doc = Document::new("t");
        let frame = doc.fresh_id();
        let f = Element::new(frame, 0., 0., 400., 400., Kind::Frame(Default::default()));
        doc.apply(&[Op::Add { element: f, index: Some(0) }]).unwrap();
        let n = doc.fresh_id();
        let note = Element::new(n, 100., 100., 50., 50., Kind::Note(Note::default()));
        doc.apply(&[Op::Add { element: note, index: None }]).unwrap();
        assert_eq!(frame_membership(&doc, &[n], Some(frame)), vec![Op::Frame { ids: vec![n], frame: Some(frame) }]);
        doc.apply(&frame_membership(&doc, &[n], Some(frame))).unwrap();
        doc.apply(&[Op::Move { ids: vec![n], dx: 1000., dy: 0. }]).unwrap();
        assert_eq!(frame_membership(&doc, &[n], None), vec![Op::Frame { ids: vec![n], frame: None }]);
    }

    #[test]
    fn a_sketch_fits_its_box_round_its_strokes() {
        let blank = Element::new(Id::random(), 0., 0., 0., 0., Kind::Sketch(Sketch::default()));
        let stroke = Stroke { points: vec![[10., 20., 0.5], [30., 60., 0.5]], color: Color(0xFFFFFF), width: 2., extra: Default::default() };
        let e = sketch_element(blank.id, vec![stroke], &blank);
        assert_eq!((e.x, e.y, e.w, e.h), (8., 18., 24., 44.));
        let Kind::Sketch(s) = &e.kind else { panic!() };
        assert_eq!(s.strokes[0].points[0], [2., 2., 0.5]);
    }
}
