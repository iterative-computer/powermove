//! Settings' ⓘ in a GPUI page: the same button, delay, trackpad tick and
//! system popover (`settings_window::form::help_button`).
use gpui::{prelude::*, *};
use gpui_macos::native_control::NativeControlSlot;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::NSButton;
use objc2_foundation::NSString;
use std::rc::Rc;

pub(crate) struct InfoButton {
    button: Retained<NSButton>,
    slot: Rc<NativeControlSlot>,
    side: f32,
}

impl InfoButton {
    /// None in a window that hosts no AppKit views.
    pub(crate) fn new(text: &str, side: f32, window: &Window) -> Option<Self> {
        if !pm_shell::text::available(window) {
            return None;
        }
        let gpui = pm_shell::appkit::gpui_view(window)?;
        let button = crate::settings_window::form::help_button(MainThreadMarker::new()?, text);
        // The slot places it by frame.
        button.setTranslatesAutoresizingMaskIntoConstraints(true);
        let view = Retained::into_super(Retained::into_super(button.clone()));
        Some(Self {
            slot: Rc::new(NativeControlSlot::new(&gpui, view)),
            button,
            side,
        })
    }
    pub(crate) fn set_text(&self, text: &str) {
        use objc2_app_kit::NSAccessibility;
        self.button
            .setAccessibilityHelp(Some(&NSString::from_str(text)));
    }
}

impl Render for InfoButton {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let slot = self.slot.clone();
        div().flex_none().size(px(self.side)).child(
            canvas(
                |_, _, _| (),
                move |painted, _, window, _| {
                    use pm_shell::slot_stage::{Place, place};
                    slot.stage_alpha(1.);
                    match place(painted, window.content_mask(), window) {
                        Place::Window { bounds, clip, fade } => {
                            slot.stage_with_scroll_fade(bounds, clip, fade)
                        }
                        Place::Region { id, bounds, clip } => {
                            slot.stage_in_region(id, bounds, clip)
                        }
                    }
                },
            )
            .size_full(),
        )
    }
}
