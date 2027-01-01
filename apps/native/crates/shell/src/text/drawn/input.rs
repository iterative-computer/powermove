use super::*;

impl TextField {
    pub(super) fn insert(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        preview: bool,
        cursor: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled() {
            return;
        }
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        if !self.multiline() {
            text = text.replace(['\n', '\t', '\u{2028}', '\u{2029}'], " ");
        }
        self.editor.insert(range, &text, preview, cursor);
        self.changed(cx);
    }

    fn copy(&self, cx: &mut App) {
        if !self.password && !self.editor.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.editor.selected().into()));
        }
    }

    pub(super) fn step(&mut self, up: bool, shift: bool, cx: &mut Context<Self>) {
        let key = match (up, shift) {
            (true, false) => "up",
            (true, true) => "shiftUp",
            (false, false) => "down",
            (false, true) => "shiftDown",
        };
        cx.emit(TextEvent::Key(key));
        // Panel and form hosts supply their own scale, precision and limits.
        if self.kind.number()
            && !self.host_navigation.get()
            && self.reader.borrow().is_none()
            && let Ok(n) = self.editor.text.trim().parse::<f64>()
        {
            let delta = if shift { 10. } else { 1. };
            self.number(n + if up { delta } else { -delta }, false, cx);
        }
    }

    pub(super) fn number(
        &mut self,
        mut value: f64,
        continuing_drag: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((min, max)) = self.level.filter(|(min, max)| min < max) {
            value = value.clamp(min, max);
        }
        let text = value.to_string();
        if !value.is_finite() || self.editor.text == text || self.composing() {
            return false;
        }
        self.editor.set_number(text, continuing_drag);
        self.changed(cx);
        true
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let m = event.keystroke.modifiers;
        let ctrl = m.control && !m.alt;
        let shift = m.shift;
        let composer = self.kind == TextKind::Composer;
        let host = self.host_navigation.get();
        if self.editor.marked.is_some() {
            // Composition owns navigation, Return and Escape. The platform
            // delivers ordinary characters through the input handler.
            if event.keystroke.key_char.is_none() {
                cx.stop_propagation();
            }
            return;
        }
        if self.kind == TextKind::Canvas && m.control {
            let command = match (key, shift, m.alt) {
                ("enter", _, _) => Some("commit"),
                ("b", false, false) => Some("bold"),
                ("i", false, false) => Some("italic"),
                ("." | ">", true, false) => Some("larger"),
                ("," | "<", true, false) => Some("smaller"),
                ("." | ">", true, true) => Some("larger10"),
                ("," | "<", true, true) => Some("smaller10"),
                ("l", false, true) => Some("alignLeft"),
                ("t", false, true) => Some("alignCenter"),
                ("r", false, true) => Some("alignRight"),
                _ => None,
            };
            if let Some(command) = command {
                cx.emit(TextEvent::Key(command));
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
        }
        match key {
            "a" if ctrl => {
                self.editor.select(selection(0..self.editor.text.len()));
                self.moved(cx);
            }
            "c" | "x" if ctrl => {
                self.copy(cx);
                if key == "x" && !self.password && !self.editor.selection.is_empty() {
                    self.insert(None, "", false, None, cx);
                }
            }
            "v" if ctrl => {
                if !self.paste_handler.as_ref().is_some_and(|f| f())
                    && let Some(text) = cx.read_from_clipboard().and_then(|i| i.text())
                {
                    self.insert(None, &text, false, None, cx);
                }
            }
            "up" | "down" if self.kind.number() || self.kind == TextKind::Canvas => {
                self.step(key == "up", shift, cx)
            }
            "up" | "backspace" if composer && self.editor.text.is_empty() => {
                if !event.is_held {
                    cx.emit(TextEvent::Key(if key == "up" { "up" } else { "backspace" }));
                }
            }
            "backspace" | "delete" => {
                self.editor.delete(key == "backspace", ctrl);
                self.changed(cx);
            }
            "left" | "right" | "up" | "down" | "home" | "end" => {
                use TextBoundary::*;
                use TextDirection::*;
                let direction = match key {
                    "left" => Left,
                    "right" => Right,
                    "up" => Up,
                    "down" => Down,
                    "home" => Start,
                    _ => End,
                };
                let boundary = match direction {
                    Left | Right => {
                        if ctrl {
                            Word
                        } else {
                            Cluster
                        }
                    }
                    Up | Down => VisualLine,
                    Start | End => {
                        if ctrl {
                            Document
                        } else {
                            VisualLine
                        }
                    }
                };
                if ctrl && matches!(direction, Up | Down) {
                    let at = self.editor.selection.caret.index;
                    let text = &self.editor.text;
                    let index = if direction == Up {
                        text[..at]
                            .trim_end_matches('\n')
                            .rfind('\n')
                            .map_or(0, |i| i + 1)
                    } else {
                        text[at..].find('\n').map_or(text.len(), |i| at + i + 1)
                    };
                    let caret = CaretPosition::attached_to_next_cluster(index);
                    self.editor.select(if shift {
                        self.editor.selection.with_caret(caret)
                    } else {
                        caret.into()
                    });
                    self.moved(cx);
                } else {
                    self.navigate(direction.with_boundary(boundary), shift, window, cx);
                }
            }
            "enter" if host || (composer && !shift && !m.alt) => {
                if !event.is_held {
                    let text = self.editing_text();
                    if composer {
                        self.submitted = Some(text.clone());
                    }
                    cx.emit(TextEvent::Submitted(text));
                }
            }
            "enter" if self.multiline() => self.insert(None, "\n", false, None, cx),
            "escape" if host || composer => cx.emit(TextEvent::Key("escape")),
            "escape" if self.kind == TextKind::Canvas => cx.emit(TextEvent::Key("commit")),
            "enter" | "escape" => {
                self.finish(
                    key == "escape"
                        && (self.escape_cancels
                            || matches!(self.kind, TextKind::DenseText | TextKind::DenseNumber)),
                    cx,
                );
                window.blur(cx);
            }
            "tab" if self.kind == TextKind::Canvas => {}
            "tab" if self.code.is_some() && !host => self.insert(None, "\t", false, None, cx),
            "tab" if host || self.multiline() => {
                cx.emit(TextEvent::Key(if shift { "backtab" } else { "tab" }))
            }
            "tab" => {
                if shift {
                    window.focus_prev(cx)
                } else {
                    window.focus_next(cx)
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.password {
            return None;
        }
        let text = &self.editor.text;
        let r = bytes(text, range);
        *adjusted = Some(utf16(text, r.clone()));
        Some(text[r].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let s = self.editor.selection;
        self.enabled().then(|| UTF16Selection {
            range: utf16(&self.editor.text, s.byte_range()),
            reversed: s.caret.index < s.anchor.index,
        })
    }

    fn set_selected_text_range(&mut self, r: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.select(selection(bytes(&self.editor.text, r)));
        self.moved(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.editor.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.editor
            .marked
            .clone()
            .map(|r| utf16(&self.editor.text, r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.editor.marked.is_some() {
            self.editor.unmark();
            self.changed(cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, text, false, None, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        cursor: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert(r, text, true, cursor, cx);
    }

    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        _: Bounds<Pixels>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(rect) = &self.canvas_rect {
            return rect.get();
        }
        self.refresh_layout(window);
        let r = bytes(&self.editor.text, r);
        Some(self.layout.as_ref()?.bounds(r, self.editor.selection.caret))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf8_to_utf16_offset(
            &self.editor.text,
            self.layout.as_ref()?.hit(p).index,
        ))
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.enabled()
    }
}
