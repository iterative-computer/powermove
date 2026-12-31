//! What GPUI does for the app beyond its own interface on the Mac, under one
//! name: launch marks, felt latency, sheets of a hidden app, files handed over
//! by a drop. Elsewhere there is nothing to wait for, so each does the plain
//! thing or nothing.
#[cfg(target_os = "macos")]
pub(crate) use gpui_macos::{
    ReceivedDrop, child_window, clear_incoming_drops, feel, hold_windows, launch,
    release_held_windows,
};
#[cfg(not(target_os = "macos"))]
pub(crate) use elsewhere::*;

/// Brings `window` to the front, if the person is in this app.
pub(crate) fn raise_if_active(window: &pm_shell::OsWindowRef, cx: &mut gpui::App) {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        child_window::raise_if_active(window);
    }
    #[cfg(not(target_os = "macos"))]
    if cx.active_window().is_some() {
        let window = window.handle();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.activate_window());
        });
    }
}

#[cfg(not(target_os = "macos"))]
mod elsewhere {
    use std::path::{Path, PathBuf};

    /// Files another app wrote for a drop. Here a drop always names files
    /// that are there already, so there is never one.
    #[derive(Clone, Debug)]
    pub(crate) enum ReceivedDrop {}
    impl ReceivedDrop {
        pub fn for_paths(_: &[PathBuf]) -> Option<Self> {
            None
        }
        pub fn owns(&self, _: &Path) -> bool {
            match *self {}
        }
        pub fn keep(&self, _: &[PathBuf]) {
            match *self {}
        }
    }
    pub(crate) fn clear_incoming_drops(_: &Path) -> std::io::Result<()> {
        Ok(())
    }
    pub(crate) fn hold_windows() {}
    pub(crate) fn release_held_windows() {}

    pub(crate) mod child_window {
        pub fn would_hold() -> bool {
            false
        }
        pub fn when_shown(order: impl FnOnce() + 'static) {
            order();
        }
        pub fn hold_sheets_while_inactive(_: bool) {}
    }
    pub(crate) mod feel {
        pub fn enabled() -> bool {
            false
        }
        /// Seconds on the clock the engine's stamps are on.
        pub fn now() -> f64 {
            pm_audio::clock::host_now_us() as f64 / 1e6
        }
        pub fn note(_: f64, _: &'static str) {}
        pub fn note_now(_: &'static str) {}
        pub fn observe(_: fn(f32), _: fn(u8)) {}
    }
    pub(crate) mod launch {
        pub fn enabled() -> bool {
            false
        }
        pub fn mark(_: &str) {}
        pub fn arm_present(_: &'static str) {}
    }
}
