//! The Mac's sign-in sheet: a dialog window on its parent.
use super::*;
use gpui::{AnyWindowHandle, AppContext as _, Bounds, WindowBounds, WindowKind};
use pm_shell::welcome_view::{WelcomeView, sheet_size};

pub type View = WelcomeView;
pub type Shown = AnyWindowHandle;

pub(super) fn show(sheet: &Rc<RefCell<Sheet>>, parent: &pm_shell::OsWindow, cx: &mut App) -> bool {
    // The GPUI window `parent` is, for the sheet to hang from.
    let Some(owner) = cx.windows().into_iter().find(|handle| {
        handle
            .update(cx, |_, window, _| {
                pm_shell::os_window(window).is_some_and(|w| std::ptr::eq(&*w, &**parent))
            })
            .unwrap_or(false)
    }) else {
        return false;
    };
    let on_action = actions(sheet);
    let frame = sheet_frame(&sheet.borrow().flow);
    let tokens = pm_shell::tokens();
    let (w, h) = sheet_size();
    let mut options = gpui::WindowOptions::new().kind(WindowKind::Dialog);
    options.parent = Some(owner);
    options.is_resizable = false;
    options.is_minimizable = false;
    options.is_movable = false;
    let made = sheet.clone();
    let opened = cx.open_window(
        options.window_bounds(Some(WindowBounds::Windowed(Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(w), gpui::px(h)),
        )))),
        move |window, cx| {
            let view = cx.new(|cx| {
                let mut view = WelcomeView::new(tokens, frame, on_action, cx);
                view.sheet = true;
                view.hold_focus(window, cx);
                view
            });
            made.borrow_mut().view = Some(view.clone());
            view
        },
    );
    match opened {
        Ok(handle) => sheet.borrow_mut().window = Some(handle.into()),
        Err(error) => {
            eprintln!("The sign-in sheet could not open: {error:#}");
            return false;
        }
    }
    true
}
pub(super) fn take_away(window: Shown, cx: &mut App) {
    let _ = window.update(cx, |_, window, _| window.remove_window());
}
