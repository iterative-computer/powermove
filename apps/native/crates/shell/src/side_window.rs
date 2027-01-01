//! The windows beside the editors: Settings, Background Tasks, the Error Log
//! and the Migration Report. The Mac places them where it was told. Elsewhere
//! the desktop is told which window asked: it opens them over the middle of
//! that one and holds them above it, and the one below stays usable.
use gpui::{AnyWindowHandle, App, Render, Window, WindowKind, WindowOptions};

pub fn options(mut options: WindowOptions, asked: Option<AnyWindowHandle>) -> WindowOptions {
    if cfg!(not(target_os = "macos")) {
        options.kind = WindowKind::Floating;
        options.parent = asked;
    }
    options
}

/// How far the window's own buttons reach into the title line from the left and
/// from the right, in a window whose content goes up to its edge. The Mac's
/// stand where such a window has its sidebar.
pub fn buttons_reach(window: &Window, cx: &App) -> [f32; 2] {
    #[cfg(target_os = "macos")]
    let reach = {
        let _ = (window, cx);
        [0.; 2]
    };
    #[cfg(not(target_os = "macos"))]
    let reach = crate::native::buttons_reach(window, cx);
    reach
}

/// There is only one window of each: brings an open one forward. Asked for
/// from another window than it stands over, it goes, to be opened there.
pub fn forward<V: Render>(cx: &mut App) -> bool {
    let asked = cx.active_window();
    cx.windows()
        .into_iter()
        .find(|window| window.downcast::<V>().is_some())
        .is_some_and(|window| {
            window
                .update(cx, |_, w, _| {
                    let stays = cfg!(target_os = "macos")
                        || asked.is_none_or(|a| a == window || Some(a) == w.opened_from());
                    if stays {
                        w.activate();
                    } else {
                        w.remove_window();
                    }
                    stays
                })
                .unwrap_or(false)
        })
}
