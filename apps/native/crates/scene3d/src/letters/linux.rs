//! The font set of the scene being built on this thread.
use super::{HIGH, Letters, Outline, Outlines};
use pm_text::project_fonts::FontSet;
use pm_text::render::solid;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

thread_local! {
    static PROJECT: RefCell<Option<Arc<FontSet>>> = const { RefCell::new(None) };
}

pub(super) static SENT: AtomicU64 = AtomicU64::new(0);

/// A saved model and its letters must belong to the same fonts.
pub(crate) fn version() -> [u64; 3] {
    let project = PROJECT.with_borrow(|set| set.as_ref().map_or(0, |s| s.version()));
    [project, pm_text::system_fonts::epoch(), SENT.load(Ordering::Acquire)]
}

/// The code interpreter calls back for each text shape on this thread.
/// Independent models may be built on different threads at the same time.
pub fn with_project<T>(fonts: Option<Arc<FontSet>>, build: impl FnOnce() -> T) -> T {
    struct Previous(Option<Arc<FontSet>>);
    impl Drop for Previous {
        fn drop(&mut self) {
            PROJECT.set(self.0.take());
        }
    }
    let _previous = Previous(PROJECT.replace(fonts));
    build()
}

pub(super) fn of(ask: &Letters) -> Result<Outlines, String> {
    let project = PROJECT.with_borrow(Clone::clone);
    let content = solid::content(ask.font.as_deref(), ask.weight);
    let glyphs = solid::glyphs(project.as_ref(), &content, &ask.text, HIGH, ask.spacing.into(), ask.line.into())?;
    Ok(glyphs.into_iter().map(|glyph| {
        glyph.into_iter().filter_map(|rings| {
            let mut rings = rings.into_iter();
            Some(Outline { outer: rings.next()?, holes: rings.collect(), color: [1.; 4] })
        }).collect()
    }).collect())
}
