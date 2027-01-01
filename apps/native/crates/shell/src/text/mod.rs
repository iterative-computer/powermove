//! Text controls shared by panels, forms and the composer.
use gpui::{prelude::*, *};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::{TextField, available};

#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::{TextField, available};

pub use gpui::text_entry::{NumberReader, TextEvent, TextKind};

pub(crate) const COMPOSER_TEXT_ORIGIN: (f32, f32) = (7., 7.);
/// Figures of one width: a value keeps its place as it is dragged or typed in.
pub fn figures() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}
/// The room between a value and its unit: a hairline (`34 px`), none for a
/// sign that belongs to the number (`3:1`, `100%`, `45°`).
pub fn unit_gap(unit: &str, hair: f32) -> f32 {
    if unit.starts_with([':', '%', '°', '×']) {
        0.
    } else {
        hair
    }
}
/// A value and its unit as one line of text (`34 px`, `3:1`).
pub fn with_unit(text: &str, unit: &str) -> String {
    if unit_gap(unit, 1.) == 0. {
        format!("{text}{unit}")
    } else {
        format!("{text} {unit}")
    }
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
        if slim {
            (t.metrics.field * 2. / 3.).round()
        } else {
            t.metrics.field
        }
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
                if t.aqua() {
                    t.colors.faint
                } else {
                    t.colors.muted
                },
                window,
            )),
        }
    }
}
impl TextField {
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
            self.composer_caret(caret, cx);
        }
    }
    /// Send and Return sample the same editor. Marked input belongs to
    /// the input method until the person commits it.
    pub fn composer_submission(&mut self) -> Option<String> {
        if self.composing() {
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
                && !self.composing()
                && self.editing_text() == sending
            {
                self.composer_optimistic = true;
                self.replace_text(value, cx);
            }
            return;
        }
        if std::mem::take(&mut self.composer_optimistic) {
            self.submitted = None;
            if !self.composing() {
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
                self.set_editor_value(value);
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
            if editing.is_empty() && !value.is_empty() && !self.composing() {
                self.replace_text(value, cx);
            }
            return;
        };
        if editing == sent && !self.composing() {
            self.replace_text(value, cx);
        } else if !self.composing() {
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
