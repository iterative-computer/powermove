//! The board's look: the canvas, selection and guides, notes, frames,
//! arrows and sketches. Values from the design brief (Quiet MD's selection
//! geometry, Writer's restraint by alpha, Pele's edges). The UI's roles,
//! the accent and the type steps, come from the app's design tokens
//! ([`Ui`]); what people author keeps its own colours. Sizes marked
//! screen stay the same at any zoom; scene sizes zoom.
use gpui::{FontWeight, Hsla, Rgba, rgb, rgba};
use std::cell::Cell;

/// The canvas under everything (the editor's ground, a shade deeper).
pub const CANVAS: u32 = 0x0b0b0c;

/// The UI's roles in the app's design tokens (`pm-design`): the accent
/// (selection, handles, the open pin, the send button) and the type steps
/// of the board's labels and comments.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ui {
    pub accent: u32,
    /// Frame titles, comment authors and times, the Resolve button.
    pub label: f32,
    /// A pin's initial.
    pub minimum: f32,
    /// Comment messages, the comment field and the empty board's hint.
    pub reading: f32,
    /// Running text's line height, as a multiple of its size.
    pub reading_leading: f32,
    pub regular: FontWeight,
    /// The emphasis weight: titles, authors, buttons.
    pub medium: FontWeight,
    pub radius: pm_design::Radii,
    pub space: pm_design::Space,
}

impl Ui {
    pub fn of(tokens: &pm_design::Tokens) -> Ui {
        let t = &tokens.typography;
        Ui {
            accent: tokens.colors.accent,
            label: t.label,
            minimum: t.minimum,
            reading: t.reading,
            reading_leading: t.reading_leading,
            regular: FontWeight(t.regular_weight),
            medium: FontWeight(t.medium_weight),
            radius: tokens.radius,
            space: tokens.space,
        }
    }
}

thread_local! {
    static UI: Cell<Option<Ui>> = const { Cell::new(None) };
}

/// Paints the board's UI in `tokens` from now on (the canvas sets them
/// as it is made and whenever the app's tokens change).
pub fn set_tokens(tokens: &pm_design::Tokens) {
    UI.set(Some(Ui::of(tokens)));
}

/// The UI's roles now: the canvas's tokens, or the dark appearance's
/// before it has set any.
pub fn ui() -> Ui {
    UI.get().unwrap_or_else(|| {
        let ui = Ui::of(&pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()));
        UI.set(Some(ui));
        ui
    })
}

/// Selection outline, screen points.
pub const SELECTION_WIDTH: f32 = 1.;
/// How far outside a text, note or shape its outline stands (screen).
pub const SELECTION_PAD: f32 = 4.;
/// Corner handles, screen points.
pub const HANDLE: f32 = 8.;
pub const HANDLE_RADIUS: f32 = 2.;
/// Side handles show only on a box at least this long on screen.
pub const SIDE_HANDLES_FROM: f32 = 40.;
/// The pointer grabs an edge this close to it (screen).
pub const EDGE_REACH: f32 = 4.;
/// Hover outline: the accent at this alpha, gone over 120 ms.
pub const HOVER_ALPHA: f32 = 0.45;
pub const HOVER_FADE_MS: f32 = 120.;
/// The marquee's fill alpha (Quiet MD's 4 % disappears on near-black).
pub const MARQUEE_FILL: f32 = 0.06;
/// Snap guides: pink, never the selection's orange.
pub const GUIDE: u32 = 0xff4fa3;
/// The pointer snaps within this many screen points.
pub const SNAP: f64 = 6.;

/// Frames: a whisper of fill and edge, scene radius.
pub const FRAME_FILL: f32 = 0.03;
pub const FRAME_EDGE: f32 = 0.08;
pub const FRAME_RADIUS: f64 = 12.;
/// A frame's title: screen-constant, above its top-left corner, in the
/// tokens' label size ([`Ui::label`]).
pub const FRAME_TITLE_GAP: f32 = 6.;
pub const FRAME_TITLE_ALPHA: f32 = 0.54;
/// A frame narrower than this on screen shows no title.
pub const FRAME_TITLE_FROM: f32 = 48.;

