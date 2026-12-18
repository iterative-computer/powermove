//! The small AppKit steps every native view needs, each written once: a token
//! colour, a token weight, the AppKit view and window behind a GPUI window, a
//! pointer tracking area and a plain filled box.
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSBox, NSBoxType, NSColor, NSFontWeight, NSFontWeightBold, NSFontWeightLight,
    NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow,
};
use objc2_foundation::NSRect;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// A token colour (0xRRGGBB) in sRGB.
pub fn native_color(rgb: u32) -> Retained<NSColor> {
    native_color_alpha(rgb, 1.)
}
/// A token colour (0xRRGGBB) in sRGB at `alpha`.
pub fn native_color_alpha(rgb: u32, alpha: f64) -> Retained<NSColor> {
    let channel = |shift: u32| f64::from((rgb >> shift) & 255) / 255.;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(16), channel(8), channel(0), alpha)
}

/// The system weight for a style's weight (a CSS number).
pub fn font_weight(weight: f32) -> NSFontWeight {
    unsafe {
        if weight >= 700. {
            NSFontWeightBold
        } else if weight >= 600. {
            NSFontWeightSemibold
        } else if weight >= 500. {
            NSFontWeightMedium
        } else if weight <= 300. {
            NSFontWeightLight
        } else {
            NSFontWeightRegular
        }
    }
}

/// GPUI's view in `window`; None for a window with no AppKit view (a headless
/// test's).
pub fn gpui_view(window: &gpui::Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }
}
/// The AppKit window behind a GPUI window.
pub fn ns_window(window: &gpui::Window) -> Option<Retained<NSWindow>> {
    gpui_view(window)?.window()
}

/// Sends `view` the pointer entering and leaving it, wherever it is visible.
/// `options` says when (`ActiveAlways`, …) and adds `MouseMoved` if wanted.
pub fn track_pointer(view: &NSView, options: NSTrackingAreaOptions) {
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::ZERO,
            options
                | NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::InVisibleRect,
            Some(view),
            None,
        )
    };
    view.addTrackingArea(&area);
}
/// [`track_pointer`] in place of the view's other tracking areas, for
/// `updateTrackingAreas`.
pub fn retrack_pointer(view: &NSView, options: NSTrackingAreaOptions) {
    for area in view.trackingAreas().to_vec() {
        view.removeTrackingArea(&area);
    }
    track_pointer(view, options);
}

/// A box of one colour with no border: a rule, a tile or a ground.
pub fn filled_box(mtm: MainThreadMarker, frame: NSRect, fill: &NSColor) -> Retained<NSBox> {
    let view = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
    view.setBoxType(NSBoxType::Custom);
    view.setBorderWidth(0.);
    view.setFillColor(fill);
    view
}
