//! The small AppKit steps every native view needs, each written once: a token
//! colour, a token weight, the AppKit view and window behind a GPUI window, a
//! pointer tracking area, a plain filled box and a flat control's layer.
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSBox, NSBoxType, NSColor, NSFontWeight, NSFontWeightBold, NSFontWeightLight,
    NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow,
};
use objc2_foundation::{NSRect, NSSize};
use objc2_quartz_core::CATransaction;
use pm_design::ResolvedControlStyle;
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

/// The system's alignment feedback, felt on a trackpad: what is dragged has
/// caught on something.
pub fn haptic() {
    use objc2_app_kit::{
        NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
        NSHapticFeedbackPerformer,
    };
    NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(
        NSHapticFeedbackPattern::Alignment,
        NSHapticFeedbackPerformanceTime::Now,
    );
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

/// Gives `view`'s layer the style's border, `radius` and `fill`.
pub fn flat_ground(view: &NSView, style: &ResolvedControlStyle, radius: f32, fill: Option<u32>) {
    view.setWantsLayer(true);
    let Some(layer) = view.layer() else { return };
    let border = style.border_color.filter(|_| style.border_width > 0.);
    let colour = |rgb: Option<u32>| rgb.map(|rgb| native_color(rgb).CGColor());
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    layer.setCornerRadius(f64::from(radius));
    layer.setBackgroundColor(colour(fill).as_deref());
    layer.setBorderWidth(border.map_or(0., |_| f64::from(style.border_width)));
    layer.setBorderColor(colour(border).as_deref());
    CATransaction::commit();
}
/// [`flat_ground`] clipped to its corners, unless the style asks for a
/// shadow: then one shows if the control `casts` any.
pub fn flat_layer(
    view: &NSView,
    style: &ResolvedControlStyle,
    radius: f32,
    fill: Option<u32>,
    casts: bool,
) {
    flat_ground(view, style, radius, fill);
    let Some(layer) = view.layer() else { return };
    let raised = style.shadow == Some(true);
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    layer.setMasksToBounds(!raised);
    if raised && casts {
        layer.setShadowOpacity(0.22);
        layer.setShadowRadius(4.);
        layer.setShadowOffset(NSSize::new(0., -1.));
    } else {
        layer.setShadowOpacity(0.);
    }
    CATransaction::commit();
}
/// Takes back what [`flat_ground`] drew.
pub fn clear_flat_layer(view: &NSView) {
    if let Some(layer) = view.layer() {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setBackgroundColor(None);
        layer.setBorderWidth(0.);
        layer.setBorderColor(None);
        layer.setCornerRadius(0.);
        CATransaction::commit();
    }
}
