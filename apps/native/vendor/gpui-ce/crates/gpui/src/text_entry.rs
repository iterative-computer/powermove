//! Powermove P-TEXT: the words a host and its text fields share, whoever draws
//! the field (AppKit on the Mac, the app itself on Linux).

use std::rc::Rc;

/// What a text field is for; it decides its look and its keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// A single line at normal size.
    Primary,
    /// Several lines; Return starts a new one.
    Multiline,
    /// Text in a dense inspector row.
    DenseText,
    /// A number in a dense inspector row.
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
    /// A field inside a dense inspector row.
    pub fn dense(self) -> bool {
        matches!(self, Self::DenseText | Self::DenseNumber)
    }
    /// A field that holds a number.
    pub fn number(self) -> bool {
        matches!(self, Self::DenseNumber | Self::FormNumber)
    }
    /// A field of a form.
    pub fn form(self) -> bool {
        matches!(self, Self::Form | Self::FormNumber)
    }
}

/// What a text field tells its host.
#[derive(Clone, Debug, PartialEq)]
pub enum TextEvent {
    /// The text changed while typing.
    Changed(String),
    /// The edit ended and is to be kept.
    Committed(String),
    /// The edit ended and is to be dropped.
    Cancelled,
    /// Canvas only: the selected UTF-16 range changed.
    Selection {
        /// Where it starts.
        start: usize,
        /// Where it ends.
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

/// See `NativeTextSlot::set_number_reader`.
pub type NumberReader = Rc<dyn Fn(&str, &str) -> Option<String>>;
