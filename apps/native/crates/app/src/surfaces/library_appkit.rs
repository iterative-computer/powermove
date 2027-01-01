//! The New Project sheet's AppKit controls: the kit's sheet, with a picture
//! of the canvas beside the form and its shape chosen in the title's line.
use super::form::NewProjectForm;
pub use super::project_sheet::{ProjectViews, new_project_sheet};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::*;
use objc2_foundation::{NSRect, NSString};

/// The aspect Link's symbol, label, tip and state for the form's current lock.
pub(super) fn show_link(link: &NSButton, form: &NewProjectForm) {
    let (symbol, ax, tip) = form.link_presentation();
    let locked = form.linked == Some(true);
    link.setAccessibilityLabel(Some(&NSString::from_str(ax)));
    link.setToolTip(Some(&NSString::from_str(tip)));
    link.setState(if locked {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    );
    link.setImage(image.as_deref());
    // Locked: the chain in the label ink; unlocked: faint.
    let tint = if locked {
        NSColor::labelColor()
    } else {
        NSColor::tertiaryLabelColor()
    };
    link.setContentTintColor(Some(&tint));
    // A momentary-change button draws its alternate image while pressed:
    // the same symbol, so it never blanks under the pointer.
    link.setAlternateImage(image.as_deref());
}

pub(super) fn popup(
    mtm: MainThreadMarker,
    labels: impl Iterator<Item = String>,
    selected: usize,
    enabled: bool,
) -> Retained<NSPopUpButton> {
    let popup = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        NSRect::ZERO,
        false,
    );
    for label in labels {
        popup.addItemWithTitle(&NSString::from_str(&label));
    }
    popup.selectItemAtIndex(selected as isize);
    popup.setEnabled(enabled);
    popup
}
