//! The board's look: the canvas, selection and guides, notes, frames,
//! arrows and sketches. Values from the design brief (Quiet MD's selection
//! geometry, Writer's restraint by alpha, Pele's edges). The UI's roles,
//! the accent and the type steps, come from the app's design tokens
//! ([`Ui`]); what people author keeps its own colours. Sizes marked
//! screen stay the same at any zoom; scene sizes zoom.
use gpui::{FontWeight, Hsla, Rgba, rgb};
use std::cell::Cell;

/// The canvas under everything (the editor's ground, a shade deeper).
pub const CANVAS: u32 = 0x0b0b0c;

/// The UI's roles in the app's design tokens (`pm-design`): the accent
/// (selection, handles, the open pin, the send button) and the type steps
/// of the board's labels and comments.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ui {
    pub accent: u32,
    /// The floating surface colour: the floating glass's tint.
    pub glass_tint: u32,
    /// Quiet ink that still reads (4.5:1): comment times, the empty board's
    /// hint.
    pub muted: u32,
    /// The send button while there is nothing to send.
    pub send_idle: u32,
    /// Frame titles, comment authors and times, the Resolve button.
    pub label: f32,
    /// A pin's initial.
    pub minimum: f32,
    /// Comment messages, the comment field and the empty board's hint.
    pub reading: f32,
    /// Running text's line height, as a multiple of its size.
    pub reading_leading: f32,
    /// Captions' and labels' line height, as a multiple of their size.
    pub dense_leading: f32,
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
            glass_tint: tokens.colors.floating,
            muted: tokens.colors.muted,
            send_idle: tokens.colors.composer_send_idle,
            label: t.label,
            minimum: t.minimum,
            reading: t.reading,
            reading_leading: t.reading_leading,
            dense_leading: t.dense_leading,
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
/// A dark stroke this wide (screen) under an outline's outside edge, at
/// this black alpha, parts the outline from bright pictures under it.
pub const HALO_WIDTH: f32 = 1.;
pub const HALO_ALPHA: f32 = 0.45;
/// With several selected, each member's own outline at this alpha, and the
/// box round them all, which only carries the handles, quieter.
pub const MEMBER_ALPHA: f32 = 0.88;
pub const GROUP_ALPHA: f32 = 0.5;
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
/// Captions' line height, as a multiple of the type size (the tokens'
/// dense leading).
pub const TEXT_LEADING: f32 = 1.3;
/// Large type sets tighter: text up to [`BODY_TO`] takes the tokens'
/// dense leading, and from there it closes in to [`DISPLAY_LEADING`] at
/// [`DISPLAY_FROM`] and above.
const BODY_TO: f64 = 16.;
const DISPLAY_FROM: f64 = 40.;
const DISPLAY_LEADING: f32 = 1.15;

/// A text element's line height at `size` (scene points), as a multiple
/// of it.
pub fn text_leading(size: f64) -> f32 {
    let dense = ui().dense_leading;
    let t = ((size - BODY_TO) / (DISPLAY_FROM - BODY_TO)).clamp(0., 1.) as f32;
    dense + (DISPLAY_LEADING - dense) * t
}

/// A note's text (scene), its inset from the paper's edge (the tokens'
/// `space.xl`) and its paper's hairline edge (white at this alpha).
pub const NOTE_TEXT: f64 = 16.;
pub const NOTE_PAD: f64 = 16.;
pub const NOTE_EDGE: f32 = 0.06;

/// A note's corner (scene): a card's ([`pm_design::Radii::lg`]), and a
/// quarter of its short side on a small note.
pub fn note_radius(w: f64, h: f64) -> f64 {
    f64::from(ui().radius.lg).min(w.min(h) / 4.).max(0.)
}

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
/// The sparkle answers presses this big (`metrics.hit`), round its middle.
pub const SPARKLE_HIT: f32 = 24.;
pub const SPARKLE_INK: u32 = 0x6d6d6e;

/// The room round content that zoom to fit leaves (screen).
pub const FIT_MARGIN: f64 = 64.;

/// A comment pin's disc (screen).
pub const PIN: f32 = 24.;

/// A note's colours: its paper, the ink on it, and the swatch the palette
/// shows for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotePaper {
    pub paper: u32,
    pub ink: Rgba,
    pub swatch: u32,
}

/// A note's colours, by the colour the file names. The papers are one
/// step of the app's dark grounds (OKLCH lightness 0.285) carrying a quiet
/// tint of their hue (chroma 0.042; the gray one the grounds' own warm
/// stone), so a board of notes stays calmer than the pictures beside it.
/// The ink is near white with a breath of the same hue (lightness 0.93),
/// about 11.7:1 on every paper. The swatch is the hue at full voice
/// (lightness 0.75, chroma 0.13), for the palette only.
pub fn note_colors(color: pm_storyboard::NoteColor) -> NotePaper {
    use pm_storyboard::NoteColor::*;
    let (paper, ink, swatch) = match color {
        Gray => (0x2d2927, 0xeae7e5, 0x98989d),
        Pink => (0x3b2129, 0xfae0e7, 0xf089aa),
        Orange => (0x3b2417, 0xfae2d7, 0xf09362),
        Yellow => (0x332910, 0xf0e7d2, 0xd0a83e),
        Green => (0x1a301f, 0xdbeede, 0x6cc581),
        Blue => (0x132d3c, 0xd6ecf9, 0x4abaf4),
        Violet => (0x2d253c, 0xebe4fa, 0xbb9af4),
    };
    NotePaper { paper, ink: rgb(ink), swatch }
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
