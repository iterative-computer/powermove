//! Comments, as in FigJam: the comment tool pins a thread on the canvas or
//! on the front-most element under the press (an arrow too), where it moves
//! and scales with it, and a pin opens its thread. The field is the first
//! row under its element, its left and right edges the element's on
//! screen, in the bar's Liquid Glass (36 tall, radius 18); a thread on the
//! canvas gets one 280 wide at its pin, and an element too narrow to type
//! under gets the narrowest usable field centred under it. The thread's
//! messages stand in an inset card past the field, never between it and
//! the element, as tall as they need up to a cap and then scrolling on
//! their own. With no room under the element the field and card flip above
//! it, and the field always stays on screen. Return sends, Escape closes.
//! AppKit owns the field (typing, input methods, dictation); Generate
//! Image… asks for its prompt in the same field.
use crate::{
    canvas::Canvas,
    chrome::{self, MARGIN},
    geometry, paint, theme,
};
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use pm_storyboard::{Anchor, AuthorKind, Comment, Document, Id, Op, geometry as model};
use std::{cell::Cell, rc::Rc};

/// The field's capsule (the design brief).
pub(crate) const FIELD: f64 = 36.;
/// A thread pinned to the canvas gets a field this wide.
const FIELD_LOOSE: f64 = 280.;
/// The narrowest field one types in: an element narrower on screen gets one
/// this wide, centred under it.
const FIELD_USABLE: f64 = 160.;
/// The gap between the element and the thread, and its messages and field.
const GAP: f32 = 8.;
/// The send button: a 28 disc 4 in from the capsule's end (radius 14
/// inside 18, concentric).
const SEND: f64 = 28.;
const SEND_INSET: f64 = 4.;
/// The field's text lead.
const LEAD: f64 = 14.;
/// The thread's card: as wide as the field it hangs from (its outside
/// edges are the field's); under a field wider than `CARD_WIDE` it stands
/// that wide, centred, an inset history. Its messages keep a measure that
/// reads, `MEASURE` at most. How tall it stands before its messages scroll.
const CARD_WIDE: f32 = 640.;
const MEASURE: f32 = 400.;
const CARD_TALL: f32 = 320.;
/// The Resolve and Reopen button's height: a target on the first author
/// row that leaves the row's height alone.
const RESOLVE: f32 = 24.;
/// The least of a thread worth showing under its element: with less room
/// there, the whole thread flips above it.
const CARD_FLOOR: f32 = 160.;
/// With less room than this the card stays shut and only the field shows.
const CARD_LEAST: f32 = 64.;
/// Room kept clear of the canvas's bottom edge for the tool bar, and from
/// its other edges.
const BOTTOM_ROOM: f32 = 80.;
const EDGE_ROOM: f32 = 8.;
/// The thread card's ground, and its messages' well a step lighter.
const CARD_BG: u32 = 0x1c1c1e;
const WELL_BG: u32 = 0x252527;

/// What the field writes: a new thread where it was pinned, or a reply.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Composing {
    New(Anchor),
    Reply(Id),
}

/// What the field tells its canvas: Return, or Escape.
pub(crate) const SUBMIT: isize = 1;
pub(crate) const CANCEL: isize = 2;

struct FieldState {
    sender: async_channel::Sender<isize>,
    /// The field and its send button: the button is idle until the field
    /// holds something to send.
    parts: std::cell::RefCell<Option<(Retained<NSTextField>, Retained<NSButton>)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PMStoryboardCommentField"]
    #[ivars = FieldState]
    struct FieldTarget;

    unsafe impl NSObjectProtocol for FieldTarget {}

    unsafe impl NSControlTextEditingDelegate for FieldTarget {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _control: &NSControl, _text: &NSTextView, command: Sel) -> Bool {
            let code = if command == sel!(cancelOperation:) {
                CANCEL
            } else if command == sel!(insertNewline:) {
                SUBMIT
            } else {
                return Bool::NO;
            };
            let _ = self.ivars().sender.try_send(code);
            Bool::YES
        }

        #[unsafe(method(controlTextDidChange:))]
        fn text_did_change(&self, _note: &NSNotification) {
            self.sync_send();
        }
    }

    unsafe impl NSTextFieldDelegate for FieldTarget {}

    impl FieldTarget {
        #[unsafe(method(send:))]
        fn send(&self, _sender: &AnyObject) {
            let _ = self.ivars().sender.try_send(SUBMIT);
        }
    }
);

impl FieldTarget {
    /// The send button in the accent once the field holds more than
    /// whitespace, idle before.
    fn sync_send(&self) {
        let parts = self.ivars().parts.borrow();
        let Some((field, send)) = parts.as_ref() else { return };
        let ready = !field.stringValue().to_string().trim().is_empty();
        let ui = theme::ui();
        send.setContentTintColor(Some(&chrome::ns_color(if ready { ui.accent } else { ui.send_idle })));
    }
}

