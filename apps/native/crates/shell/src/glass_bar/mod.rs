//! A floating glass pill of quiet actions over a panel, in the toolbar's own
//! material and grammar: the system's Liquid Glass capsule at the toolbar
//! pill's height, a label in the label ink and the toolbar's buttons (its
//! bezel only under the pointer, its symbols at its size, titles in its
//! type). A surface raises one while something waits
//! on the person (the timeline's change bar, and the card under an opened
//! cut, which adds a quieter second line). Text longer than its room fades
//! out at its end. A status capsule (the agent's turn) leads its label with a
//! spinner or a symbol, may take a tone, and grows into a card with its
//! buttons under its two lines when something needs the person. The system
//! draws, tracks and focuses it; GPUI only places it (`NativeControlSlot`).
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

/// Room round the capsule inside the slot, so the system's glass edge and
/// shadow are never clipped by the slot's wrapper.
pub const MARGIN: f64 = 10.;

/// One button: an SF Symbol (or vendored glyph) with its name, or a title.
pub enum Item<'a> {
    Symbol(&'a str, &'a str),
    Text(&'a str),
    /// A title led by its symbol.
    Titled(&'a str, &'a str),
}

/// What leads a status capsule's label.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Lead {
    #[default]
    None,
    /// The system's small spinner: work is under way.
    Spinner,
    /// An SF Symbol, in the label's tone.
    Symbol(String),
    /// The pictures of the people it is about, one over the other.
    Faces(Vec<crate::avatar::Avatar>),
}
