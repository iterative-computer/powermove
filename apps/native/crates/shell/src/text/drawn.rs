//! An editor painted and hit-tested with the same GPUI text layout.
mod edit;
mod input;
mod view;

use super::*;
use edit::{Editor, Mask, bytes, selection, utf16};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::Duration,
};
use view::{Drag, Layout};

pub fn available(_: &Window) -> bool {
    true
}

pub struct TextField {
    kind: TextKind,
    tokens: pm_design::Tokens,
    label: RefCell<SharedString>,
    value: String,
    editor: Editor,
    focus: FocusHandle,
    editing: bool,
    request_focus: Option<bool>,
    subscriptions: Vec<Subscription>,
    shortcuts: Option<Subscription>,
    blink: Option<Task<()>>,
    caret_visible: bool,
    layout: Option<Layout>,
    reveal: bool,
    vertical_x: Option<Pixels>,
    drag: Option<Drag>,
    placeholder: SharedString,
    prefix: Option<FieldPrefix>,
    unit: Option<SharedString>,
    level: Option<(f64, f64)>,
    build: Option<crate::native_control::BuildSnapshot>,
    code: Option<SharedString>,
    ink: Option<u32>,
    fill: bool,
    bare: bool,
    segment: bool,
    slim: bool,
    inline_name: bool,
    disabled: bool,
    password: bool,
    error: bool,
    stepper: bool,
    escape_cancels: bool,
    host_navigation: Cell<bool>,
    reader: RefCell<Option<NumberReader>>,
    paste_handler: Option<Rc<dyn Fn() -> bool>>,
    host_value: u64,
    composer_epoch: Option<u64>,
    composer_optimistic: bool,
    submitted: Option<String>,
}

