//! Menus that open at a place in their window.
use crate::MenuEntry;
use gpui::*;

pub enum PopupAt {
    Pointer,
    Below(Bounds<Pixels>),
    Above(Bounds<Pixels>),
}
/// A menu of a panel's options: `choose` hears the row's place, counted row by
/// row with its submenus, or None when it closes unchosen.
pub fn popup(
    _window: &mut Window,
    _options: &[serde_json::Value],
    _place: PopupAt,
    cx: &mut App,
    choose: impl FnOnce(Option<usize>, &mut App) + 'static,
) {
    cx.defer(move |cx| choose(None, cx));
}
/// A menu under `anchor`: `done` hears the chosen row's command, or None.
pub fn show_popup(
    entries: Vec<MenuEntry>,
    anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    show_popup_with_icons(entries, anchor, window, cx, vec![], done);
}
pub fn show_popup_with_icons(
    _entries: Vec<MenuEntry>,
    _anchor: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
    _icons: Vec<String>,
    done: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
) {
    window.defer(cx, move |window, cx| done(None, window, cx));
}
/// The window's open menus, last in its root.
pub fn menu_overlay(_window: &mut Window, _cx: &mut App) -> impl IntoElement + use<> {
    div()
}
