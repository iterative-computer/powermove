//! The alert Powermove draws itself, over the window it is about.
use super::{view::Question, *};
use crate::sheets::layer;
use pm_kernel::error::local;
use pm_shell::OsWindowRef;
use std::rc::Rc;

/// What `sheet_with` hands its caller: a question while it is asked.
#[derive(Clone)]
pub struct Asked(Rc<dyn Fn()>);
impl Asked {
    /// Takes the question away; it answers `None`.
    pub fn end(&self) {
        (self.0)();
    }
}
impl<A: Clone + 'static> Alert<A> {
    /// Shows the alert over `window`, or over the sheet it already has.
    pub fn sheet(&self, window: &OsWindowRef) -> async_channel::Receiver<Option<A>> {
        self.sheet_with(window, |_| {})
    }
    /// A background event can ask only after its editor is in front.
    pub fn background_sheet(self, window: &OsWindowRef, cx: &gpui::App) -> async_channel::Receiver<Option<A>> {
        if can_attach_background_sheet(window, cx) {
            return self.sheet(window);
        }
        let (tx, rx) = async_channel::bounded(1);
        let window = *window;
        cx.spawn(async move |cx| {
            while !tx.is_closed() && cx.update(|cx| cx.windows().contains(&window.handle())) {
                if cx.update(|cx| can_attach_background_sheet(&window, cx)) {
                    let answer = self.sheet(&window).recv().await.ok().flatten();
                    let _ = tx.try_send(answer);
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
            }
        })
        .detach();
        rx
    }
    /// As `sheet`, telling `asked` how to take the question away.
    pub fn sheet_with(&self, window: &OsWindowRef, asked: impl FnOnce(&Asked)) -> async_channel::Receiver<Option<A>> {
        let (tx, rx) = async_channel::bounded(1);
        let buttons = keyed(&self.buttons);
        let actions: Vec<A> = buttons.iter().map(|button| button.action.clone()).collect();
        let buttons = buttons.into_iter().enumerate().map(|(at, button)| Button {
            label: button.label,
            action: at,
            default: button.default,
            key: button.key,
            destructive: button.destructive,
        });
        let buttons = buttons.collect();
        let (message, informative) = (local(&self.message).into_owned(), local(&self.informative).into_owned());
        let id = Rc::new(std::cell::Cell::new(0));
        let (dismissed, chosen) = (tx.clone(), id.clone());
        let choose = move |at: usize| {
            let _ = tx.try_send(actions.get(at).cloned());
            layer::leave(chosen.get());
        };
        id.set(layer::stand(
            window,
            self.notice,
            move || {
                let _ = dismissed.try_send(None);
            },
            move |window, cx| Question::new(message, informative, buttons, choose, window, cx),
        ));
        let id = id.clone();
        asked(&Asked(Rc::new(move || layer::dismissed(id.get()))));
        rx
    }
}
/// Whether a question that nobody asked for may be shown on `window` now.
pub fn can_attach_background_sheet(window: &OsWindowRef, cx: &gpui::App) -> bool {
    let front = cx.active_window() == Some(window.handle());
    background_sheet_allowed(front, front, true, layer::shown(window))
}
/// Whether a sheet or a question stands over `window`.
pub fn sheet_shown(window: &OsWindowRef) -> bool {
    layer::shown(window)
}
/// Takes away `window`'s sheet, as if dismissed.
pub fn end_sheet(window: &OsWindowRef) {
    layer::dismiss(window, false);
}
/// Ends `window`'s sheet when it is an alert that asks nothing, as if
/// dismissed; returns whether the window is now free of sheets.
pub fn dismiss_notice(window: &OsWindowRef) -> bool {
    layer::dismiss(window, true)
}
/// The About panel's credits live beside the installed app.
pub fn about(window: &OsWindowRef) {
    let notices = std::env::current_exe().ok().and_then(|exe| {
        let path = exe.parent()?.parent()?.join("share/doc/powermove/NOTICE.txt");
        path.is_file().then_some(path)
    });
    let mut buttons = vec![Button::new("OK", false).default().cancel()];
    if notices.is_some() {
        buttons.push(Button::new("Credits and Licences…", true));
    }
    let answer = Alert::new(
        pm_environment::NAME,
        format!("Version {}", crate::updates::current_version()),
        buttons,
    )
    .notice()
    .sheet(window);
    layer::spawn(async move {
        if let Some(path) = notices
            && let Ok(Some(true)) = answer.recv().await
            && !crate::platform::open_document(&path)
        {
            crate::platform::reveal(&path);
        }
    });
}
/// A one-button alert over the window in front.
pub fn note(message: &str, informative: &str) {
    let alert = Alert::new(message, informative, vec![Button::new("OK", ()).default()]).notice();
    layer::later(move |cx| {
        if let Some(window) = cx.active_window() {
            alert.sheet(&window.into());
        }
    });
}
