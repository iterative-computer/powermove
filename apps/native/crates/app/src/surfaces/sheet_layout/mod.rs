//! Sheets in the Settings anatomy: a title, then cards of rows on one
//! text column. A row is its title over its notes, with a real control of its
//! natural width at the trailing edge. Every dimension is a design token;
//! controls publish through the caller's ID-addressed input target.
use pm_design::Tokens;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetLayout {
    pub width: f64,
    /// The sheet's margin: where its cards and its buttons end.
    pub inset: f64,
    /// A row's inset inside its card.
    pub pad: f64,
    /// How far the text column stands in from the margin: a row's inset, for
    /// the titles over cards to start where their rows do.
    pub lead: f64,
    /// What stands beside the cards, and the gap after it (`Sheet::beside`).
    pub beside: f64,
    /// The widest a trailing control stands.
    pub value_column: f64,
    /// The least height of a row that carries a control.
    pub row: f64,
    pub field: f64,
    pub gap: f64,
}
impl SheetLayout {
    pub fn resolve(t: &Tokens, wide: bool) -> Self {
        Self {
            width: f64::from(if wide {
                t.metrics.sheet_width_wide
            } else {
                t.metrics.sheet_width
            }),
            inset: t.metrics.sheet_inset.into(),
            pad: t.metrics.inset.into(),
            lead: t.metrics.inset.into(),
            beside: 0.,
            value_column: t.metrics.sheet_value_column.into(),
            row: t.metrics.form_row.into(),
            field: t.metrics.field.into(),
            gap: t.metrics.gap.into(),
        }
    }
    /// Where the cards start.
    pub fn card_x(self) -> f64 {
        self.inset + self.beside
    }
    /// The one x every line of text starts on: section headings, row titles
    /// and notes, and the sheet's title with nothing beside the cards.
    pub fn text_x(self) -> f64 {
        self.card_x() + self.lead
    }
    /// Where a label's frame starts so that its first glyph stands on
    /// `text_x`: AppKit sets a label's text this far inside its frame.
    pub fn label_x(self) -> f64 {
        self.text_x() - LABEL_LEAD
    }
    /// Where trailing controls end, a row inset inside the card.
    pub fn control_right(self) -> f64 {
        self.width - self.inset - self.pad
    }
    pub fn card_width(self) -> f64 {
        self.width - self.card_x() - self.inset
    }
    /// A text field: the value column, never more than half its card.
    pub fn text_width(self) -> f64 {
        self.value_column.min((self.card_width() / 2.).floor())
    }
    /// A number field: a third of the value column, so a size's two fields
    /// and their `×` stand inside it (`1920 × 1080`).
    pub fn number_width(self) -> f64 {
        (self.value_column / 3.).floor()
    }
    pub fn cross_width(self) -> f64 {
        (self.field / 2.).round()
    }
}
/// The inset AppKit gives a label's text inside its frame.
const LABEL_LEAD: f64 = 2.;
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
pub mod native;
#[cfg(not(target_os = "macos"))]
#[path = "drawn.rs"]
pub mod native;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_uses_host_tokens_in_every_appearance() {
        for scheme in [pm_design::Scheme::Light, pm_design::Scheme::Dark] {
            for increase_contrast in [false, true] {
                let mut t = Tokens::new(
                    scheme,
                    pm_design::Accessibility {
                        increase_contrast,
                        ..Default::default()
                    },
                );
                t.metrics.sheet_inset += 3.;
                t.metrics.sheet_value_column += 5.;
                for wide in [false, true] {
                    let g = SheetLayout::resolve(&t, wide);
                    assert_eq!(g.inset, f64::from(t.metrics.sheet_inset));
                    assert_eq!(g.value_column, f64::from(t.metrics.sheet_value_column));
                    assert_eq!(
                        g.width,
                        f64::from(if wide {
                            t.metrics.sheet_width_wide
                        } else {
                            t.metrics.sheet_width
                        })
                    );
                    // One text column, a row inset inside the cards; controls
                    // end the same inset inside the other edge.
                    assert_eq!(g.text_x(), g.inset + f64::from(t.metrics.inset));
                    assert_eq!(g.text_x() + g.control_right(), g.width);
                    assert_eq!(g.card_width() + 2. * g.inset, g.width);
                    // Something beside the cards narrows them from the leading
                    // edge alone: controls still end where they did.
                    let beside = SheetLayout { beside: 100., ..g };
                    assert_eq!(beside.card_x(), g.card_x() + 100.);
                    assert_eq!(beside.card_x() + beside.card_width(), g.width - g.inset);
                    assert_eq!(beside.control_right(), g.control_right());
                    // A size's two fields and their cross fit the value column.
                    assert!(2. * g.number_width() + g.cross_width() + 2. * g.gap <= g.value_column);
                    assert!(g.text_width() <= g.card_width() / 2.);
                }
            }
        }
    }
}