/// Arrows: scene width, white at this alpha; the head is a filled triangle.
pub const ARROW_WIDTH: f64 = 2.;
pub const ARROW_ALPHA: f32 = 0.55;
pub const ARROW_HEAD: f64 = 4.;
pub const ARROW_HEAD_SPREAD: f64 = 0.42;
/// The straight run into a head, scene units.
pub const ARROW_LEAD: f64 = 6.;
/// An arrow end's attach points show as dots this size (screen).
pub const MAGNET: f32 = 6.;

/// Sketch strokes: scene width, white at this alpha.
pub const SKETCH_WIDTH: f64 = 2.;
pub const SKETCH_ALPHA: f32 = 0.9;

/// A new text element's width (scene); its height follows its text.
pub const TEXT_WIDTH: f64 = 320.;
/// Text sizes a text element offers (scene).
pub const TEXT_SIZES: [f64; 4] = [12., 16., 24., 40.];
/// Below this many screen points text shows as grey bars.
pub const GREEK_BELOW: f32 = 4.;
/// Line height, as a multiple of the type size.
pub const TEXT_LEADING: f32 = 1.3;

/// A note's text (scene) and its inset from the paper's edge.
pub const NOTE_TEXT: f64 = 18.;
pub const NOTE_PAD: f64 = 16.;

/// Shapes: a quiet fill and edge, the stroke (scene) and the text inside.
pub const SHAPE_FILL: f32 = 0.06;
pub const SHAPE_EDGE: f32 = 0.55;
pub const SHAPE_STROKE: f64 = 2.;
pub const SHAPE_TEXT: f64 = 16.;

/// A file or page card's corner, and the room inside its edge (scene).
pub const CARD_RADIUS: f64 = 12.;
pub const CARD_PAD: f64 = 16.;

/// A clip's play mark: its disc (screen), the inset from the tile's corner,
/// and the narrowest tile that carries one (and plays inline); the gap to
/// the speaker beside it.
pub const BADGE: f32 = 26.;
pub const BADGE_INSET: f32 = 10.;
pub const BADGE_FROM: f32 = 120.;
pub const BADGE_GAP: f32 = 6.;
/// The line along a clip's foot that shows how far a skim or a download
/// has come (screen).
pub const SKIM_LINE: f32 = 2.;
/// A tile's caption (screen).
pub const CAPTION_SIZE: f32 = 12.;

/// An arrow end's handle (screen).
pub const END_HANDLE: f32 = 10.;

/// A frame's AI button: the symbol's size and its gap after the title, and
/// its ink at rest (white at 40 % over the canvas).
pub const SPARKLE: f32 = 12.;
pub const SPARKLE_GAP: f32 = 6.;
pub const SPARKLE_INK: u32 = 0x6d6d6e;

/// The room round content that zoom to fit leaves (screen).
pub const FIT_MARGIN: f64 = 64.;

/// A comment pin's disc (screen).
pub const PIN: f32 = 24.;

/// A note's paper and ink, by the colour the file names.
pub fn note_colors(color: pm_storyboard::NoteColor) -> (u32, Rgba) {
    use pm_storyboard::NoteColor::*;
    match color {
        Gray => (0x262626, rgba(0xffffffd9)),
        Pink => (0x4d0218, rgb(0xff637e)),
        Orange => (0x441306, rgb(0xff8a4c)),
        Yellow => (0x432004, rgb(0xf0b100)),
        Green => (0x192e03, rgb(0x7ccf00)),
        Blue => (0x053345, rgb(0x00d3f2)),
        Violet => (0x3c0366, rgb(0xc27aff)),
    }
}

/// White at `alpha`.
pub fn white(alpha: f32) -> Hsla {
    gpui::hsla(0., 0., 1., alpha)
}

/// The tokens' accent at `alpha`.
pub fn accent(alpha: f32) -> Hsla {
    hex(ui().accent, alpha)
}

/// `0xRRGGBB` as a colour at `alpha`.
pub fn hex(color: u32, alpha: f32) -> Hsla {
    let mut c = gpui::rgb_to_hsla(rgb(color));
    c.alpha = alpha;
    c
}