/// A glass capsule with a text field and a send button: the comment field,
/// and Generate Image…'s prompt.
pub(crate) struct GlassField {
    slot: Rc<NativeControlSlot>,
    root: Retained<NSView>,
    glass: Retained<NSView>,
    body: Retained<NSView>,
    field: Retained<NSTextField>,
    send: Retained<NSButton>,
    gpui: Retained<NSView>,
    width: f64,
    /// Takes the keyboard once it is on screen.
    focus: Rc<Cell<bool>>,
    _target: Retained<FieldTarget>,
}

impl GlassField {
    /// A field VoiceOver reads as `label`, whose Return and Escape go to
    /// `heard` ([`SUBMIT`], [`CANCEL`]).
    pub(crate) fn new(
        window: &Window,
        label: &str,
        heard: fn(&mut Canvas, isize, &mut Context<Canvas>),
        cx: &mut Context<Canvas>,
    ) -> Option<Self> {
        let gpui = chrome::gpui_view(window)?;
        let mtm = MainThreadMarker::new()?;
        let (tx, rx) = async_channel::bounded::<isize>(8);
        let target: Retained<FieldTarget> =
            unsafe { msg_send![super(FieldTarget::alloc(mtm).set_ivars(FieldState { sender: tx, parts: Default::default() })), init] };
        cx.spawn(async move |this, cx| {
            while let Ok(code) = rx.recv().await {
                if this.update(cx, |c, cx| heard(c, code, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let (glass, body) = chrome::glass(FIELD / 2., mtm);
        let field = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        field.setBezeled(false);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&NSFont::systemFontOfSize(f64::from(theme::ui().reading))));
        field.setTextColor(Some(&NSColor::labelColor()));
        field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        if let Some(cell) = field.cell() {
            cell.setScrollable(true);
            cell.setWraps(false);
            cell.setUsesSingleLineMode(true);
        }
        // SAFETY: the target outlives the field: the comment field owns both.
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(&*target))) };
        field.setAccessibilityLabel(Some(&NSString::from_str(label)));
        body.addSubview(&field);
        let send = match chrome::symbol("arrow.up.circle.fill", "Send", 22.) {
            Some(image) => unsafe { NSButton::buttonWithImage_target_action(&image, Some(&target), Some(sel!(send:)), mtm) },
            None => unsafe { NSButton::buttonWithTitle_target_action(&NSString::from_str("Send"), Some(&target), Some(sel!(send:)), mtm) },
        };
        send.setBordered(false);
        send.setToolTip(Some(&NSString::from_str("Send (Return)")));
        body.addSubview(&send);
        target.ivars().parts.replace(Some((field.clone(), send.clone())));
        target.sync_send();
        let root = chrome::slot_root(&glass, mtm);
        let slot = Rc::new(NativeControlSlot::new(&gpui, root.clone()));
        let mut field = GlassField {
            slot,
            root,
            glass,
            body,
            field,
            send,
            gpui,
            width: 0.,
            focus: Rc::new(Cell::new(false)),
            _target: target,
        };
        field.layout(FIELD_LOOSE);
        Some(field)
    }

    pub(crate) fn layout(&mut self, width: f64) {
        if (self.width - width).abs() < 0.5 {
            return;
        }
        self.width = width;
        chrome::place_capsule(&self.root, &self.glass, &self.body, width, FIELD);
        let h = self.field.intrinsicContentSize().height.ceil().max(f64::from(theme::ui().reading) + 4.);
        let room = (width - LEAD - SEND - SEND_INSET - 8.).max(40.);
        self.field.setFrame(NSRect::new(NSPoint::new(LEAD, ((FIELD - h) / 2.).round()), NSSize::new(room, h)));
        self.send.setFrame(NSRect::new(
            NSPoint::new(width - SEND_INSET - SEND, (FIELD - SEND) / 2.),
            NSSize::new(SEND, SEND),
        ));
    }

    /// Empties the field for `placeholder`'s kind of message and asks for
    /// the keyboard.
    pub(crate) fn begin(&self, placeholder: &str) {
        self.field.setStringValue(&NSString::from_str(""));
        self.field.setPlaceholderString(Some(&NSString::from_str(placeholder)));
        self._target.sync_send();
        self.focus.set(true);
    }

    pub(crate) fn text(&self) -> String {
        self.field.stringValue().to_string()
    }

    /// Hides the field and gives the keyboard back to the canvas.
    pub(crate) fn end(&self) {
        self.slot.hide();
        self.focus.set(false);
        if let Some(window) = self.field.window() {
            window.makeFirstResponder(Some(&self.gpui));
        }
    }

    pub(crate) fn hide(&self) {
        self.slot.hide();
    }

