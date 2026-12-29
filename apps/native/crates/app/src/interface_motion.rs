//! Settings › General › Interface › Reduce Interface Motion: turns off the
//! interface's animations in every window, whatever the system's Reduce
//! Motion says. The composition and its playback are never touched. Its
//! neighbour there, Split Side Panels Evenly, reaches the windows the same way.
use gpui::App;

/// Saves the choice and shows it in every open window.
pub(crate) fn set(on: bool, cx: &mut App) {
    pm_shell::set_reduce_interface_motion(on);
    show(cx, |_, _| ());
}

/// Settings › General › Interface › Split Side Panels Evenly. Turning it on
/// starts every open window out even; its splitters still move from there.
pub(crate) fn split_evenly(on: bool, cx: &mut App) {
    pm_shell::set_even_side_panels(on);
    show(cx, move |editor, cx| {
        if on {
            editor.even_out_sides(cx);
        }
    });
}

/// Rebuilds every open window with this Mac's interface choices.
fn show(
    cx: &mut App,
    each: impl Fn(&mut pm_shell::view::Editor, &mut gpui::Context<pm_shell::view::Editor>) + 'static,
) {
    // After the update that asked: it holds its own window's controller.
    cx.defer(move |cx| {
        follow(cx);
        for window in cx.windows() {
            if let Some(editor) = window.downcast::<pm_shell::view::Editor>() {
                let _ = editor.update(cx, |editor, _, cx| {
                    editor.rebuild_tokens();
                    each(editor, cx);
                    cx.notify();
                });
            }
        }
        for controller in crate::entry::editors(cx) {
            controller.update(cx, |v, cx| v.update_builtins(cx));
        }
    });
}

/// GPUI's own animations (loading pulses, spinners) follow the same setting.
pub(crate) fn follow(cx: &mut App) {
    cx.set_reduce_motion(pm_shell::motion_reduced());
}
