//! The system's window behind a GPUI window, as the app hands it around: whose
//! sheet a question is, which window comes forward. On the Mac it is the
//! AppKit window itself; elsewhere GPUI's handle, since what stands over a
//! window there is drawn by GPUI.

#[cfg(target_os = "macos")]
mod kind {
    /// A window kept.
    pub type OsWindow = objc2::rc::Retained<objc2_app_kit::NSWindow>;
    /// A window lent, as `&OsWindowRef`.
    pub type OsWindowRef = objc2_app_kit::NSWindow;
}

#[cfg(not(target_os = "macos"))]
mod kind {
    /// A window kept.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct OsWindow(gpui::AnyWindowHandle);
    /// A window lent, as `&OsWindowRef`.
    pub type OsWindowRef = OsWindow;

    impl OsWindow {
        pub fn handle(&self) -> gpui::AnyWindowHandle {
            self.0
        }
    }
    impl From<gpui::AnyWindowHandle> for OsWindow {
        fn from(handle: gpui::AnyWindowHandle) -> Self {
            Self(handle)
        }
    }
    impl From<&OsWindowRef> for OsWindow {
        fn from(window: &OsWindowRef) -> Self {
            *window
        }
    }
}
pub use kind::*;

/// The system's window behind `window`; None for one that has none (a headless
/// test's on the Mac).
pub fn os_window(window: &gpui::Window) -> Option<OsWindow> {
    #[cfg(target_os = "macos")]
    return crate::appkit::ns_window(window);
    #[cfg(not(target_os = "macos"))]
    Some(window.window_handle().into())
}
