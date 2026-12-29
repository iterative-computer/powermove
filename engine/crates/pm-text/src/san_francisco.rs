//! SF Pro on a Mac that never installed it.
//!
//! macOS has San Francisco as its own typeface, under a hidden name
//! (`.SFNS`), and no app finds it by the name Apple's download has. The two
//! are one design: the same outlines, advances and kerning. A family of the
//! download is drawn with the Mac's own, at the coordinates that family's
//! styles have.

use crate::font::{Axis, OPSZ, WDTH, WGHT};
use serde::{Deserialize, Serialize};

/// The Mac's own, whose axes are those of the download's `SF-Pro.ttf` and
/// a few more.
pub const FILE: &str = "/System/Library/Fonts/SFNS.ttf";

/// The widest optical size SF Pro was drawn for; the Mac's goes on.
const LARGEST: f32 = 28.0;
const SMALLEST: f32 = 17.0;

/// Which of the download's families a face of the Mac's own stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Cut {
    /// `SF Pro`: one variable font, its optical size following the text's.
    Pro,
    /// `SF Pro Display` and `SF Pro Text`: a font for each style, of one
    /// optical size and without tracking of its own.
    Display,
    Text,
}

impl Cut {
    pub fn of(family: &str) -> Option<Self> {
        let cuts = [
            ("SF Pro", Cut::Pro),
            ("SF Pro Display", Cut::Display),
            ("SF Pro Text", Cut::Text),
        ];
        (cuts.into_iter())
            .find(|(name, _)| name.eq_ignore_ascii_case(family.trim()))
            .map(|(_, cut)| cut)
    }

    /// The optical size for text of `size`.
    pub fn optical_size(self, size: f32) -> f32 {
        match self {
            Cut::Pro => size.clamp(SMALLEST, LARGEST),
            Cut::Display => LARGEST,
            Cut::Text => SMALLEST,
        }
    }

    /// Those of the Mac's own `axes` that the download has.
    pub fn axes(self, axes: Vec<Axis>) -> Vec<Axis> {
        (axes.into_iter())
            .filter(|a| [WGHT, WDTH, OPSZ].contains(&a.tag))
            .map(|a| match a.tag {
                OPSZ => Axis { max: LARGEST, ..a },
                _ => a,
            })
            .collect()
    }

    /// Whether the font tightens and loosens its letters with the size.
    pub fn is_tracked(self) -> bool {
        self == Cut::Pro
    }
}

/// Puts Apple's families into a Mac's sorted `families`, where it lists none
/// of its own by these names.
pub fn list(families: &mut Vec<String>) {
    for name in ["SF Mono", "SF Pro", "SF Pro Display", "SF Pro Text"] {
        if !families.iter().any(|f| f.eq_ignore_ascii_case(name)) {
            let at = families.partition_point(|f| f.to_lowercase() < name.to_lowercase());
            families.insert(at, name.into());
        }
    }
}

/// The styles of an SF Pro family: a weight in CSS, and on the font's axis.
pub const STYLES: [(i32, f32); 9] = [
    (100, 30.925),
    (200, 110.725),
    (300, 274.315),
    (400, 400.0),
    (500, 510.0),
    (600, 590.0),
    (700, 700.0),
    (800, 860.0),
    (900, 1000.0),
];
