use gpui::App;
use pm_services::surface_backing::authorization::Authorization;
use std::sync::Arc;
pub fn status() -> Authorization {
    Authorization::Unavailable
}
pub fn sink(_window_key: u64) -> Arc<pm_builtins::NoticeSink> {
    Arc::new(|_| {})
}
pub fn install(_cx: &mut App) {}
pub fn export_finished(_success: bool, _body: &str, _cx: &mut App) {}
pub(crate) fn export_said(_title: &str, _body: &str, _cx: &mut App) {}
pub(crate) fn review_ready(_video: &str, _title: &str, _cx: &mut App) {}
pub fn others_wait(_cx: &mut App) {}
pub fn from_others(_id: &str, _title: &str, _body: &str, _cx: &mut App) {}
