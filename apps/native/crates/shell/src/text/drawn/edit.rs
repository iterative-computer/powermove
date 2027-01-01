//! The buffer uses UTF-8 byte indices. Only input methods and hosts use UTF-16.
use gpui::{
    CaretAffinity, CaretPosition, CaretSelection, utf8_to_utf16_offset, utf16_to_utf8_offset,
};
use std::{collections::VecDeque, ops::Range};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Default)]
struct Snapshot {
    text: String,
    selection: CaretSelection,
}

#[derive(Default)]
pub(super) struct Editor {
    pub text: String,
    pub selection: CaretSelection,
    pub marked: Option<Range<usize>>,
    before_mark: Option<Snapshot>,
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    typing_at: Option<usize>,
}

pub(super) fn selection(range: Range<usize>) -> CaretSelection {
    CaretSelection::from(range.start).with_caret(CaretPosition::attached_to_next_cluster(range.end))
}

pub(super) fn utf16(text: &str, range: Range<usize>) -> Range<usize> {
    utf8_to_utf16_offset(text, range.start)..utf8_to_utf16_offset(text, range.end)
}

pub(super) fn bytes(text: &str, range: Range<usize>) -> Range<usize> {
    let start = utf16_to_utf8_offset(text, range.start);
    start..utf16_to_utf8_offset(text, range.end).max(start)
}

impl Editor {
    pub fn new(value: &str) -> Self {
        Self {
            text: value.into(),
            selection: value.len().into(),
            ..Self::default()
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selection: self.selection,
        }
    }

    fn restore(&mut self, state: Snapshot) {
        self.text = state.text;
        self.selection = state.selection;
        self.marked = None;
        self.before_mark = None;
        self.typing_at = None;
    }

    pub fn select(&mut self, selection: CaretSelection) {
        self.selection = selection;
        self.typing_at = None;
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection.byte_range()]
    }

    fn record(&mut self, state: Snapshot) {
        self.redo.clear();
        if self.undo.len() == 100 {
            self.undo.pop_front();
        }
        self.undo.push_back(state);
    }

    pub fn history(&mut self, redo: bool) -> bool {
        if let Some(before) = self.before_mark.take() {
            self.restore(before);
        } else if redo {
            let Some(next) = self.redo.pop() else {
                return false;
            };
            self.undo.push_back(self.snapshot());
            self.restore(next);
        } else {
            let Some(previous) = self.undo.pop_back() else {
                return false;
            };
            self.redo.push(self.snapshot());
            self.restore(previous);
        }
        true
    }

    /// A sequence of previews, even if the last preview is identical to the
    /// committed text, makes one undo step. Clearing a preview cancels it.
    pub fn insert(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        preview: bool,
        cursor: Option<Range<usize>>,
    ) {
        let replace = range
            .map(|r| bytes(&self.text, r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.byte_range());
        if text.is_empty()
            && self.marked.as_ref() == Some(&replace)
            && let Some(before) = self.before_mark.take()
        {
            self.restore(before);
            return;
        }
        if text.is_empty() && (preview || replace.is_empty()) {
            return;
        }
        let typing = !preview
            && self.marked.is_none()
            && replace.is_empty()
            && !text.contains(char::is_whitespace)
            && text.graphemes(true).count() == 1;
        if preview {
            if self.before_mark.is_none() {
                self.before_mark = Some(self.snapshot());
            }
        } else if !typing || self.typing_at != Some(replace.start) {
            let before = self.before_mark.take().unwrap_or_else(|| self.snapshot());
            self.record(before);
        }
        let start = replace.start;
        let end = start + text.len();
        self.text.replace_range(replace, text);
        self.marked = preview.then_some(start..end);
        self.typing_at = typing.then_some(end);
        self.selection = if let Some(cursor) = cursor {
            let relative = bytes(text, cursor);
            selection(start + relative.start..start + relative.end)
        } else {
            CaretPosition {
                index: end,
                affinity: CaretAffinity::for_inserted_text(text),
            }
            .into()
        };
    }

    /// One undo step for the entire drag, regardless of how many frames it took.
    pub fn set_number(&mut self, text: String, continuing_drag: bool) {
        if !continuing_drag {
            self.record(self.snapshot());
        }
        self.text = text;
        self.select(self.text.len().into());
    }

    pub fn unmark(&mut self) {
        self.marked = None;
        if let Some(before) = self.before_mark.take() {
            self.record(before);
        }
    }

    pub fn delete(&mut self, backward: bool, word: bool) {
        let mut range = self.selection.byte_range();
        if range.is_empty() {
            let left = &self.text[..range.start];
            let right = &self.text[range.end..];
            if backward {
                range.start = if word {
                    left.unicode_word_indices().next_back().map(|(i, _)| i)
                } else {
                    left.grapheme_indices(true).next_back().map(|(i, _)| i)
                }
                .unwrap_or(0);
            } else {
                range.end += if word {
                    right
                        .unicode_word_indices()
                        .next()
                        .map(|(i, s)| i + s.len())
                } else {
                    right.graphemes(true).next().map(str::len)
                }
                .unwrap_or(right.len());
            }
        }
        if !range.is_empty() {
            self.insert(Some(utf16(&self.text, range)), "", false, None);
        }
    }
}

