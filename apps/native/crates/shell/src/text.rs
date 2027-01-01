//! Native primary/multiline editors and a dense GPUI field with an AppKit edit slot.
use crate::appkit::gpui_view;
use gpui::{prelude::*, *};
use gpui_macos::native_text::NativeTextSlot;
pub use gpui_macos::native_text::{TextEvent, TextKind};
use std::rc::Rc;

pub struct TextField {
    build: Option<crate::native_control::BuildSnapshot>,
    build_pixels: Rc<std::cell::RefCell<crate::native_control::BuildPixels>>,
    slot: Rc<NativeTextSlot>,
    /// Where the slot was painted inside a scroll layer, to follow it.
    kind: TextKind,
    value: String,
    placeholder: SharedString,
    /// Drawn after the value in `muted` while not editing (`34 px`).
    unit: Option<SharedString>,
    tokens: pm_design::Tokens,
    /// A composer's last submitted text, cleared once the model empties it.
    submitted: Option<String>,
    composer_epoch: Option<u64>,
    composer_optimistic: bool,
    /// The newest host replacement this field took (see
    /// [`Self::set_value_from_host`]).
    host_value: u64,
    /// A multiline editor that takes its container's whole height (Shader Lab,
    /// Notes) instead of four rows.
    fill: bool,
    /// No well of its own: the field sits inside a control that draws one
    /// (the search field).
    bare: bool,
    /// It stands in a well its row draws, a well high: no fill or edge of
    /// its own, but its own ring while it is edited.
    segment: bool,
    /// What the value is, in the well's leading square.
    prefix: Option<FieldPrefix>,
    /// One of three wells on a line: its lead and end give way to its digits.
    slim: bool,
    level: Option<(f64, f64)>,
    inline_name: bool,
    /// Source text, in this family: one line least, and the face is kept
    /// when the tokens change.
    code: Option<String>,
    /// The value's ink at rest, when it is not the text ink (a value an
    /// expression drives).
    ink: Option<u32>,
    /// The width the editor was last given, to count its wrapped lines.
    width: Rc<std::cell::Cell<f32>>,
    /// A press opened it and the keyboard is on its way (it moves at the next
    /// present): keys typed meanwhile wait for it (`typing`, PM-487).
    awaiting_keyboard: bool,
}
impl EventEmitter<TextEvent> for TextField {}
/// Whether `window` can host a native field (an AppKit window, not a
/// headless test window).
/// Figures of one width: a value keeps its place as it is dragged or typed in.
pub fn figures() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}
/// The room between a value and its unit: a hairline (`34 px`), none for a
/// sign that belongs to the number (`3:1`, `100%`, `45°`).
pub fn unit_gap(unit: &str, hair: f32) -> f32 {
    if unit.starts_with([':', '%', '°', '×']) { 0. } else { hair }
}
/// A value and its unit as one line of text (`34 px`, `3:1`).
pub fn with_unit(text: &str, unit: &str) -> String {
    if unit_gap(unit, 1.) == 0. { format!("{text}{unit}") } else { format!("{text} {unit}") }
}
/// What a value is, said inside its well: an axis letter or a glyph,
/// centred in the well's leading square. Dragging it scrubs the value.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldPrefix {
    Text(SharedString),
    Symbol(SharedString),
}
impl FieldPrefix {
    /// How wide the leading square is: a third narrower in a `slim` well.
    pub fn lead(t: &pm_design::Tokens, slim: bool) -> f32 {
        if slim { (t.metrics.field * 2. / 3.).round() } else { t.metrics.field }
    }
    pub fn element(&self, t: &pm_design::Tokens, slim: bool, window: &Window) -> gpui::Div {
        let square = div()
            .absolute()
            .left_0()
            .top_0()
            .w(px(Self::lead(t, slim)))
            .h(px(t.metrics.field))
            .flex()
            .items_center()
            .justify_center();
        match self {
            Self::Text(text) if t.aqua() => square
                .font_family(pm_design::TEXT_FONT)
                .font_weight(gpui::FontWeight::NORMAL)
                .text_size(px(t.typography.minimum))
                .text_color(rgb(t.colors.faint))
                .child(text.clone()),
            Self::Text(text) => square
                .text_size(px(t.typography.label))
                .text_color(rgb(t.colors.muted))
                .child(text.clone()),
            Self::Symbol(name) => square.child(crate::symbol::symbol(
                name,
                t.metrics.symbol_inline,
                crate::symbol::Weight::Regular,
                if t.aqua() { t.colors.faint } else { t.colors.muted },
                window,
            )),
        }
    }
}
pub fn available(window: &Window) -> bool {
    gpui_view(window).is_some()
}
impl TextField {
    pub fn new(
        kind: TextKind,
        label: &str,
        value: &str,
        tokens: pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = gpui_view(window).expect("a macOS window");
        let slot = Rc::new(NativeTextSlot::new(&view, kind, label, value));
        slot.set_font_size(tokens.typography.body as f64);
        let (tx, rx) = async_channel::unbounded();
        slot.on_event(Rc::new(move || {
            let _ = tx.try_send(());
        }));
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this
                    .update(cx, |this, cx| {
                        for event in this.slot.take_events() {
                            match &event {
                                TextEvent::Committed(value) => this.value = value.clone(),
                                TextEvent::Submitted(value) => {
                                    this.submitted = Some(value.clone());
                                }
                                TextEvent::Changed(value) if this.kind == TextKind::Composer => {
                                    this.value = value.clone();
                                }
                                _ => {}
                            }
                            cx.emit(event);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            build: None,
            build_pixels: Default::default(),
            slot,
            kind,
            value: value.into(),
            placeholder: SharedString::default(),
            unit: None,
            tokens,
            submitted: None,
            composer_epoch: None,
            composer_optimistic: false,
            host_value: 0,
            fill: false,
            bare: false,
            segment: false,
            prefix: None,
            slim: false,
            level: None,
            inline_name: false,
            code: None,
            ink: None,
            width: Rc::default(),
            awaiting_keyboard: false,
        }
    }
    /// The lines a multi-line field shows: its text as it wraps in the
    /// field's width, between one and [`MULTILINE_MOST`] lines.
    /// Past the most, the editor scrolls.
    fn lines(&self, window: &mut Window) -> f32 {
        let text = self.slot.value();
        let size = px(self.tokens.typography.body);
        let room = self.width.get() - 2. * self.text_origin().0;
        let mut lines = 0usize;
        for line in text.split('\n') {
            lines += 1;
            if self.code.is_some() {
                // The fixed-width face: every character is this wide.
                let across = (room / (f32::from(size) * MONO_ADVANCE)).floor().max(1.);
                lines += ((line.chars().count() as f32 / across).ceil() as usize).saturating_sub(1);
            } else if room > 0. && !line.is_empty() {
                let style = window.text_style();
                let font = Font {
                    family: pm_design::TEXT_FONT.into(),
                    ..style.font()
                };
                let run = TextRun {
                    len: line.len(),
                    font,
                    color: style.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                    letter_spacing: None,
                };
                let width = window
                    .text_system()
                    .shape_line(line.to_owned().into(), size, &[run])
                    .width;
                lines += (f32::from(width) / room).floor() as usize;
            }
        }
        lines.clamp(1, MULTILINE_MOST) as f32
    }
    /// A multiline editor in `family` (code editors use the mono face) that
    /// fills its parent's height.
    pub fn code_editor(&mut self, family: &str) {
        self.set_code(family);
        self.fill = true;
    }
    /// Source text in `family` (the mono face): no spelling marks,
    /// corrections or smart substitutions. The field keeps its own height.
    pub fn set_code(&mut self, family: &str) {
        let size = self.tokens.typography.body as f64;
        // The family's PostScript face when installed, else Menlo (always is).
        let face = [
            format!("{}-Regular", family.replace(' ', "")),
            "Menlo-Regular".into(),
        ]
        .into_iter()
        .find(|name| {
            objc2_app_kit::NSFont::fontWithName_size(
                &objc2_foundation::NSString::from_str(name),
                size,
            )
            .is_some()
        })
        .unwrap_or_default();
        self.slot.set_font(&face, size);
        // Code keeps Tab for indenting.
        self.slot.set_tab_inserts(true);
        // Code: no spelling marks, corrections or smart substitutions.
        if let Some(view) = self
            .slot
            .native_view()
            .downcast_ref::<objc2_app_kit::NSTextView>()
        {
            view.setContinuousSpellCheckingEnabled(false);
            view.setAutomaticSpellingCorrectionEnabled(false);
            view.setAutomaticQuoteSubstitutionEnabled(false);
            view.setAutomaticDashSubstitutionEnabled(false);
            view.setAutomaticTextReplacementEnabled(false);
            view.setGrammarCheckingEnabled(false);
        }
        self.code = Some(family.into());
    }
    /// The value's ink while it is not being edited; `None` is the text ink.
    pub fn set_ink(&mut self, ink: Option<u32>) {
        self.ink = ink;
    }
    /// The editor fills its container's height (a notes pane) instead of
    /// four rows.
    pub fn set_fill(&mut self, fill: bool) {
        self.fill = fill;
    }
    /// Muted hint shown while the field is empty (`metadata.placeholder`).
    /// Draw no well: the enclosing control owns the fill, edge and padding.
    /// Escape cancels the edit (the owner hears `Cancelled`) instead of
    /// committing it: a search field, which clears itself.
    pub fn set_escape_cancels(&mut self, cancels: bool) {
        self.slot.set_escape_cancels(cancels);
    }
    pub fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
    }
    /// Part of a well that holds more than the field: the well draws the
    /// fill and the edges, `kit::editing_edge` included.
    pub fn set_segment(&mut self, segment: bool) {
        self.segment = segment;
    }
    /// The range its well stands for: the well is a bar, filled to the value
    /// (`kit::level_bar`), except while it is typed in.
    pub fn set_level(&mut self, level: Option<(f64, f64)>) {
        self.level = level;
    }
    pub fn set_prefix(&mut self, prefix: Option<FieldPrefix>) {
        self.prefix = prefix;
    }
    pub fn set_slim(&mut self, slim: bool) {
        self.slim = slim;
    }
    /// An inline name keeps the surrounding text's line box while editing.
    pub fn set_inline_name(&mut self, inline: bool) {
        self.inline_name = inline;
    }
    pub fn set_unit(&mut self, unit: Option<SharedString>) {
        self.unit = unit;
    }
    /// A form number field's stepper (Frame Rate).
    pub fn set_stepper(&mut self, on: bool) {
        self.slot.set_stepper(on);
    }
    /// A form's field (Settings): AppKit's bordered field is the whole
    /// control, shown at all times; the unit stands beside it.
    pub fn snapshot_pending(&self) -> bool {
        !matches!(
            self.kind,
            TextKind::DenseText | TextKind::DenseNumber | TextKind::Canvas
        ) && self.slot.snapshot_visible()
            && self
                .build
                .and_then(|b| b.revision)
                .is_some_and(|r| !self.build_pixels.borrow().attempted(r))
    }
    pub fn set_build_snapshot(
        &mut self,
        build: Option<crate::native_control::BuildSnapshot>,
    ) -> bool {
        let build = build.filter(|b| b.ready.unwrap_or(0.) < 1. && self.kind != TextKind::Canvas);
        if self.build == build {
            return false;
        }
        self.build = build;
        if build.is_none() {
            *self.build_pixels.borrow_mut() = Default::default();
        }
        true
    }
    fn render_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let build = self.build;
        let pixels = self.build_pixels.clone();
        let snapshot = pixels.borrow().texture(build.and_then(|b| b.revision));
        let owner = cx.entity().downgrade();
        let slot = self.slot.clone();
        let t = &self.tokens;
        let _ = window;
        div()
            .id("native-text")
            .filter(crate::native_control::reveal_paint(build).0)
            .opacity(crate::native_control::reveal_paint(build).1)
            .w_full()
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .text_size(px(t.typography.body))
            .font_family(pm_design::TEXT_FONT)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(t.metrics.field))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                crate::slot_stage::stage_text(
                                    &slot,
                                    bounds,
                                    window.content_mask(),
                                    window,
                                );
                                if let Some(build) = build {
                                    if let Some(revision) = build.revision {
                                        if pixels.borrow_mut().capture(
                                            slot.native_view(),
                                            bounds,
                                            revision,
                                        ) {
                                            let _ = owner.update(cx, |_, cx| cx.notify());
                                        }
                                    }
                                    let (_, live) = pm_design::dots::snapshot_visibility(
                                        pixels.borrow().captured(),
                                        build.ready,
                                    );
                                    slot.stage_build_alpha(live as f64);
                                } else {
                                    slot.stage_build_alpha(1.);
                                }
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .children(
                        snapshot
                            .map(|image| div().absolute().inset_0().child(img(image).size_full())),
                    ),
            )
            .children(self.unit.clone().map(|unit| {
                div()
                    .flex_none()
                    .text_color(rgb(t.colors.secondary))
                    .child(unit)
            }))
            .into_any_element()
    }
    pub fn set_paste_handler(&mut self, handler: Rc<dyn Fn() -> bool>) {
        self.slot.set_paste_handler(handler);
    }
    pub fn set_placeholder(&mut self, text: &str) {
        if self.placeholder != text {
            self.slot.set_placeholder(text);
            self.placeholder = text.to_owned().into();
        }
    }
    /// Stages the slot again on a frame whose cached paint did not run, as
    /// last painted (in a scrolling region its container follows the scroll).
    pub fn keep(&self) {
        self.slot.keep();
    }
    /// Dialog-owned navigation; normal text slots retain their existing policy.
    pub fn set_label(&self, label: &str) {self.slot.set_label(label);}
    /// How a number field reads what was typed (`960/2`), when it commits.
    pub fn set_number_reader(&self, reader: gpui_macos::native_text::NumberReader) {
        self.slot.set_number_reader(reader);
    }
    pub fn set_host_navigation(&self, enabled: bool) {self.slot.set_host_navigation(enabled);}
    pub fn value(&self) -> &str {
        &self.value
    }
    /// Whether this value is currently accepting typed text.
    pub fn is_editing(&self) -> bool {
        self.slot.is_editing()
    }
    /// The text as it stands in the editor, typed but not yet committed.
    pub fn editing_text(&self) -> String {
        self.slot.value()
    }
    /// Replaces the text and keeps the editor open (a number field's arrow
    /// step: the person goes on stepping or typing).
    pub fn replace_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.slot.replace_value(value);
        self.value = value.into();
        cx.notify();
    }
    /// Whether the field has the keyboard now, not only asked to take it.
    pub fn has_keyboard(&self) -> bool {
        self.slot.has_keyboard()
    }
    pub fn begin_editing(&mut self, cx: &mut Context<Self>) {
        // Already typing in it: asked again (a double-click's second press,
        // a focus that follows the first), it keeps the keyboard. Taking it
        // again ends the edit, committing it and closing a field opened on
        // demand, so the next ⌘A selected every layer.
        if self.slot.has_keyboard() {
            return;
        }
        self.slot.begin_editing();
        self.await_keyboard();
        cx.notify();
    }
    /// Typing was held for a field on its way (a press that opens it): when
    /// this one takes the keyboard, what waited goes to it.
    fn await_keyboard(&mut self) {
        if crate::typing::expecting() && !self.slot.has_keyboard() {
            self.awaiting_keyboard = true;
        }
    }
    /// Ends editing and gives the keyboard back to the editor (Escape in a
    /// docked composer).
    pub fn blur(&mut self, cx: &mut Context<Self>) {
        self.slot.blur();
        cx.notify();
    }
    /// Focused with all its text selected, so typing replaces it.
    pub fn begin_editing_selecting_all(&mut self, cx: &mut Context<Self>) {
        if !self.slot.has_keyboard() {
            self.slot.begin_editing();
        }
        self.slot.set_selection(0, usize::MAX);
        self.await_keyboard();
        cx.notify();
    }
    /// How much of its bar the shown value fills.
    fn level_fraction(&self) -> Option<f32> {
        let (min, max) = self.level?;
        let value = self.value.trim().parse::<f64>().ok()?;
        Some(((value - min) / (max - min)).clamp(0., 1.) as f32)
    }
    /// Where the first line's text starts in the field.
    fn text_origin(&self) -> (f32, f32) {
        if self.kind == TextKind::Composer {
            COMPOSER_TEXT_ORIGIN
        } else {
            let (x, y) = MULTILINE_TEXT_ORIGIN;
            let (left, top) = self.multiline_nudge();
            (x + left, y + top)
        }
    }
    /// How far a multi-line editor moves in its well: its text starts on the
    /// inset every other value starts on, and one line stands in the middle
    /// of a well taller than it.
    fn multiline_nudge(&self) -> (f32, f32) {
        if self.kind != TextKind::Multiline || self.fill || self.bare {
            return (0., 0.);
        }
        let line = (self.tokens.typography.body * 1.3).ceil() + 2. * MULTILINE_TEXT_ORIGIN.1;
        (
            self.tokens.metrics.gap - MULTILINE_TEXT_ORIGIN.0,
            ((self.tokens.metrics.field - line) / 2.).max(0.),
        )
    }
    /// Select a UTF-16 prefix, leaving a filename extension intact.
    pub fn begin_editing_selecting_to(&mut self, end: usize, cx: &mut Context<Self>) {
        self.slot.begin_editing();
        self.slot.set_selection(0, end);
        cx.notify();
    }
    pub fn set_tokens(&mut self, tokens: pm_design::Tokens) {
        let resized = self.tokens.typography.body != tokens.typography.body;
        self.tokens = tokens;
        match self.code.clone() {
            // A source field keeps its face at the new size.
            Some(family) if resized => self.set_code(&family),
            Some(_) => {}
            None => self
                .slot
                .set_font_size(self.tokens.typography.body as f64),
        }
    }
    /// The panel marks a value its host set (`metadata.hostValue`, rising
    /// with each one): that value replaces the text even while the person is
    /// editing, once. Anything else, such as a late answer to their own
    /// typing, never replaces what they typed.
    pub fn set_value_from_host(&mut self, value: &str, revision: u64, cx: &mut Context<Self>) {
        if revision > self.host_value {
            self.host_value = revision;
            if self.slot.is_editing() && self.slot.value() != value {
                self.slot.replace_value(value);
                self.value = value.into();
                cx.notify();
                return;
            }
        }
        self.set_value(value, cx);
    }
    /// Whether `revision` marks a value the host set since the last one here.
    pub fn host_set(&self, revision: u64) -> bool {
        revision > self.host_value
    }
    /// Words put in the composer for the person (`metadata.hostValue`): they
    /// replace the draft mid-edit, with the caret (UTF-16) after what was put.
    pub fn put_in_composer(
        &mut self,
        value: &str,
        epoch: u64,
        revision: u64,
        caret: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.composer_epoch = Some(epoch);
        self.submitted = None;
        self.composer_optimistic = false;
        self.set_value_from_host(value, revision, cx);
        if let Some(caret) = caret {
            self.slot.set_selection(caret, caret);
        }
    }
    /// Desired height for a `TextKind::Composer` field, growing with wrapped
    /// lines up to `max_lines` before scrolling internally.
    pub fn composer_height_capped(&self, window: &mut Window, max_lines: f32) -> f32 {
        let lines = self
            .lines(window)
            .max(self.value.lines().count() as f32)
            .max(1.)
            .min(max_lines);
        // Each line as the editor spaces it (v1's 1.5), and its inset above and below.
        let line = self.tokens.typography.body
            * gpui_macos::native_text::COMPOSER_LEADING as f32;
        (lines * line + 2. * COMPOSER_TEXT_ORIGIN.1).max(self.tokens.metrics.hit)
    }
    /// Desired height for a `TextKind::Composer` field up to `tokens.metrics.composer_max_lines`.
    pub fn composer_height(&self, window: &mut Window) -> f32 {
        self.composer_height_capped(window, self.tokens.metrics.composer_max_lines)
    }
    /// Send and Return sample the same native editor. Marked input belongs to
    /// the input method until the person commits it.
    pub fn composer_submission(&mut self) -> Option<String> {
        if self.slot.has_marked_text() {
            return None;
        }
        let text = self.slot.value();
        self.submitted = Some(text.clone());
        Some(text)
    }

    pub fn composer_epoch(&self) -> Option<u64> {
        self.composer_epoch
    }

    pub fn set_composer_value(
        &mut self,
        value: &str,
        epoch: u64,
        sending: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.composer_epoch.replace(epoch);
        if let Some(sending) = sending {
            if !self.composer_optimistic
                && !self.slot.has_marked_text()
                && self.slot.value() == sending
            {
                self.composer_optimistic = true;
                self.replace_text(value, cx);
            }
            return;
        }
        if std::mem::take(&mut self.composer_optimistic) {
            self.submitted = None;
            if !self.slot.has_marked_text() {
                let editing = self.slot.value();
                if editing.is_empty() {
                    self.replace_text(value, cx);
                } else {
                    // New input during submission belongs to the next draft.
                    // Report it against the current epoch.
                    cx.emit(TextEvent::Changed(editing));
                }
            }
            return;
        }
        if !self.slot.is_editing() {
            if self.value != value {
                self.slot.set_value(value);
                self.value = value.into();
                cx.notify();
            }
            self.submitted = None;
            return;
        }
        if !previous.is_some_and(|previous| previous < epoch) {
            return;
        }
        let editing = self.slot.value();
        let Some(sent) = self.submitted.take() else {
            if editing.is_empty() && !value.is_empty() && !self.slot.has_marked_text() {
                self.replace_text(value, cx);
            }
            return;
        };
        if editing == sent && !self.slot.has_marked_text() {
            self.replace_text(value, cx);
        } else if !self.slot.has_marked_text() {
            // The person typed while the send was being admitted. Preserve
            // that input and publish it against the newly opened draft.
            let draft = if value.is_empty() {
                editing.strip_prefix(&sent).unwrap_or(&editing)
            } else {
                &editing
            };
            self.replace_text(draft, cx);
            cx.emit(TextEvent::Changed(draft.to_owned()));
        }
    }

    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        // A sent message leaves the composer once the model has taken it,
        // unless the person already typed on.
        if value.is_empty()
            && let Some(sent) = self.submitted.take()
            && self.slot.value() == sent
        {
            self.slot.replace_value("");
            self.value.clear();
            cx.notify();
            return;
        }
        self.slot.set_value(value);
        if !self.slot.is_editing() {
            self.value = value.into();
            cx.notify();
        }
    }
}
/// Where a multi-line native editor draws its first glyph, from its own
/// corner: the text container inset plus the line fragment padding.
const MULTILINE_TEXT_ORIGIN: (f32, f32) = (9., 3.);
/// Where a composer's first line box starts: its draft is written straight
/// on the composer, level with the controls under it
/// (`gpui_macos::native_text::COMPOSER_INSET` and the line fragment padding).
pub(crate) const COMPOSER_TEXT_ORIGIN: (f32, f32) = (7., 7.);
/// How far under a dense well's top its one-line editor starts, so the
/// text being edited stands on the baseline of the value drawn at rest.
const DENSE_EDIT_DROP: f32 = 4.5;
/// How far inside its frame a one-line editor starts its text.
const DENSE_EDIT_PADDING: f32 = 2.;
/// A character's advance in the fixed-width face, in ems.
const MONO_ADVANCE: f32 = 0.602;
/// The most lines a multi-line field grows to before it scrolls.
const MULTILINE_MOST: usize = 6;
impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The keyboard a press asked for has come: what waited for it goes in.
        if self.awaiting_keyboard {
            if self.slot.has_keyboard() {
                self.awaiting_keyboard = false;
                crate::typing::field_ready();
            } else if crate::typing::expecting() {
                window.request_animation_frame();
            } else {
                self.awaiting_keyboard = false;
            }
        }
        if matches!(self.kind, TextKind::Form | TextKind::FormNumber) {
            return self.render_form(window, cx);
        }
        let build = self.build;
        let pixels = self.build_pixels.clone();
        let slot = self.slot.clone();
        let multiline = (self.kind == TextKind::Multiline && !self.fill && !self.bare)
            .then(|| self.lines(window));
        // A composer grows with its wrapped lines too, not only its returns:
        // a long request stays in view while it is typed.
        let composer = (self.kind == TextKind::Composer && !self.fill).then(|| self.lines(window));
        let seen = self.width.clone();
        let entity = cx.entity().downgrade();
        let dense = matches!(self.kind, TextKind::DenseText | TextKind::DenseNumber);
        let editing = self.slot.is_editing() && build.is_none();
        let (t, bare) = (&self.tokens, self.bare);
        let segment = self.segment;
        // The leading square a prefix stands in, and how far it moves the
        // value (and its editor) from where an unprefixed one starts.
        let lead = FieldPrefix::lead(t, self.slim);
        let shift = if self.prefix.is_some() { lead - t.metrics.gap } else { 0. };
        let nudge = self.multiline_nudge();
        // The editor pads its own text; what is left of the well's inset.
        let start = if bare { 0. } else { t.metrics.gap - DENSE_EDIT_PADDING };
        let single = !matches!(self.kind, TextKind::Composer | TextKind::Multiline) && !self.fill;
        // A well is a soft ink fill with no outline; while it is edited a
        // neutral ring marks it (never the accent).
        // The ring is inside the well's edge: panels are translucent, and
        // an outer shadow would show through under the whole well.
        div()
            .id("native-text")
            .filter(crate::native_control::reveal_paint(build).0)
            .opacity(crate::native_control::reveal_paint(build).1)
            .relative()
            .w_full()
            .when(self.fill, |d| d.h_full())
            .when(!self.fill, |d| {
                d.h(px(if self.kind == TextKind::Composer {
                    self.composer_height(window)
                } else if self.inline_name {
                    f32::from(window.line_height())
                } else if bare {
                    // One line, so the control around it can centre the text.
                    (self.tokens.typography.body * 1.35).ceil()
                } else if let Some(lines) = multiline {
                    // As tall as its lines: the text view's line height and
                    // its inset above and below.
                    (lines * (self.tokens.typography.body * 1.3).ceil()
                        + 2. * (MULTILINE_TEXT_ORIGIN.1 + nudge.1))
                        .max(self.tokens.metrics.field)
                } else {
                    self.tokens.metrics.field
                }))
            })
            // Every value starts on one inset down a column; a well with a
            // unit trades its trailing padding for the value's room.
            .pl(px(if bare { 0. } else { self.tokens.metrics.gap + shift }))
            .pr(px(if bare {
                0.
            } else if segment || self.slim {
                // The well has the field's marks after it.
                self.tokens.space.hair
            } else if self.unit.is_some() {
                self.tokens.space.xs
            } else {
                self.tokens.metrics.gap
            }))
            .when(!bare, |d| {
                d.rounded(px(if single {
                    t.metrics.inner_radius
                } else {
                    t.metrics.control_radius
                }))
                .when(!segment, |d| {
                    d.bg(crate::kit::well_fill(t)).shadow(if self.level.is_some() {
                        crate::kit::level_edge(t)
                    } else {
                        crate::kit::well_edge(t)
                    })
                })
                // A step deeper under the pointer: the well takes input.
                .when(!editing && !segment, |d| {
                    let over = crate::kit::ink(t.colors.text, t.translucency.selected);
                    d.hover_style(move |s| s.bg(over))
                })
                .when(editing && !segment, |d| {
                    d.shadow(crate::kit::editing_edge(t))
                })
            })
            .text_color(rgb(self.ink.unwrap_or(self.tokens.colors.text)))
            .text_size(px(self.tokens.typography.body))
            .font_family(pm_design::TEXT_FONT)
            .when(self.kind == TextKind::DenseNumber, |d| d.font_features(figures()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _window, cx| {
                    if this.build.is_some() {
                        return;
                    }
                    // A press while it already has the keyboard (a double-click's
                    // second press) leaves it: taking it again ended the edit,
                    // which commits and closes a field opened on demand.
                    if this.build.is_none() && !this.slot.has_keyboard() {
                        this.slot.begin_editing();
                        // Under load the keyboard moves a slow frame later:
                        // what is typed until then is for this field, never
                        // ⌘A on the layers or digits on the playhead.
                        if !this.slot.has_keyboard() {
                            crate::typing::expect();
                            this.awaiting_keyboard = true;
                        }
                    }
                    cx.notify();
                }),
            )
            .flex()
            .items_center()
            .children(self.level_fraction().filter(|_| !editing).map(|f| crate::kit::level_bar(t, f)))
            .children(self.prefix.as_ref().map(|prefix| prefix.element(t, self.slim, window)))
            .when(dense && !editing && self.value.is_empty(), |d| {
                d.text_color(rgb(self.tokens.colors.muted))
                    .child(self.placeholder.clone())
            })
            // A text view has no placeholder of its own: draw it where its
            // first line starts (the view's container inset and line padding).
            .when(
                matches!(self.kind, TextKind::Composer | TextKind::Multiline)
                    && !self.placeholder.is_empty()
                    && self.slot.value().is_empty(),
                |d| {
                    let (left, top) = self.text_origin();
                    let composer = self.kind == TextKind::Composer;
                    d.child(
                        div()
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            // A composer's placeholder is the third text step,
                            // in the line box its draft is set in.
                            .when(composer, |d| {
                                d.line_height(px(self.tokens.typography.body
                                    * gpui_macos::native_text::COMPOSER_LEADING as f32))
                            })
                            .text_color(rgb(if composer {
                                self.tokens.colors.faint
                            } else {
                                self.tokens.colors.muted
                            }))
                            .child(self.placeholder.clone()),
                    )
                },
            )
            .when(dense && !editing && !self.value.is_empty(), |d| {
                d.overflow_hidden()
                    .child(div().min_w(px(0.)).truncate().child(self.value.clone()))
                    .children(self.unit.clone().map(|unit| {
                        div()
                            .flex_none()
                            .ml(px(unit_gap(&unit, self.tokens.space.hair)))
                            .text_color(rgb(self.tokens.colors.muted))
                            .child(unit)
                    }))
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        // A new width wraps the text anew: count again.
                        let width = f32::from(bounds.size.width);
                        if (multiline.is_some() || composer.is_some())
                            && (seen.replace(width) - width).abs() > 0.5
                        {
                            let _ = entity.update(cx, |_, cx| cx.notify());
                        }
                        let mask = window.content_mask();
                        // Same content rectangle and token-sized native font in either mode.
                        // A one-line field sets its text at its top; the
                        // value drawn at rest is centred in the well. The
                        // editor stands lower by the difference, so a value
                        // does not jump when it is clicked.
                        let mut bounds = bounds;
                        if dense {
                            bounds.origin.y += px(DENSE_EDIT_DROP);
                            bounds.size.height -= px(DENSE_EDIT_DROP);
                            bounds.origin.x += px(start);
                            bounds.size.width -= px(start);
                        }
                        bounds.origin.x += px(nudge.0);
                        bounds.size.width -= px(2. * nudge.0);
                        bounds.origin.y += px(nudge.1);
                        bounds.size.height -= px(nudge.1);
                        if build.is_none() {
                            slot.stage_build_alpha(1.);
                        }
                        crate::slot_stage::stage_text(&slot, bounds, mask, window);
                        if let Some(build) = build {
                            if !dense {
                                if let Some(revision) = build.revision {
                                    if pixels.borrow_mut().capture(
                                        slot.native_view(),
                                        bounds,
                                        revision,
                                    ) {
                                        let _ = entity.update(cx, |_, cx| cx.notify());
                                    }
                                }
                            }
                            let (_, live) = pm_design::dots::snapshot_visibility(
                                dense || pixels.borrow().captured(),
                                build.ready,
                            );
                            slot.stage_build_alpha(live as f64);
                        } else {
                            slot.stage_build_alpha(1.);
                        }
                        // Use a capture completed in this paint at scroll rest.
                        let snapshot = pixels.borrow().texture(build.and_then(|b| b.revision));
                        if let Some(image) = snapshot {
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                Corners::default(),
                                0.,
                                image,
                                0,
                                false,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0()
                .left(px(shift)),
            )
            .into_any_element()
    }
}
#[cfg(test)]
mod unit_tests {
    #[test]
    fn a_ratio_unit_sits_on_its_number() {
        assert_eq!(super::with_unit("3", ":1"), "3:1");
        assert_eq!(super::with_unit("34", "px"), "34 px");
        assert_eq!(super::with_unit("45", "°"), "45°");
        assert_eq!(super::unit_gap(":1", 1.), 0.);
        assert_eq!(super::unit_gap("dB", 1.), 1.);
    }
}