    /// The field's place in the layout, as wide as it was laid out: GPUI
    /// stages its slot where it is painted (at `alpha`), and the field takes
    /// the keyboard once it is on screen.
    pub(crate) fn element(&self, id: &'static str, alpha: f32) -> Stateful<Div> {
        let slot = self.slot.clone();
        let focus = self.focus.clone();
        let text_field = self.field.clone();
        div()
            .id(id)
            .w(px((self.width + 2. * MARGIN) as f32))
            .h(px((FIELD + 2. * MARGIN) as f32))
            .ml(px(-(MARGIN as f32)))
            .mt(px(-(MARGIN as f32)))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        slot.stage_alpha(f64::from(alpha));
                        match pm_shell::slot_stage::place(bounds, window.content_mask(), window) {
                            pm_shell::slot_stage::Place::Window { bounds, clip, fade } => slot.stage_with_scroll_fade(bounds, clip, fade),
                            pm_shell::slot_stage::Place::Region { id, bounds, clip } => slot.stage_in_region(id, bounds, clip),
                        }
                        if focus.get() {
                            match text_field.window() {
                                Some(w) => {
                                    if w.makeFirstResponder(Some(&text_field)) {
                                        focus.set(false);
                                    }
                                }
                                None => window.request_animation_frame(),
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// How long ago an ISO-8601 stamp (`2026-12-16T09:00:00Z`) was, briefly.
fn ago(stamp: &str, now: i64) -> String {
    let parse = || -> Option<i64> {
        let n = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
        let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
        let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
    };
    let Some(at) = parse() else { return String::new() };
    let s = (now - at).max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86_400 => format!("{}h", s / 3600),
        86_400..604_800 => format!("{}d", s / 86_400),
        _ => stamp.get(0..10).unwrap_or_default().to_owned(),
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Where a comment pressed at canvas point `p` at `zoom` is pinned: on the
/// front-most element under the press (an arrow too, a frame by its title
/// as well), where it moves and scales with it, or on the canvas.
pub(crate) fn anchor_at(doc: &Document, p: geometry::P, zoom: f64) -> Anchor {
    let test = model::HitTest::new(zoom);
    let front = model::hits(doc, geometry::kpoint(p), &test).into_iter().next();
    match front.and_then(|h| doc.element(h.id)) {
        Some(e) if e.w > 0. && e.h > 0. => Anchor::Element {
            element: e.id,
            x: ((p.0 - e.x) / e.w).clamp(0., 1.),
            y: ((p.1 - e.y) / e.h).clamp(0., 1.),
            extra: Default::default(),
        },
        _ => Anchor::canvas(p.0, p.1),
    }
}

/// What an open thread or a new comment is pinned to, on screen (the
/// canvas's own points).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Subject {
    /// An element's box.
    Element(Bounds<Pixels>),
    /// A pin on the canvas, at its point (the disc stands above and right
    /// of it).
    Pin(Point<Pixels>),
}

/// Where the field and the thread's card stand (the canvas's own points):
/// one stack, the messages first and the field under them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub field: Bounds<Pixels>,
    pub card: Option<CardPlace>,
    /// The stack stands above its subject: there was no room under it.
    pub flipped: bool,
}

/// The thread's one surface: its left edge and width, the edge it grows
/// from (its top under the element, its bottom when it stands over the
/// element), and the tallest its messages' well may stand. The field sits
/// in it under the well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CardPlace {
    pub x: Pixels,
    pub w: Pixels,
    pub edge: Pixels,
    pub tallest: Pixels,
    pub over: bool,
}

/// An element's box on screen as a comment keeps clear of it: a frame's
/// takes in the title over it where the frame is wide enough to show one,
/// so a field flipped over the frame never covers its title.
pub(crate) fn with_title(b: Bounds<Pixels>, frame: bool) -> Bounds<Pixels> {
    if !frame || f32::from(b.size.width) < theme::FRAME_TITLE_FROM {
        return b;
    }
    let band = px(theme::FRAME_TITLE_GAP + theme::ui().label * 1.25);
    Bounds::from_corners(point(b.left(), b.top() - band), b.bottom_right())
}

/// Where the field and the card stand for `subject`, in a view `view`
/// big whose top `top` points a bar covers, for a thread whose messages'
/// well is `card` tall (none for a new comment).
pub(crate) fn place(subject: Subject, view: Size<Pixels>, top: f32, card: Option<f32>) -> Place {
    let (vw, vh) = (f32::from(view.width), f32::from(view.height));
    let (min_x, max_x) = (EDGE_ROOM, (vw - EDGE_ROOM).max(EDGE_ROOM));
    let (ceiling, floor) = (top + EDGE_ROOM, (vh - BOTTOM_ROOM).max(top + EDGE_ROOM));
    let field = FIELD as f32;
    let usable = FIELD_USABLE as f32;
    let (upper, lower, fx, fw) = match subject {
        Subject::Element(b) => {
            let (left, right) = (f32::from(b.left()), f32::from(b.right()));
            let (from, to) = (left.max(min_x), right.min(max_x));
            let (fx, fw) = if to - from >= usable {
                (from, to - from)
            } else {
                let mid = if to > from { (from + to) / 2. } else { (left + right) / 2. };
                (mid - usable / 2., usable)
            };
            (f32::from(b.top()), f32::from(b.bottom()), fx, fw)
        }
        Subject::Pin(p) => (f32::from(p.y) - theme::PIN, f32::from(p.y), f32::from(p.x), FIELD_LOOSE as f32),
    };
    let fw = fw.min(max_x - min_x);
    let fx = fx.clamp(min_x, max_x - fw);
    let under = floor - (lower + GAP);
    let over = (upper - GAP) - ceiling;
    let inset = card_type().inset;
    let need = field + card.map_or(0., |h| 3. * inset + h.min(CARD_FLOOR));
    let (flipped, edge) = if under >= need {
        (false, lower + GAP)
    } else if over >= need {
        (true, upper - GAP)
    } else if under >= field && under >= over {
        (false, lower + GAP)
    } else if over >= field {
        (true, upper - GAP)
    } else {
        (true, floor)
    };
    let (edge, room) = if flipped {
        let edge = edge.clamp((ceiling + field).min(floor), floor);
        (edge, edge - ceiling)
    } else {
        let edge = edge.clamp(ceiling, (floor - field).max(ceiling));
        (edge, floor - edge)
    };
    let card = card.and_then(|h| {
        let tallest = (room - field - 3. * inset).min(CARD_TALL);
        (tallest >= CARD_LEAST).then(|| {
            let w = fw.min(CARD_WIDE);
            let x = (fx + (fw - w) / 2.).clamp(min_x, max_x - w);
            (CardPlace { x: px(x), w: px(w), edge: px(edge), tallest: px(tallest), over: flipped }, h.min(tallest))
        })
    });
    let (fx, fy, fw) = match card {
        Some((c, shown)) => {
            let fy = if flipped { edge - inset - field } else { edge + inset + shown + inset };
            (f32::from(c.x) + inset, fy, f32::from(c.w) - 2. * inset)
        }
        None => (fx, if flipped { edge - field } else { edge }, fw),
    };
    Place { field: Bounds::new(point(px(fx), px(fy)), size(px(fw), px(field))), card: card.map(|(c, _)| c), flipped }
}

/// The type and geometry of a thread's card, from the tokens: one surface
/// holding its messages in a well and the field under them, each `inset`
/// inside it and apart, its corner the field's capsule's plus the inset
/// (the well's nested to the field's), the words `pad` inside the well.
struct CardType {
    radius: f32,
    inset: f32,
    pad: f32,
    gap: f32,
    head: f32,
    line: f32,
}

fn card_type() -> CardType {
    let ui = theme::ui();
    CardType {
        radius: ui.radius.around(FIELD as f32 / 2., ui.space.md),
        inset: ui.space.md,
        pad: ui.space.lg,
        gap: ui.space.lg,
        head: (ui.label * 1.25).round(),
        line: (ui.reading * ui.reading_leading).round(),
    }
}

/// The width a card `w` wide gives its messages' words (inside its
/// one-point edge, its inset and the well's padding).
fn measure(w: f32) -> f32 {
    let t = card_type();
    (w - 2. * (1. + t.inset + t.pad)).clamp(1., MEASURE)
}

/// Fades over a scrolling list's edges, `band` deep, where messages run on
/// past them, so none ends cut through a line of type.
fn edge_fades(scroll: ScrollHandle, band: Pixels, ground: u32, radius: Pixels) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            let (offset, max) = (scroll.offset().y, scroll.max_offset().y);
            let (solid, clear) = (theme::hex(ground, 1.), theme::hex(ground, 0.));
            let band = band.min(b.size.height / 2.);
            let none = px(0.);
            if offset < px(-0.5) {
                let top = Bounds::new(b.origin, size(b.size.width, band));
                let corners = Corners { top_left: radius, top_right: radius, bottom_right: none, bottom_left: none };
                window.paint_quad(
                    PaintQuad::new(top)
                        .corner_radii(corners)
                        .background(linear_gradient(180., linear_color_stop(solid, 0.), linear_color_stop(clear, 1.))),
                );
            }
            if offset > -max + px(0.5) {
                let bottom = Bounds::new(point(b.origin.x, b.bottom() - band), size(b.size.width, band));
                let corners = Corners { top_left: none, top_right: none, bottom_right: radius, bottom_left: radius };
                window.paint_quad(
                    PaintQuad::new(bottom)
                        .corner_radii(corners)
                        .background(linear_gradient(0., linear_color_stop(solid, 0.), linear_color_stop(clear, 1.))),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

/// How tall `thread`'s messages' well stands in a card `w` wide, all of
/// them showing.
fn card_height(c: &Comment, w: f32, window: &Window) -> f32 {
    let ui = theme::ui();
    let t = card_type();
    let text_w = measure(w);
    let messages: f32 = c
        .messages
        .iter()
        .map(|m| {
            let runs = [paint::run(m.text.len(), theme::white(1.), ui.regular)];
            let body = window
                .text_system()
                .shape_text(m.text.clone(), px(ui.reading), &runs, Some(px(text_w)), None)
                .map_or(t.line, |s| f32::from(s.size(px(t.line)).height).max(t.line));
            t.head + ui.space.hair + body
        })
        .sum();
    let gaps = t.gap * c.messages.len().saturating_sub(1) as f32;
    2. * t.pad + messages + gaps
}

impl Canvas {
    /// Pins a new thread at `on` and opens the field for its first message.
    pub(crate) fn start_comment(&mut self, on: Anchor, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_comment = None;
        self.composing = Some(Composing::New(on));
        if let Some(field) = &self.comment_field {
            field.begin("Add a comment");
        }
        cx.notify();
    }

    /// Opens thread `id`: its messages, the newest in view, and the field
    /// for a reply.
    pub(crate) fn open_thread(&mut self, id: Id, cx: &mut Context<Self>) {
        self.open_comment = Some(id);
        self.composing = Some(Composing::Reply(id));
        self.thread_scroll.scroll_to_bottom();
        if let Some(field) = &self.comment_field {
            field.begin("Reply");
        }
        cx.notify();
    }

    /// Closes the thread or the new comment: the field and the open pin both.
    pub(crate) fn close_comment(&mut self, cx: &mut Context<Self>) {
        let composing = self.composing.take();
        let open = self.open_comment.take();
        if composing.is_some() || open.is_some() {
            if let Some(field) = &self.comment_field {
                field.end();
            }
            cx.notify();
        }
    }

    pub(crate) fn comment_field_event(&mut self, code: isize, cx: &mut Context<Self>) {
        match code {
            CANCEL => self.close_comment(cx),
            SUBMIT => self.send_comment(cx),
            _ => {}
        }
    }

    /// Sends what the field holds: a new thread, or a reply to the open one.
    fn send_comment(&mut self, cx: &mut Context<Self>) {
        let Some(field) = &self.comment_field else { return };
        let text = field.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let author = self.person.clone();
        match self.composing.clone() {
            Some(Composing::New(on)) => {
                let id = self.board.read(cx).doc().fresh_id();
                let op = Op::Comment { on, text, author, id: Some(id), message: None, at: None };
                if self.apply(vec![op], None, cx).is_some() {
                    self.open_thread(id, cx);
                }
            }
            Some(Composing::Reply(comment)) => {
                let op = Op::Reply { comment, text, author, id: None, at: None };
                if self.apply(vec![op], None, cx).is_some() {
                    self.thread_scroll.scroll_to_bottom();
                    if let Some(field) = &self.comment_field {
                        field.begin("Reply");
                    }
                }
            }
            None => {}
        }
    }

    /// Resolves a thread (it closes) or reopens it (it stays open).
    pub(crate) fn resolve_thread(&mut self, id: Id, resolved: bool, cx: &mut Context<Self>) {
        if self.apply(vec![Op::Resolve { comment: id, resolved }], None, cx).is_some() && resolved {
            self.close_comment(cx);
        }
    }

    /// What the open thread or new comment is pinned to, on screen: an
    /// element's box with its pin (and a frame's title).
    fn comment_subject(&self, cx: &App) -> Option<Subject> {
        let doc = self.board.read(cx).doc();
        let anchor = match self.composing.as_ref()? {
            Composing::New(on) => on.clone(),
            Composing::Reply(id) => doc.comment(*id)?.on.clone(),
        };
        let o = self.bounds.origin;
        let local = |p: Point<Pixels>| point(p.x - o.x, p.y - o.y);
        match &anchor {
            Anchor::Element { element, .. } => {
                let e = doc.element(*element)?;
                let tl = local(self.window_point((e.x, e.y)));
                let br = local(self.window_point((e.x + e.w, e.y + e.h)));
                let b = Bounds::from_corners(tl, br);
                let framed = with_title(b, e.is_frame());
                let at = paint::anchor_point(doc, &anchor)?;
                let (pin, _) = paint::pin_place(local(self.window_point(at)), Some((b, e.is_frame())));
                let (top, bottom) = (framed.top().min(pin.top()), framed.bottom().max(pin.bottom()));
                Some(Subject::Element(Bounds::from_corners(point(framed.left(), top), point(framed.right(), bottom))))
            }
            Anchor::Canvas { x, y, .. } => Some(Subject::Pin(local(self.window_point((*x, *y))))),
        }
    }

    /// The open thread's card, its messages and the field under them in one
    /// surface over the board's frames and titles; a new comment's field
    /// alone. The glass stands on its own solid ground, so no outline or
    /// title shows through it.
    pub(crate) fn comment_element(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.board.read(cx).shared();
        if let Some(Composing::Reply(id)) = &self.composing
            && doc.comment(*id).is_none()
        {
            self.close_comment(cx);
        }
        let Some(subject) = self.comment_subject(cx) else {
            if let Some(field) = &self.comment_field {
                field.hide();
            }
            return None;
        };
        let thread: Option<Comment> = match &self.composing {
            Some(Composing::Reply(id)) => doc.comment(*id).cloned(),
            _ => None,
        };
        let view = self.bounds.size;
        let top = self.top_inset() as f32;
        let first = place(subject, view, top, thread.as_ref().map(|_| 0.));
        let card_w = first.card.map_or(FIELD_USABLE as f32, |c| f32::from(c.w));
        let tall = thread.as_ref().map(|c| card_height(c, card_w, window));
        let at = place(subject, view, top, tall);
        let field = self.comment_field.as_mut()?;
        field.layout(f64::from(f32::from(at.field.size.width)));
        let slot = field.element("storyboard-comment-field", 1.);
        let ground = div().absolute().inset_0().occlude().rounded(px(FIELD as f32 / 2.)).bg(theme::hex(theme::ui().glass_tint, 1.));
        let field = div().relative().flex_none().w(at.field.size.width).h(at.field.size.height).child(ground).child(slot);
        let stack = match thread.zip(at.card) {
            Some((c, card)) => self.thread_card(&c, card, field.into_any_element(), view.height, cx),
            None => div().absolute().left(at.field.origin.x).top(at.field.origin.y).child(field).into_any_element(),
        };
        Some(div().absolute().inset_0().child(stack).into_any_element())
    }

    /// A thread's one surface: its messages, oldest first and scrolling on
    /// their own past the well's cap, its Resolve (or Reopen) button on the
    /// first author's row, and `field` under them.
    fn thread_card(&self, c: &Comment, at: CardPlace, field: AnyElement, view_h: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let ui = theme::ui();
        let t = card_type();
        let well = ui.radius.nested(t.radius, t.inset);
        let now = unix_now();
        let id = c.id;
        let resolved = c.resolved;
        let label = if resolved { "Reopen" } else { "Resolve" };
        let mut resolve = Some(
            div()
                .id("resolve")
                .flex_none()
                .flex()
                .items_center()
                .h(px(RESOLVE))
                .my(px(-(RESOLVE - t.head) / 2.))
                .px(px(ui.space.sm))
                .rounded(px(ui.radius.nested(well, t.pad)))
                .text_size(px(ui.label))
                .font_weight(ui.medium)
                .text_color(theme::hex(ui.muted, 1.))
                .hover_style(|s| s.text_color(theme::white(0.85)).bg(theme::white(0.06)))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |c, _, _, cx| c.resolve_thread(id, !resolved, cx))),
        );
        let messages: Vec<_> = c
            .messages
            .iter()
            .map(|m| {
                let name = if m.author.kind == AuthorKind::Agent { format!("{} (agent)", m.author.name) } else { m.author.name.clone() };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(ui.space.hair))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(ui.space.sm))
                            .h(px(t.head))
                            .text_size(px(ui.label))
                            .line_height(px(t.head))
                            .child(div().font_weight(ui.medium).text_color(theme::white(0.85)).child(name))
                            .child(div().font_weight(ui.regular).text_color(theme::hex(ui.muted, 1.)).child(ago(&m.at, now)))
                            .child(div().flex_1())
                            .children(resolve.take()),
                    )
                    .child(
                        div()
                            .max_w(px(MEASURE))
                            .text_size(px(ui.reading))
                            .line_height(px(t.line))
                            .font_weight(ui.regular)
                            .text_color(theme::white(0.85))
                            .child(m.text.clone()),
                    )
            })
            .collect();
        let card = div()
            .id(SharedString::from(format!("thread-{id}")))
            .occlude()
            .absolute()
            .left(at.x)
            .w(at.w)
            .p(px(t.inset - 1.))
            .rounded(px(t.radius))
            .bg(theme::hex(CARD_BG, 1.))
            .border_1()
            .border_color(theme::white(0.08))
            .flex()
            .flex_col()
            .gap(px(t.inset))
            .child(
                div()
                    .relative()
                    .max_h(at.tallest)
                    .flex_shrink(1.)
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .rounded(px(well))
                    .bg(theme::hex(WELL_BG, 1.))
                    .child(
                        div()
                            .id("thread-messages")
                            .flex_shrink(1.)
                            .min_h(px(0.))
                            .overflow_y_scroll()
                            .track_scroll(&self.thread_scroll)
                            .p(px(t.pad))
                            .flex()
                            .flex_col()
                            .gap(px(t.gap))
                            .children(messages),
                    )
                    .child(edge_fades(self.thread_scroll.clone(), px(t.pad), WELL_BG, px(well))),
            )
            .child(field);
        let card = if at.over { card.bottom(view_h - at.edge) } else { card.top(at.edge) };
        card.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `gpui::*` brings GPUI's own `test` attribute; these are plain tests.
    use core::prelude::v1::test;