/// Each bullet stands for one grapheme. Layout indices must never index the
/// clear text directly, even when the number of bytes happens to match.
#[derive(Default)]
pub(super) struct Mask(Vec<usize>);

impl Mask {
    pub fn new(text: &str) -> Self {
        Self(
            text.grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect(),
        )
    }
    pub fn display(&self) -> String {
        "•".repeat(self.0.len().saturating_sub(1))
    }
    pub fn map(&self, mut caret: CaretPosition, to_screen: bool) -> CaretPosition {
        if !self.0.is_empty() {
            caret.index = if to_screen {
                self.0.partition_point(|&i| i < caret.index) * '•'.len_utf8()
            } else {
                self.0[(caret.index / '•'.len_utf8()).min(self.0.len() - 1)]
            };
        }
        caret
    }
    pub fn map_selection(&self, s: CaretSelection, to_screen: bool) -> CaretSelection {
        CaretSelection {
            anchor: self.map(s.anchor, to_screen),
            caret: self.map(s.caret, to_screen),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_preedit_with_no_mark_leaves_the_selection_alone() {
        let mut e = Editor::new("selected");
        e.select(selection(0..8));
        e.insert(None, "", true, None);
        assert_eq!(e.selected(), "selected");
    }

    #[test]
    fn backspace_and_forward_delete_take_one_grapheme() {
        let mut e = Editor::new("a👩🏽‍💻e\u{301}🇰🇷");
        e.delete(true, false);
        e.delete(true, false);
        assert_eq!(e.text, "a👩🏽‍💻");
        e.select(1.into());
        e.delete(false, false);
        assert_eq!(e.text, "a");
        e.history(false);
        assert_eq!(e.text, "a👩🏽‍💻");
    }

    #[test]
    fn input_method_ranges_are_relative_to_the_preview() {
        let mut e = Editor::new("🌊abc");
        e.select(selection(4..7));
        e.insert(None, "に", true, None);
        e.insert(None, "日本語", true, Some(1..2));
        assert_eq!(e.selected(), "本");
        assert_eq!(utf16(&e.text, e.marked.clone().unwrap()), 2..5);
        e.insert(None, "日本語", false, None);
        assert_eq!(e.text, "🌊日本語");
        e.history(false);
        assert_eq!(e.selected(), "abc");
        e.history(true);
        assert_eq!(e.text, "🌊日本語");
    }

    #[test]
    fn cancelled_preedit_keeps_selection_and_redo() {
        let mut e = Editor::new("draft");
        e.insert(None, "!", false, None);
        e.history(false);
        e.select(selection(0..5));
        e.insert(None, "ㅎ", true, None);
        e.insert(None, "하", true, None);
        e.insert(Some(0..1), "", false, None);
        assert_eq!(e.selected(), "draft");
        e.history(true);
        assert_eq!(e.text, "draft!");
    }

    #[test]
    fn unmark_accepts_the_whole_preview_once() {
        let mut e = Editor::new("a🌊b");
        e.insert(Some(1..3), "ㅎ", true, None);
        e.insert(None, "한", true, None);
        e.unmark();
        assert_eq!(e.text, "a한b");
        assert!(e.marked.is_none());
        assert!(e.history(false));
        assert_eq!(e.text, "a🌊b");
        assert!(!e.history(false));
        assert!(e.history(true));
        assert_eq!(e.text, "a한b");
        assert!(!e.history(true));
    }

    #[test]
    fn utf16_ranges_clamp_to_scalar_and_document_boundaries() {
        let text = "ab🌊한";
        assert_eq!(&text[bytes(text, 3..usize::MAX)], "한");
        assert_eq!(bytes(text, 5..usize::MAX), text.len()..text.len());
        assert_eq!(utf16(text, 2..6), 2..4);
    }

    #[test]
    fn typing_coalesces_but_movement_and_new_edits_break_history() {
        let mut e = Editor::default();
        for c in ["a", "b", "c"] {
            e.insert(None, c, false, None);
        }
        e.select(1.into());
        e.insert(None, "X", false, None);
        e.history(false);
        assert_eq!(e.text, "abc");
        e.history(false);
        assert_eq!(e.text, "");
        e.insert(None, "y", false, None);
        e.history(true);
        assert_eq!(e.text, "y");
    }

    #[test]
    fn scrubbing_is_one_edit_and_stepping_is_another() {
        let mut e = Editor::new("42");
        e.set_number("43".into(), false);
        e.set_number("44".into(), true);
        e.set_number("45".into(), false);
        assert!(e.history(false));
        assert_eq!(e.text, "44");
        assert!(e.history(false));
        assert_eq!(e.text, "42");
        assert!(!e.history(false));
        assert!(e.history(true));
        assert_eq!(e.text, "44");
    }

    #[test]
    fn word_deletion_and_password_indices_follow_the_source() {
        let mut e = Editor::new("שלום world");
        e.delete(true, true);
        assert_eq!(e.text, "שלום ");
        let mask = Mask::new("🇯🇵e\u{301}!");
        assert_eq!(mask.display(), "•••");
        let s = selection(8..11);
        let screen = mask.map_selection(s, true);
        assert_eq!(screen.byte_range(), 3..6);
        assert_eq!(mask.map_selection(screen, false), s);
    }
}
