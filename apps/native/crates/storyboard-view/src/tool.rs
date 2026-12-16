//! The board's tools: what a press on the canvas does, the key that picks
//! each one, its symbol in the bottom bar and the pointer it shows.
use gpui::CursorStyle;
use pm_storyboard::ArrowStyle;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tool {
    /// Selects, moves and resizes; a press on empty canvas sweeps a marquee.
    #[default]
    Select,
    /// Drags the view.
    Hand,
    /// Draws a frame.
    Frame,
    /// Draws freehand strokes.
    Sketch,
    Ellipse,
    Rectangle,
    /// Draws an arrow, from an element or a point to another.
    Arrow,
    /// Places a line of text.
    Text,
    /// Places a sticky note.
    Note,
    /// Pins a comment on the canvas or an element.
    Comment,
}

impl Tool {
    /// The bottom bar's groups, left to right: navigation, then making.
    pub const GROUPS: [&'static [Tool]; 2] = [
        &[Tool::Select, Tool::Hand],
        &[
            Tool::Frame,
            Tool::Sketch,
            Tool::Ellipse,
            Tool::Rectangle,
            Tool::Arrow,
            Tool::Text,
            Tool::Note,
            Tool::Comment,
        ],
    ];

    /// Every tool, in the bar's order.
    pub fn all() -> impl Iterator<Item = Tool> {
        Self::GROUPS.into_iter().flatten().copied()
    }

    /// The key that picks the tool (FigJam's and Figma's letters).
    pub fn key(self) -> &'static str {
        match self {
            Tool::Select => "v",
            Tool::Hand => "h",
            Tool::Frame => "f",
            Tool::Sketch => "p",
            Tool::Ellipse => "o",
            Tool::Rectangle => "r",
            Tool::Arrow => "a",
            Tool::Text => "t",
            Tool::Note => "n",
            Tool::Comment => "c",
        }
    }

    /// The tool a key picks.
    pub fn for_key(key: &str) -> Option<Tool> {
        Self::all().find(|t| t.key() == key)
    }

    /// Its name, for the button's tooltip and accessibility.
    pub fn name(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Hand => "Hand",
            Tool::Frame => "Frame",
            Tool::Sketch => "Draw",
            Tool::Ellipse => "Ellipse",
            Tool::Rectangle => "Rectangle",
            Tool::Arrow => "Arrow",
            Tool::Text => "Text",
            Tool::Note => "Note",
            Tool::Comment => "Comment",
        }
    }

    /// The SF Symbol on its button.
    pub fn symbol(self) -> &'static str {
        match self {
            Tool::Select => "cursorarrow",
            Tool::Hand => "hand.raised",
            Tool::Frame => "number",
            Tool::Sketch => "pencil.and.scribble",
            Tool::Ellipse => "circle",
            Tool::Rectangle => "square",
            Tool::Arrow => "arrow.up.right",
            Tool::Text => "textformat",
            Tool::Note => "note.text",
            Tool::Comment => "bubble.left",
        }
    }

    /// The pointer over the canvas while the tool is picked (handles and
    /// elements under the select tool choose their own).
    pub fn cursor(self, dragging: bool) -> CursorStyle {
        match self {
            Tool::Select => CursorStyle::Arrow,
            Tool::Hand if dragging => CursorStyle::ClosedHand,
            Tool::Hand => CursorStyle::OpenHand,
            Tool::Text => CursorStyle::IBeam,
            Tool::Comment => CursorStyle::PointingHand,
            Tool::Frame
            | Tool::Sketch
            | Tool::Ellipse
            | Tool::Rectangle
            | Tool::Arrow
            | Tool::Note => CursorStyle::Crosshair,
        }
    }

    /// Whether the tool makes something; after it does, the select tool
    /// comes back (the sketch tool stays for the next stroke).
    pub fn makes(self) -> bool {
        !matches!(self, Tool::Select | Tool::Hand | Tool::Sketch)
    }
}

/// The arrow tool as its button shows the style new arrows take: the
/// button's name, the style's name in its menu, and the SF Symbol.
pub fn arrow_look(style: ArrowStyle) -> (&'static str, &'static str, &'static str) {
    match style {
        ArrowStyle::Curved => ("Curved Arrow", "Curved", "arrow.turn.up.right"),
        ArrowStyle::Straight => ("Straight Arrow", "Straight", "arrow.up.right"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_its_own_key() {
        let keys: std::collections::HashSet<_> = Tool::all().map(Tool::key).collect();
        assert_eq!(keys.len(), Tool::all().count());
        for tool in Tool::all() {
            assert_eq!(Tool::for_key(tool.key()), Some(tool));
        }
        assert_eq!(Tool::for_key("x"), None);
    }

    #[test]
    fn the_arrow_tool_names_and_draws_each_style_its_own_way() {
        let looks: Vec<_> = ArrowStyle::ALL.iter().map(|s| arrow_look(*s)).collect();
        for (i, a) in looks.iter().enumerate() {
            for b in &looks[i + 1..] {
                assert!(a.0 != b.0 && a.1 != b.1 && a.2 != b.2, "{a:?} {b:?}");
            }
            assert!(a.0.contains(a.1) && a.0.ends_with("Arrow"), "{a:?}");
        }
    }
}
