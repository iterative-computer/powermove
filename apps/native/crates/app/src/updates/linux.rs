use super::RELEASES_PAGE;
use gpui::App;
use std::path::PathBuf;

pub(crate) fn info_string(_key: &str) -> Option<String> {
    None
}
pub(crate) fn available(_cx: &App) -> bool {
    false
}
pub(super) fn set_automatic_downloads(_on: bool, _cx: &App) {}
pub(super) fn start(_cx: &mut App) {}
/// Linux packages are updated by hand. Show the installed version beside
/// the way to check what is available, without starting a download.
pub fn check_now(_profile: PathBuf, window: pm_shell::OsWindow, cx: &mut App) {
    use crate::alert::{Alert, Button};
    let answer = Alert::new(
        format!("Powermove {}", super::current_version()),
        "Check the releases page for a newer Linux version. Updates are installed manually.",
        vec![
            Button::new("View Releases", true).default(),
            Button::new("Cancel", false).cancel(),
        ],
    )
    .sheet(&window);
    cx.spawn(async move |_| {
        if let Ok(Some(true)) = answer.recv().await
            && !crate::platform::open_url(RELEASES_PAGE)
        {
            crate::alert::note("Couldn’t open the releases page.", RELEASES_PAGE);
        }
    })
    .detach();
}
/// The window by what it is, as long as it is there.
pub(super) fn window_key(window: &pm_shell::OsWindow) -> String {
    format!("{:?}", window.handle().window_id())
}
