//! Comments, as in FigJam: the comment tool pins a thread on the canvas or
//! on the element under the press (where it moves and scales with it), and
//! a pin opens its thread. The thread's messages stand in an inset card
//! under the element and the field under them, in the bar's Liquid Glass:
//! 36 tall, radius 18, as wide as the element (240 to 420). Return sends,
//! Escape closes. AppKit owns the field (typing, input methods, dictation);
//! Generate Image… asks for its prompt in the same field.
use crate::{
    canvas::Canvas,
    chrome::{self, MARGIN},
    theme,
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
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use pm_storyboard::{Anchor, AuthorKind, Comment, Id, Op};
use std::{cell::Cell, rc::Rc};

/// The field's capsule (the design brief).
pub(crate) const FIELD: f64 = 36.;
const FIELD_MIN: f64 = 240.;
const FIELD_MAX: f64 = 420.;
/// A thread pinned to the canvas gets a field this wide.
const FIELD_LOOSE: f64 = 280.;
/// The gap under the element, and between the card and the field.
const BELOW: f32 = 8.;
/// The send button: a 28 disc 4 in from the capsule's end (radius 14
/// inside 18, concentric).
const SEND: f64 = 28.;
const SEND_INSET: f64 = 4.;
/// The field's text lead and size.
const LEAD: f64 = 14.;
const TEXT: f64 = 13.;
/// The card: its corner and inset.
const CARD_RADIUS: f32 = 12.;
const CARD_PAD: f32 = 12.;
/// Room kept clear of the canvas's bottom edge for the tool bar.
const BOTTOM_ROOM: f32 = 80.;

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
    }

    unsafe impl NSTextFieldDelegate for FieldTarget {}

    impl FieldTarget {
        #[unsafe(method(send:))]
        fn send(&self, _sender: &AnyObject) {
            let _ = self.ivars().sender.try_send(SUBMIT);
        }
    }
);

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
            unsafe { msg_send![super(FieldTarget::alloc(mtm).set_ivars(FieldState { sender: tx })), init] };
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
        field.setFont(Some(&NSFont::systemFontOfSize(TEXT)));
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
        send.setContentTintColor(Some(&chrome::ns_color(theme::ui().accent)));
        send.setToolTip(Some(&NSString::from_str("Send (Return)")));
        body.addSubview(&send);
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
        field.layout(FIELD_MIN);
        Some(field)
    }

    pub(crate) fn layout(&mut self, width: f64) {
        if (self.width - width).abs() < 0.5 {
            return;
        }
        self.width = width;
        chrome::place_capsule(&self.root, &self.glass, &self.body, width, FIELD);
        let h = self.field.intrinsicContentSize().height.ceil().max(TEXT + 4.);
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

/// About how tall a thread's card and the field under it stand, for
/// placing them before they are laid out.
fn stack_height(thread: Option<&Comment>, width: f32) -> f32 {
    let field = FIELD as f32;
    let Some(c) = thread else { return field };
    let per_line = ((width - 2. * CARD_PAD) / 7.).max(12.);
    let messages: f32 = c
        .messages
        .iter()
        .map(|m| 20. + 18. * (m.text.chars().count() as f32 / per_line).ceil().max(1.))
        .sum();
    let card = 2. * CARD_PAD + messages + 10. * c.messages.len() as f32 + 20.;
    card + BELOW + field
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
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

    /// Opens thread `id`: its messages and the field for a reply.
    pub(crate) fn open_thread(&mut self, id: Id, cx: &mut Context<Self>) {
        self.open_comment = Some(id);
        self.composing = Some(Composing::Reply(id));
        if let Some(field) = &self.comment_field {
            field.begin("Reply");
        }
        cx.notify();
    }

    /// Closes the thread or the new comment.
    pub(crate) fn close_comment(&mut self, cx: &mut Context<Self>) {
        if self.composing.take().is_some() || self.open_comment.take().is_some() {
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
                if self.apply(vec![op], None, cx).is_some()
                    && let Some(field) = &self.comment_field
                {
                    field.begin("Reply");
                }
            }
            None => {}
        }
    }

    fn resolve_thread(&mut self, id: Id, resolved: bool, cx: &mut Context<Self>) {
        if self.apply(vec![Op::Resolve { comment: id, resolved }], None, cx).is_some() && resolved {
            self.close_comment(cx);
        }
    }

    /// Where the open thread or new comment sits on screen, relative to the
    /// canvas: the element's box (or the pin's point) and how wide the field
    /// stands under it.
    fn comment_place(&self, cx: &App) -> Option<(Bounds<Pixels>, f64)> {
        let doc = self.board.read(cx).doc();
        let anchor = match self.composing.as_ref()? {
            Composing::New(on) => on.clone(),
            Composing::Reply(id) => doc.comment(*id)?.on.clone(),
        };
        let o = self.bounds.origin;
        match anchor {
            Anchor::Element { element, .. } => {
                let e = doc.element(element)?;
                let tl = self.window_point((e.x, e.y));
                let br = self.window_point((e.x + e.w, e.y + e.h));
                let b = Bounds::from_corners(point(tl.x - o.x, tl.y - o.y), point(br.x - o.x, br.y - o.y));
                let w = f64::from(f32::from(b.size.width)).clamp(FIELD_MIN, FIELD_MAX);
                Some((b, w))
            }
            Anchor::Canvas { x, y, .. } => {
                let p = self.window_point((x, y));
                Some((Bounds::new(point(p.x - o.x, p.y - o.y), size(px(0.), px(0.))), FIELD_LOOSE))
            }
        }
    }

    /// The open thread's card and the field, under what they are pinned to.
    pub(crate) fn comment_element(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some((anchor, width)) = self.composing.as_ref().and_then(|_| self.comment_place(cx)) else {
            if let Some(field) = &self.comment_field {
                field.hide();
            }
            return None;
        };
        let field = self.comment_field.as_mut()?;
        field.layout(width);
        let field_slot = field.element("storyboard-comment-field", 1.);
        let w = px(width as f32);
        let view = self.bounds.size;
        let left = anchor.origin.x.clamp(px(8.), (view.width - w - px(8.)).max(px(8.)));
        let top = (anchor.origin.y + anchor.size.height + px(BELOW)).max(px(8.));
        let doc = self.board.read(cx).shared();
        let thread: Option<Comment> = match &self.composing {
            Some(Composing::Reply(id)) => doc.comment(*id).cloned(),
            _ => None,
        };
        // Near the bottom the thread and field rise to stay clear of the bar.
        let fits = top + px(stack_height(thread.as_ref(), width as f32)) <= view.height - px(BOTTOM_ROOM);
        let card = thread.map(|c| self.thread_card(&c, w, cx));
        let column = div().absolute().left(left).w(w).flex().flex_col().gap(px(BELOW)).children(card).child(field_slot);
        Some(if fits { column.top(top) } else { column.bottom(px(BOTTOM_ROOM)) }.into_any_element())
    }

    /// A thread's messages, oldest first, and its Resolve button.
    fn thread_card(&self, c: &Comment, w: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let now = unix_now();
        let id = c.id;
        let resolved = c.resolved;
        let messages = c.messages.iter().map(|m| {
            let name = if m.author.kind == AuthorKind::Agent { format!("{} (agent)", m.author.name) } else { m.author.name.clone() };
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::white(0.85)).child(name))
                        .child(div().text_size(px(12.)).text_color(theme::white(0.4)).child(ago(&m.at, now))),
                )
                .child(div().text_size(px(13.)).line_height(px(18.)).text_color(theme::white(0.85)).child(m.text.clone()))
        });
        let label = if resolved { "Reopen" } else { "Resolve" };
        div()
            .id(SharedString::from(format!("thread-{id}")))
            .occlude()
            .w(w)
            .p(px(CARD_PAD))
            .rounded(px(CARD_RADIUS))
            .bg(theme::hex(0x1c1c1e, 0.97))
            .border_1()
            .border_color(theme::white(0.08))
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(messages)
            .child(
                div().flex().justify_end().child(
                    div()
                        .id("resolve")
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(CARD_RADIUS - CARD_PAD + 4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::white(0.54))
                        .hover_style(|s| s.text_color(theme::white(0.85)).bg(theme::white(0.06)))
                        .cursor_pointer()
                        .child(label)
                        .on_click(cx.listener(move |c, _, _, cx| c.resolve_thread(id, !resolved, cx))),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn stamps_read_as_how_long_ago() {
        let now = 1_797_415_200;
        assert_eq!(ago("2026-12-16T09:00:00Z", now), "1h");
        assert_eq!(ago("2026-12-16T09:59:30Z", now), "now");
        assert_eq!(ago("2026-12-16T09:35:00Z", now), "25m");
        assert_eq!(ago("2026-12-01T10:00:00Z", now), "2026-12-01");
        assert_eq!(ago("not a time", now), "");
    }
}
