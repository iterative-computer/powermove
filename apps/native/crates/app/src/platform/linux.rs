use super::*;
use std::{rc::Rc, sync::OnceLock, time::Duration};

mod awake;
mod clipboard;
mod dialogs;
mod launch;
mod links;
pub use awake::Busy;
pub(crate) use clipboard::*;
pub(crate) use dialogs::*;
pub(crate) use links::*;

enum DesktopCall {
    Platform(Box<dyn FnOnce(&dyn gpui::Platform) + Send>),
    Attention,
}
static DESKTOP: OnceLock<async_channel::Sender<DesktopCall>> = OnceLock::new();

/// Clipboard callbacks and file workers may be off the application thread.
fn desktop(call: impl FnOnce(&dyn gpui::Platform) + Send + 'static) -> bool {
    if let Some(platform) = pm_shell::launch::platform() {
        call(platform.as_ref());
        return true;
    }
    DESKTOP
        .get()
        .is_some_and(|tx| tx.try_send(DesktopCall::Platform(Box::new(call))).is_ok())
}

pub fn forward_launch(profile: &std::path::Path, argument: Option<PathBuf>) -> bool {
    launch::start(profile, argument)
}

pub fn receive_launches(cx: &mut gpui::App) {
    let (tx, rx) = async_channel::bounded::<DesktopCall>(64);
    if DESKTOP.set(tx).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(call) = rx.recv().await {
            match call {
                DesktopCall::Platform(call) => {
                    if let Some(platform) = pm_shell::launch::platform() {
                        call(platform.as_ref());
                    }
                }
                DesktopCall::Attention => cx.update(|cx| {
                    if cx.active_window().is_none()
                        && let Some(window) = cx.windows().first()
                    {
                        let _ = window.update(cx, |_, w, _| w.request_attention());
                    }
                }),
            }
        }
    })
    .detach();
    if let Some(inbox) = launch::inbox() {
        cx.spawn(async move |cx| {
            while let Ok(url) = inbox.recv().await {
                cx.update(|cx| {
                    if !url.is_empty() {
                        crate::entry::receive(vec![url], cx);
                    } else if let Some(window) = cx
                        .active_window()
                        .or_else(|| cx.windows().into_iter().next())
                    {
                        let _ = window.update(cx, |_, w, _| w.activate());
                    }
                });
            }
        })
        .detach();
    }
    cx.spawn(async move |cx| {
        let mut awake = None;
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let busy = cx.update(|cx| {
                crate::entry::editors(cx)
                    .iter()
                    .any(|editor| editor.read(cx).playing())
                    || crate::export_coordinator::tasks()
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|task| {
                            task.kind == pm_promedia::tasks::TaskKind::Export
                                && !task.state.terminal()
                        })
            });
            if busy {
                awake.get_or_insert_with(|| Busy::awake("Playing or exporting a project"));
            } else {
                awake = None;
            }
        }
    })
    .detach();
}
fn answer<T>(value: T) -> async_channel::Receiver<T> {
    let (tx, rx) = async_channel::bounded(1);
    let _ = tx.try_send(value);
    rx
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
pub(crate) fn drop_option_held(window: &gpui::Window) -> bool {
    window.modifiers().alt
}

pub fn moved() -> async_channel::Receiver<bool> {
    answer(false)
}
pub fn request_attention() {
    if let Some(tx) = DESKTOP.get() {
        let _ = tx.try_send(DesktopCall::Attention);
    }
}
pub fn bundle_id() -> Option<String> {
    Some(pm_environment::BUNDLE_ID.to_owned())
}
