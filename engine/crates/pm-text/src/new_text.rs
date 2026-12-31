//! The font new text is set in: the one place that decides it.
//!
//! Unnamed text still asks for SF Pro Display, so a missing font can be
//! reported without changing the document. New text names the family the
//! registry settled on, with bundled Inter as the Linux default.

use crate::compat::TextContent;
use crate::compat::canvas::canvas_font;
use crate::font::FontResolver;
use std::sync::RwLock;

/// New text's font on a Mac that has it, and the first a canvas tries for
/// text whose own font is not there or not named.
pub const PREFERRED: &str = "SF Pro Display";

#[cfg(target_os = "linux")]
pub const DEFAULT: &str = "Inter";
#[cfg(not(target_os = "linux"))]
pub const DEFAULT: &str = PREFERRED;

static FAMILY: RwLock<Option<String>> = RwLock::new(None);

/// The family new text names.
pub fn family() -> String {
    let settled = FAMILY.read().unwrap_or_else(|e| e.into_inner());
    settled.as_deref().unwrap_or(DEFAULT).to_owned()
}

/// `font`, unless it is a default remembered by name: that one is
/// [`family`], whatever is installed by now.
pub fn or_default(font: String) -> String {
    if font == DEFAULT || font == PREFERRED { family() } else { font }
}

/// Looks at the installed fonts, with no project's own in use.
#[cfg_attr(not(feature = "system"), allow(dead_code))]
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