    #[test]
    fn stamps_read_as_how_long_ago() {
        let now = 1_797_415_200;
        assert_eq!(ago("2026-12-16T09:00:00Z", now), "1h");
        assert_eq!(ago("2026-12-16T09:59:30Z", now), "now");
        assert_eq!(ago("2026-12-16T09:35:00Z", now), "25m");
        assert_eq!(ago("2026-12-01T10:00:00Z", now), "2026-12-01");
        assert_eq!(ago("not a time", now), "");
    }

    const VIEW: (f32, f32) = (1440., 900.);

    fn view() -> Size<Pixels> {
        size(px(VIEW.0), px(VIEW.1))
    }

    fn element(x: f32, y: f32, w: f32, h: f32) -> Subject {
        Subject::Element(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
    }

    /// The field's left, top, width.
    fn field(p: &Place) -> (f32, f32, f32) {
        let f = p.field;
        (f32::from(f.origin.x), f32::from(f.origin.y), f32::from(f.size.width))
    }

    #[test]
    fn the_field_is_the_row_under_its_element_edge_to_edge() {
        // 179, 480 and 852 points wide at 100 %, and the 852 at 69 %.
        for w in [179., 480., 852., 585.4] {
            let p = place(element(200., 120., w, 200.), view(), 0., None);
            assert_eq!(field(&p), (200., 328., w), "{w}");
            assert!(!p.flipped);
        }
    }

    #[test]
    fn an_element_too_narrow_to_type_under_gets_the_usable_width_centred() {
        // A 179-point note at 69 % is 123 points on screen.
        let p = place(element(400., 120., 123., 123.), view(), 0., None);
        let (x, y, w) = field(&p);
        assert_eq!((w, y), (FIELD_USABLE as f32, 251.));
        assert!((x + w / 2. - (400. + 123. / 2.)).abs() < 0.01, "centred under the note");
    }

    #[test]
    fn a_loose_pin_gets_the_default_width_at_its_point() {
        let p = place(Subject::Pin(point(px(300.), px(400.))), view(), 0., None);
        assert_eq!(field(&p), (300., 408., FIELD_LOOSE as f32));
    }

    #[test]
    fn an_element_wider_than_the_view_spans_what_shows_of_it() {
        let p = place(element(-300., 100., 2400., 300.), view(), 0., None);
        assert_eq!(field(&p), (EDGE_ROOM, 408., VIEW.0 - 2. * EDGE_ROOM));
    }

    #[test]
    fn the_messages_come_first_and_the_reply_field_under_them() {
        let p = place(element(200., 120., 480., 200.), view(), 0., Some(200.));
        let card = p.card.expect("a card");
        assert!(!card.over && !p.flipped);
        let inset = card_type().inset;
        assert_eq!(f32::from(card.edge), 328., "the thread stands under the element");
        assert_eq!(field(&p), (200. + inset, 328. + inset + 200. + inset, 480. - 2. * inset), "the field in the same surface, under the messages");
        assert_eq!((f32::from(card.x), f32::from(card.w)), (200., 480.), "the surface spans the element");
        assert_eq!(measure(f32::from(card.w)), MEASURE, "its words keep a measure that reads");
        assert_eq!(f32::from(card.tallest), CARD_TALL);
    }

    #[test]
    fn the_history_shares_the_fields_edges_or_is_an_inset_region_under_a_very_wide_one() {
        let inset = card_type().inset;
        let p = place(element(40., 60., 1200., 200.), view(), 0., Some(200.));
        let (fx, _, fw) = field(&p);
        let card = p.card.expect("a card");
        assert_eq!(f32::from(card.w), CARD_WIDE);
        assert_eq!(f32::from(card.x), 40. + (1200. - CARD_WIDE) / 2., "centred under the element");
        assert_eq!((fx, fw), (f32::from(card.x) + inset, CARD_WIDE - 2. * inset), "the field inset in it");
        let narrow = place(element(200., 60., 120., 200.), view(), 0., Some(200.));
        let card = narrow.card.expect("a card");
        let (nx, _, nw) = field(&narrow);
        assert_eq!(f32::from(card.w), FIELD_USABLE as f32, "a narrow element's thread is the usable width");
        assert_eq!((nx, nw), (f32::from(card.x) + inset, f32::from(card.w) - 2. * inset));
    }

    #[test]
    fn a_long_thread_caps_its_card_and_scrolls() {
        let p = place(element(200., 60., 480., 120.), view(), 0., Some(2400.));
        let card = p.card.expect("a card");
        assert_eq!(f32::from(card.tallest), CARD_TALL, "the card scrolls past its cap");
        let inset = card_type().inset;
        assert_eq!(field(&p).1, f32::from(card.edge) + inset + CARD_TALL + inset, "the field under the capped well");
        assert!(f32::from(p.field.bottom()) <= VIEW.1 - BOTTOM_ROOM, "clear of the bar");
    }

    #[test]
    fn the_stack_flips_whole_only_when_there_is_no_room_under_its_element() {
        // More room above, yet the thread fits under: it stays under.
        let inset = card_type().inset;
        let p = place(element(200., 620., 480., 60.), view(), 0., Some(60.));
        assert!(!p.flipped);
        assert_eq!(f32::from(p.card.expect("a card").edge), 688.);
        assert_eq!(field(&p).1, 688. + inset + 60. + inset);
        // A longer one does not: messages and field stand over the element
        // in the same order, the field nearest it.
        let p = place(element(200., 620., 480., 60.), view(), 0., Some(300.));
        assert!(p.flipped);
        let card = p.card.expect("a card");
        assert!(card.over);
        assert_eq!(f32::from(card.edge), 620. - GAP, "the surface's foot over the element");
        assert_eq!(f32::from(p.field.bottom()), 620. - GAP - inset, "the field at its foot, the messages over it");
    }

    #[test]
    fn near_the_bottom_right_corner_the_thread_flips_above_and_stays_on_screen() {
        // The corner note: its bottom 40 points over the bar's room.
        let note = element(1240., 660., 180., 140.);
        let p = place(note, view(), 0., Some(260.));
        assert!(p.flipped);
        let inset = card_type().inset;
        let (x, y, w) = field(&p);
        assert_eq!((y, w), (660. - GAP - inset - FIELD as f32, 180. - 2. * inset));
        assert!(x + w <= VIEW.0 - EDGE_ROOM);
        let card = p.card.expect("a card");
        assert!(card.over, "the thread stands above the note");
        assert_eq!(f32::from(card.edge), 660. - GAP);
        assert!(f32::from(card.x) + f32::from(card.w) <= VIEW.0 - EDGE_ROOM, "inside the view");
        // A new comment there flips the same way.
        assert!(place(note, view(), 0., None).flipped);
    }

    #[test]
    fn the_field_stays_on_screen_when_its_element_runs_off_it() {
        // Zoomed into a frame taller than the view: the field rests on the
        // view's foot, the history over it.
        let p = place(element(100., -500., 900., 2500.), view(), 52., Some(400.));
        let (_, y, _) = field(&p);
        assert_eq!(y, VIEW.1 - BOTTOM_ROOM - card_type().inset - FIELD as f32);
        assert!(p.card.is_some_and(|c| c.over));
        // An element scrolled off the top: the field waits under the bar.
        let p = place(element(100., -400., 300., 200.), view(), 52., None);
        assert_eq!(field(&p).1, 52. + EDGE_ROOM);
        // One off the bottom: it waits over the bar's room.
        let p = place(element(100., 1200., 300., 200.), view(), 52., None);
        assert_eq!(field(&p).1, VIEW.1 - BOTTOM_ROOM - FIELD as f32);
    }

    /// A frame round two notes and the arrow between them, back to front.
    fn pinned_board() -> (Document, [Id; 4]) {
        use pm_storyboard::{Arrow, ArrowStyle, Element, End, Kind, Note};
        let ids = ["Frame001", "NoteAAAA", "NoteBBBB", "Arrow001"].map(|s| Id::parse(s).unwrap());
        let [frame, a, b, arrow] = ids;
        let note = |id, x| Element::new(id, x, 0., 100., 100., Kind::Note(Note::default()));
        let link = Arrow { from: End::element(a), to: End::element(b), style: ArrowStyle::Straight, label: None, color: None };
        let elements = [
            Element::new(frame, -50., -50., 500., 200., Kind::Frame(Default::default())),
            note(a, 0.),
            note(b, 300.),
            Element::new(arrow, 0., 0., 0., 0., Kind::Arrow(link)),
        ];
        let mut doc = Document::new("Pins");
        doc.apply(&elements.map(|element| Op::Add { element, index: None })).unwrap();
        (doc, ids)
    }

    fn pinned_to(anchor: &Anchor) -> Option<Id> {
        match anchor {
            Anchor::Element { element, .. } => Some(*element),
            _ => None,
        }
    }

    #[test]
    fn a_comment_goes_to_the_front_most_element_under_the_press() {
        let (doc, [frame, a, _, arrow]) = pinned_board();
        // The arrow over the frame takes it, where it runs.
        assert_eq!(pinned_to(&anchor_at(&doc, (200., 50.), 1.)), Some(arrow));
        // A note in the frame takes it, at the point pressed.
        let on_note = anchor_at(&doc, (25., 75.), 1.);
        assert_eq!(pinned_to(&on_note), Some(a));
        assert!(matches!(on_note, Anchor::Element { x, y, .. } if (x - 0.25).abs() < 1e-9 && (y - 0.75).abs() < 1e-9));
        // The frame's own ground, and its title over it.
        assert_eq!(pinned_to(&anchor_at(&doc, (200., 120.), 1.)), Some(frame));
        assert_eq!(pinned_to(&anchor_at(&doc, (0., -60.), 1.)), Some(frame));
        // Nothing there: the comment stays loose on the canvas.
        assert!(matches!(anchor_at(&doc, (900., 900.), 1.), Anchor::Canvas { x, y, .. } if x == 900. && y == 900.));
    }

    #[test]
    fn a_field_flipped_over_a_frame_stands_above_its_title() {
        let b = Bounds::new(point(px(60.), px(420.)), size(px(852.), px(300.)));
        let band = theme::FRAME_TITLE_GAP + theme::ui().label * 1.25;
        let framed = with_title(b, true);
        assert_eq!(f32::from(framed.top()), 420. - band);
        assert_eq!((framed.left(), framed.right(), framed.bottom()), (b.left(), b.right(), b.bottom()));
        assert_eq!(with_title(b, false), b, "a note has no title");
        let narrow = Bounds::new(b.origin, size(px(theme::FRAME_TITLE_FROM - 1.), px(300.)));
        assert_eq!(with_title(narrow, true), narrow, "too narrow to show one");
        // No room for the thread under the frame: it flips over the title.
        let p = place(Subject::Element(framed), view(), 0., Some(130.));
        assert!(p.flipped);
        assert!(f32::from(p.field.bottom()) <= 420. - band - GAP + 0.01, "{:?}", p.field);
    }

    #[test]
    fn a_flipped_thread_stays_below_the_bar_floating_over_the_top() {
        let top = 52.;
        let p = place(element(200., 300., 480., 470.), view(), top, Some(900.));
        assert!(p.flipped);
        let card = p.card.expect("a card");
        let card_top = f32::from(card.edge) - f32::from(card.tallest) - 3. * card_type().inset - FIELD as f32;
        assert!(card_top >= top + EDGE_ROOM - 0.01, "{card_top}");
    }
}