impl EventEmitter<TextEvent> for TextField {}
impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextField {
    pub fn new(
        kind: TextKind,
        label: &str,
        value: &str,
        tokens: pm_design::Tokens,
        _: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            kind,
            tokens,
            label: RefCell::new(label.to_owned().into()),
            value: value.into(),
            editor: Editor::new(value),
            focus: cx.focus_handle().tab_stop(true),
            editing: false,
            request_focus: None,
            subscriptions: vec![],
            shortcuts: None,
            blink: None,
            caret_visible: true,
            layout: None,
            reveal: true,
            vertical_x: None,
            drag: None,
            placeholder: SharedString::default(),
            prefix: None,
            unit: None,
            level: None,
            build: None,
            code: None,
            ink: None,
            fill: false,
            bare: false,
            segment: false,
            slim: false,
            inline_name: false,
            disabled: false,
            password: false,
            error: false,
            stepper: false,
            escape_cancels: false,
            host_navigation: Cell::new(false),
            reader: RefCell::new(None),
            paste_handler: None,
            host_value: 0,
            composer_epoch: None,
            composer_optimistic: false,
            submitted: None,
        }
    }

    pub fn code_editor(&mut self, family: &str) {
        self.set_code(family);
        self.fill = true;
    }
    pub fn set_code(&mut self, family: &str) {
        self.code = Some(family.to_owned().into());
    }
    pub fn set_placeholder(&mut self, text: &str) {
        self.placeholder = text.to_owned().into();
    }
    pub fn set_label(&self, label: &str) {
        self.label.replace(label.to_owned().into());
    }
    pub fn set_number_reader(&self, reader: NumberReader) {
        self.reader.replace(Some(reader));
    }
    pub fn set_paste_handler(&mut self, handler: Rc<dyn Fn() -> bool>) {
        self.paste_handler = Some(handler);
    }
    pub fn set_host_navigation(&self, enabled: bool) {
        self.host_navigation.set(enabled);
    }
    pub fn keep(&self) {}
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    pub fn set_build_snapshot(
        &mut self,
        build: Option<crate::native_control::BuildSnapshot>,
    ) -> bool {
        let build = build.filter(|b| b.ready.unwrap_or(0.) < 1. && self.kind != TextKind::Canvas);
        let changed = self.build != build;
        self.build = build;
        changed
    }
    pub fn set_tokens(&mut self, tokens: pm_design::Tokens) {
        self.tokens = tokens;
    }
    pub fn set_ink(&mut self, ink: Option<u32>) {
        self.ink = ink;
    }
    pub fn set_level(&mut self, level: Option<(f64, f64)>) {
        self.level = level;
    }
    pub fn set_prefix(&mut self, prefix: Option<FieldPrefix>) {
        self.prefix = prefix;
    }
    pub fn set_unit(&mut self, unit: Option<SharedString>) {
        self.unit = unit;
    }
    pub fn set_fill(&mut self, fill: bool) {
        self.fill = fill;
    }
    pub fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
    }
    pub fn set_segment(&mut self, segment: bool) {
        self.segment = segment;
    }
    pub fn set_slim(&mut self, slim: bool) {
        self.slim = slim;
    }
    pub fn set_inline_name(&mut self, inline_name: bool) {
        self.inline_name = inline_name;
    }
    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
    }
    pub fn set_password(&mut self, password: bool) {
        self.password = password;
    }
    pub fn set_error(&mut self, error: bool) {
        self.error = error;
    }
    pub fn has_stepper(&self) -> bool {
        self.stepper
    }
    pub fn set_stepper(&mut self, stepper: bool) {
        self.stepper = stepper;
    }
    pub fn set_escape_cancels(&mut self, escape_cancels: bool) {
        self.escape_cancels = escape_cancels;
    }

    fn enabled(&self) -> bool {
        !self.disabled && self.build.is_none()
    }
    fn multiline(&self) -> bool {
        matches!(
            self.kind,
            TextKind::Composer | TextKind::Multiline | TextKind::Canvas
        )
    }
    pub fn value(&self) -> &str {
        &self.value
    }
    pub fn editing_text(&self) -> String {
        self.editor.text.clone()
    }
    pub fn composing(&self) -> bool {
        self.editor.marked.is_some()
    }
    pub fn has_keyboard(&self) -> bool {
        self.editing
    }
    pub fn is_editing(&self) -> bool {
        self.editing || self.request_focus == Some(true)
    }

    /// Takes the keyboard. As on the Mac, a one-line field selects its whole
    /// value, so typing replaces it; asked again while it has the keyboard, it
    /// leaves the selection alone.
    pub fn begin_editing(&mut self, cx: &mut Context<Self>) {
        if !self.is_editing() && !self.multiline() {
            self.editor.select(selection(0..self.editor.text.len()));
        }
        self.take_keyboard(cx);
    }

    fn take_keyboard(&mut self, cx: &mut Context<Self>) {
        if self.enabled() {
            self.request_focus = Some(true);
            self.reveal = true;
            cx.notify();
        }
    }

    pub fn begin_editing_selecting_all(&mut self, cx: &mut Context<Self>) {
        self.begin_editing_selecting_to(usize::MAX, cx);
    }

    pub fn begin_editing_selecting_to(&mut self, end: usize, cx: &mut Context<Self>) {
        self.editor
            .select(selection(bytes(&self.editor.text, 0..end)));
        self.take_keyboard(cx);
    }

    pub fn blur(&mut self, cx: &mut Context<Self>) {
        self.request_focus = Some(false);
        self.finish(false, cx);
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.editing || !self.enabled() {
            return;
        }
        self.editing = true;
        if self.host_navigation.get() {
            cx.emit(TextEvent::Key("focus"));
        }
        let field = cx.weak_entity();
        let focus = self.focus.clone();
        // An empty local undo stack still owns the shortcut. Intercept it
        // before GPUI resolves global actions, for this focus only.
        self.shortcuts = Some(cx.intercept_keystrokes(move |event, window, cx| {
            let key = &event.keystroke;
            if focus.is_focused(window)
                && key.modifiers.control
                && !key.modifiers.alt
                && matches!(key.key.as_str(), "z" | "y")
            {
                cx.stop_propagation();
                window.prevent_default();
                let _ = field.update(cx, |field, cx| {
                    if field.editor.history(key.key == "y" || key.modifiers.shift) {
                        field.changed(cx);
                    }
                });
            }
        }));
        self.moved(cx);
    }

    fn finish(&mut self, cancel: bool, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.editing) {
            return;
        }
        self.blink = None;
        self.shortcuts = None;
        self.drag = None;
        self.editor.unmark();
        if self.kind == TextKind::Canvas {
            cx.emit(TextEvent::Blurred);
        } else {
            let read = if self.kind.number() && !cancel {
                self.reader
                    .borrow()
                    .as_ref()
                    .and_then(|reader| reader(&self.editor.text, &self.value))
            } else {
                None
            };
            // A form may own the grammar as well as the precision (timecode).
            let form_value = self.kind == TextKind::FormNumber && read.is_some();
            let value = read.unwrap_or_else(|| self.editing_text());
            if cancel
                || (self.kind.number()
                    && !form_value
                    && !value.trim().parse::<f64>().is_ok_and(f64::is_finite))
            {
                self.editor = Editor::new(&self.value);
                cx.emit(TextEvent::Cancelled);
            } else {
                self.value = value.clone();
                if self.editor.text != value || self.password {
                    self.editor = Editor::new(&value);
                }
                cx.emit(TextEvent::Committed(value));
            }
        }
        cx.notify();
    }

    fn moved(&mut self, cx: &mut Context<Self>) {
        self.reveal = true;
        self.vertical_x = None;
        self.caret_visible = true;
        self.blink = None;
        if self.editing && self.editor.selection.is_empty() {
            self.blink = Some(cx.spawn(async move |field, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(540))
                        .await;
                    if field
                        .update(cx, |f, cx| {
                            f.caret_visible = !f.caret_visible;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
        if self.kind == TextKind::Canvas {
            let r = utf16(&self.editor.text, self.editor.selection.byte_range());
            cx.emit(TextEvent::Selection {
                start: r.start,
                end: r.end,
            });
        }
        #[cfg(target_os = "linux")]
        if !self.password && !self.editor.selection.is_empty() && self.editor.marked.is_none() {
            cx.write_to_primary(ClipboardItem::new_string(self.editor.selected().into()));
        }
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.editor.marked.is_none() {
            if self.kind == TextKind::Composer {
                self.value = self.editing_text();
            }
            cx.emit(TextEvent::Changed(self.editing_text()));
        }
        self.moved(cx);
    }

    pub fn replace_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.value = value.into();
        self.editor = Editor::new(value);
        self.moved(cx);
    }
    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        if value.is_empty()
            && self.submitted.as_ref() == Some(&self.editor.text)
            && self.editor.marked.is_none()
        {
            self.submitted = None;
            self.replace_text("", cx);
        } else if !self.is_editing() && self.value != value {
            self.replace_text(value, cx);
        }
    }
    pub fn set_value_from_host(&mut self, value: &str, revision: u64, cx: &mut Context<Self>) {
        if self.host_set(revision) {
            self.host_value = revision;
            if self.editor.text != value {
                self.replace_text(value, cx);
            }
        } else {
            self.set_value(value, cx);
        }
    }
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
            self.editor
                .select(selection(bytes(&self.editor.text, caret..caret)));
            self.moved(cx);
        }
    }
    /// Send and Return sample the same editor. Marked input belongs to
    /// the input method until the person commits it.
    pub fn composer_submission(&mut self) -> Option<String> {
        if self.editor.marked.is_some() {
            return None;
        }
        let text = self.editing_text();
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
                && self.editor.marked.is_none()
                && self.editor.text == sending
            {
                self.composer_optimistic = true;
                self.replace_text(value, cx);
            }
            return;
        }
        if std::mem::take(&mut self.composer_optimistic) {
            self.submitted = None;
            if self.editor.marked.is_none() {
                let editing = self.editing_text();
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
        if !self.is_editing() {
            if self.value != value {
                self.editor = Editor::new(value);
                self.value = value.into();
                cx.notify();
            }
            self.submitted = None;
            return;
        }
        if !previous.is_some_and(|previous| previous < epoch) {
            return;
        }
        let editing = self.editing_text();
        let Some(sent) = self.submitted.take() else {
            if editing.is_empty() && !value.is_empty() && self.editor.marked.is_none() {
                self.replace_text(value, cx);
            }
            return;
        };
        if editing == sent && self.editor.marked.is_none() {
            self.replace_text(value, cx);
        } else if self.editor.marked.is_none() {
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
}

#[cfg(test)]
mod tests {
    use super::{TextField, TextKind};
    use gpui::TestAppContext;

    /// What typing leaves in a field of `kind` that took the keyboard.
    fn typed(kind: TextKind, asked_again: bool, cx: &mut TestAppContext) -> String {
        let (field, cx) = cx.add_window_view(|window, cx| {
            let tokens = pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default());
            TextField::new(kind, "Position", "-2", tokens, window, cx)
        });
        field.update(cx, |field, cx| field.begin_editing(cx));
        cx.run_until_parked();
        cx.simulate_input("1");
        if asked_again {
            field.update(cx, |field, cx| field.begin_editing(cx));
            cx.run_until_parked();
        }
        cx.simulate_input("5");
        field.read_with(cx, |field, _| field.editing_text())
    }

    #[gpui::test]
    fn typing_replaces_the_value_of_a_field_that_takes_the_keyboard(cx: &mut TestAppContext) {
        for kind in [TextKind::DenseNumber, TextKind::DenseText] {
            assert_eq!(typed(kind, false, cx), "15");
            assert_eq!(typed(kind, true, cx), "15");
        }
        assert_eq!(typed(TextKind::Multiline, false, cx), "-215");
    }
}
