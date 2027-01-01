use gpui::App;
use pm_kernel::state::StateSnapshot;
use std::path::PathBuf;
pub(crate) fn info_string(_key: &str) -> Option<String> {
    None
}
pub(crate) fn available(_cx: &App) -> bool {
    false
}
/// The agents' programs are kept up to date. The app itself is not.
pub(crate) fn follow(state: &StateSnapshot, cx: &mut App) {
    super::runtime_updates(cx).set(super::runtime_updates_for(super::auto_download(state)));
}
pub(crate) fn check_quietly(_cx: &App) {}
pub(crate) fn relaunch_now(_cx: &mut App) {}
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
        if let Ok(Some(true)) = answer.recv().await {
            open_releases();
        }
    })
    .detach();
}
pub fn after_launch(_profile: PathBuf, _window: pm_shell::OsWindow, _cx: &mut App) {}
pub fn show_whats_new(_profile: PathBuf, _window: pm_shell::OsWindow, _cx: &mut App) {
    open_releases();
}
fn open_releases() {
    if !crate::platform::open_url(super::RELEASES_PAGE) {
        crate::alert::note("Couldn’t open the releases page.", super::RELEASES_PAGE);
    }
}
