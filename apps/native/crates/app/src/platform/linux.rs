use super::*;
use std::rc::Rc;
pub fn forward_launch(_: &std::path::Path) -> bool {
    false
}
pub fn receive_launches(_: &mut gpui::App) {}
fn answer<T>(value: T) -> async_channel::Receiver<T> {
    let (tx, rx) = async_channel::bounded(1);
    let _ = tx.try_send(value);
    rx
}
pub struct Busy;
impl Busy {
    pub fn begin(_: &str) -> Self {
        Self
    }
    pub fn awake(_: &str) -> Self {
        Self
    }
}
pub struct QuitDelegate(async_channel::Sender<()>);
pub type QuitGuard = Rc<QuitDelegate>;
pub fn quit_guard() -> (QuitGuard, async_channel::Receiver<()>) {
    let (tx, rx) = async_channel::bounded(1);
    (Rc::new(QuitDelegate(tx)), rx)
}
impl QuitDelegate {
    pub fn chosen(&self) {
        let _ = self.0.try_send(());
    }
    pub fn allow(&self) {}
    pub fn resolve_quit_events(&self, _: bool) {}
}
pub(crate) enum AttachmentPaste {
    Files(Vec<PathBuf>),
    Image(Vec<u8>),
}
impl AttachmentPaste {
    pub(crate) fn into_media(self) -> Result<PastedMedia, String> {
        Ok(match self {
            Self::Files(p) => PastedMedia::Files(p),
            Self::Image(data) => PastedMedia::Image { data, png: true },
        })
    }
}
pub fn text_clipboard() -> pm_compat_runner::TextClipboard {
    std::sync::Arc::new(|_| Err("No clipboard".into()))
}
pub(crate) fn drop_option_held(window: &gpui::Window) -> bool {
    window.modifiers().alt
}
pub fn typed_file(
    _window: &pm_shell::OsWindowRef,
    _message: &str,
    _types: &[&str],
) -> async_channel::Receiver<Option<PathBuf>> {
    answer(None)
}
pub fn paths_named_in(
    _window: &pm_shell::OsWindowRef,
    _save: bool,
    _name: &str,
    _start: Option<&std::path::Path>,
) -> async_channel::Receiver<Option<PathBuf>> {
    answer(None)
}
pub fn ext_open_dialog(
    _window: &pm_shell::OsWindowRef,
    _files: bool,
    _folders: bool,
    _multiple: bool,
    _show_hidden: bool,
    _extensions: &[String],
    _title: Option<&str>,
    _message: Option<&str>,
    _default_path: Option<&std::path::Path>,
) -> async_channel::Receiver<Option<Vec<PathBuf>>> {
    answer(None)
}
pub fn ext_save_dialog(
    _window: &pm_shell::OsWindowRef,
    _title: Option<&str>,
    _message: Option<&str>,
    _default_path: Option<&std::path::Path>,
    _default_name: Option<&str>,
    _extensions: &[String],
) -> async_channel::Receiver<Option<PathBuf>> {
    answer(None)
}
pub fn export_destination_in(
    _window: &pm_shell::OsWindowRef,
    _folder: bool,
    _name: &str,
    _directory: Option<&std::path::Path>,
) -> async_channel::Receiver<Option<PathBuf>> {
    answer(None)
}
pub fn choose_paths(
    _window: &pm_shell::OsWindowRef,
    _folders: bool,
    _multiple: bool,
    _extensions: &[&str],
    _prompt: &str,
) -> async_channel::Receiver<Vec<PathBuf>> {
    answer(Vec::new())
}
pub fn import_media_paths(
    _window: &pm_shell::OsWindowRef,
    _extensions: &[&str],
) -> async_channel::Receiver<Vec<PathBuf>> {
    answer(Vec::new())
}
pub fn moved() -> async_channel::Receiver<bool> {
    answer(false)
}
pub fn end_all_sheets() {}
pub fn request_attention() {}
pub fn review_pasteboard(_name: Option<String>) {}
pub fn answer_next_open_panel(_paths: Vec<PathBuf>) {}
pub fn reveal(_path: &std::path::Path) {}
pub fn open_url(_url: &str) -> bool {
    false
}
pub fn has_pasteboard_content() -> bool {
    false
}
pub fn has_pasteboard_content_per_frame() -> bool {
    false
}
pub fn open_document(_path: &std::path::Path) -> bool {
    false
}
pub(crate) fn local_link(_resolved: &std::path::Path) -> LocalLink {
    LocalLink::Reveal
}
pub fn open_local_link(_raw: &str) -> Result<Option<PathBuf>, &'static str> {
    Err("Unavailable")
}
pub fn media_document(_path: &std::path::Path) -> Result<PathBuf, &'static str> {
    Err("Unavailable")
}
pub(crate) fn pasteboard_svg() -> Option<String> {
    None
}
pub fn pasteboard_media() -> Option<PastedMedia> {
    None
}
pub fn pasteboard_figma() -> Option<(String, Option<Vec<u8>>)> {
    None
}
pub(crate) fn agent_pasteboard() -> Option<AttachmentPaste> {
    None
}
pub(crate) fn comment_pasteboard() -> Option<AttachmentPaste> {
    None
}
pub fn tiff_to_png(_tiff: &[u8]) -> Option<Vec<u8>> {
    None
}
pub fn bundle_id() -> Option<String> {
    None
}
