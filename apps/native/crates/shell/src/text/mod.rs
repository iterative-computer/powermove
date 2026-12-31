//! Text controls shared by panels, forms and the composer.
use gpui::{prelude::*, *};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use gpui_macos::native_text::{NumberReader, TextEvent, TextKind};
#[cfg(target_os = "macos")]
pub use mac::{TextField, available};

#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::{TextField, available};

#[cfg(not(target_os = "macos"))]
mod events {
    use std::rc::Rc;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextKind {
        Primary,
        Multiline,
        DenseText,
        DenseNumber,
        /// A form's text field (Settings): AppKit's own bordered, rounded field,
        /// shown at all times, as System Settings has it.
        Form,
        /// A form's number field: as `Form`, the value right-aligned in tabular
        /// digits; it may carry a stepper (`NativeTextSlot::set_stepper`).
        FormNumber,
        /// On-canvas text: an invisible `NSTextView` owns typing, IME, dictation,
        /// emoji and spelling while the host draws the text, caret and selection
        /// from its own layout. Clicks pass through to the host; blurring reports
        /// `Blurred` instead of committing, so the host decides.
        Canvas,
        /// A message composer: a multiline text view where Return submits and
        /// Shift- or Option-Return starts a new line (IME, spelling, dictation
        /// and emoji are AppKit's own).
        Composer,
    }
    impl TextKind {
        pub fn number(self) -> bool {
            matches!(self, Self::DenseNumber | Self::FormNumber)
        }
    }
    #[derive(Clone, Debug, PartialEq)]
    pub enum TextEvent {
        Changed(String),
        Committed(String),
        Cancelled,
        /// Canvas only: the selected UTF-16 range changed.
        Selection {
            start: usize,
            end: usize,
        },
        /// Canvas only: an editing chord the host handles (`commit`, `bold`,
        /// `italic`, `larger`, `smaller`, `larger10`, `smaller10`, `alignLeft`,
        /// `alignCenter`, `alignRight`, `up`, `down`, `shiftUp`, `shiftDown`).
        /// A plain multiline field sends `tab` / `backtab`: focus moves on.
        /// A composer sends `escape`.
        Key(&'static str),
        /// Canvas only: the editor lost first responder.
        Blurred,
        /// Return in a composer, with the text as typed.
        Submitted(String),
    }
    pub type NumberReader = Rc<dyn Fn(&str, &str) -> Option<String>>;
}
#[cfg(not(target_os = "macos"))]
pub use events::*;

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
