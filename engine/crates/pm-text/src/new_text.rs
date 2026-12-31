//! The font new text is set in: the one place that decides it.
//!
//! Text that names no font is drawn in the first family of the canvas's list
//! this Mac has ([`canvas_font`]). New text names that family: SF Pro Display,
//! which is the Mac's own San Francisco where Apple's download is not
//! installed, and without either what is drawn in its place, so a new project
//! has no missing font to report.
//!
//! The registry settles it ([`crate::host::FontService`]). A process without
//! one, which draws no text either, has [`PREFERRED`].

use crate::compat::TextContent;
use crate::compat::canvas::canvas_font;
use crate::font::FontResolver;
use std::sync::RwLock;

/// New text's font on a Mac that has it, and the first a canvas tries for
/// text whose own font is not there or not named.
pub const PREFERRED: &str = "SF Pro Display";

static FAMILY: RwLock<Option<String>> = RwLock::new(None);

/// The family new text names.
pub fn family() -> String {
    let settled = FAMILY.read().unwrap_or_else(|e| e.into_inner());
    settled.as_deref().unwrap_or(PREFERRED).to_owned()
}

/// `font`, unless it is a default remembered by name: that one is
/// [`family`], whatever is installed by now.
pub fn or_default(font: String) -> String {
    if font == PREFERRED { family() } else { font }
}

/// Looks at the installed fonts, with no project's own in use.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn settle(resolver: &mut dyn FontResolver) {
    let unnamed = canvas_font(
        &TextContent {
            size: Some(16.0),
            ..TextContent::default()
        },
        None,
    );
    let drawn = unnamed
        .names()
        .find(|name| resolver.family(name, &unnamed.desc).is_some())
        .map(str::to_owned);
    *FAMILY.write().unwrap_or_else(|e| e.into_inner()) = drawn;
}
