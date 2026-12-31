//! The alert Powermove draws itself, over the window it is about.
use super::*;
use pm_shell::OsWindowRef;

/// What `sheet_with` hands its caller: a question while it is asked.
#[derive(Clone)]
pub struct Asked;
impl Asked {
    /// Takes the question away; it answers `None`.
    pub fn end(&self) {}
}
impl<A: Clone + 'static> Alert<A> {
    /// Shows the alert over `window`.
    pub fn sheet(&self, window: &OsWindowRef) -> async_channel::Receiver<Option<A>> {
        self.sheet_with(window, |_| {})
    }
    /// A background event can ask only after its editor is in front.
    pub fn background_sheet(self, window: &OsWindowRef, _: &gpui::App) -> async_channel::Receiver<Option<A>> {
        self.sheet(window)
    }
    /// As `sheet`, telling `asked` how to take the question away.
    pub fn sheet_with(&self, _: &OsWindowRef, asked: impl FnOnce(&Asked)) -> async_channel::Receiver<Option<A>> {
        let (tx, rx) = async_channel::bounded(1);
        asked(&Asked);
        let _ = tx.try_send(None);
        rx
    }
}
/// Whether a question that nobody asked for may be shown on `window` now.
pub fn can_attach_background_sheet(_: &OsWindowRef) -> bool {
    background_sheet_allowed(false, false, false, false)
}
/// Whether a sheet or a question stands over `window`.
pub fn sheet_shown(_: &OsWindowRef) -> bool {
    false
}
/// Takes away `window`'s sheet, as if dismissed.
pub fn end_sheet(_: &OsWindowRef) {}
/// Ends `window`'s sheet when it is an alert that asks nothing, as if
/// dismissed; returns whether the window is now free of sheets.
pub fn dismiss_notice(_: &OsWindowRef) -> bool {
    true
}
/// A one-button alert over the window in front.
pub fn note(_message: &str, _informative: &str) {}
