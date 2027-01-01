//! The New Project sheet's AppKit controls: the kit's sheet, with a picture
//! of the canvas beside the form and its shape chosen in the title's line.
//! What they say and do is `project_sheet`'s.
use super::{
    form::NewProjectForm,
    project_sheet::preview::Canvas,
    sheet_layout::native::{Sheet, colour},
};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::*;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

fn main() -> MainThreadMarker {
    MainThreadMarker::new().unwrap()
}
pub fn sheet(title: &str, tokens: &pm_design::Tokens) -> Sheet {
    Sheet::new(title, tokens, true, main())
}
pub fn title_choice(sheet: &mut Sheet, id: &str, label: &str, options: &[&str], enabled: bool) {
    let segments = pm_shell::native_control::segments(main(), options);
    segments.setEnabled(enabled);
    sheet.title_control(id, label, segments);
}
/// A menu of `labels`, an empty one a divider.
pub fn popup(
    sheet: &mut Sheet,
    id: &str,
    label: &str,
    labels: impl Iterator<Item = String>,
    selected: usize,
    enabled: bool,
) {
    let mtm = main();
    let popup = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        NSRect::ZERO,
        false,
    );
    for label in labels {
        if !label.is_empty() {
            popup.addItemWithTitle(&NSString::from_str(&label));
        } else if let Some(menu) = popup.menu() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
    }
    popup.selectItemAtIndex(selected as isize);
    popup.setEnabled(enabled);
    sheet.control(id, label, popup.into_super().into_super());
}
pub fn report_at_end(sheet: &Sheet, ids: [&str; 2]) {
    for id in ids {
        let field = &sheet.fields[id];
        field.setContinuous(false);
        // A cell property: NSTextField itself doesn't answer it (sending it
        // there aborted the app on File ▸ New Project).
        if let Some(cell) = field.cell() {
            unsafe {
                let _: () = objc2::msg_send![&*cell, setSendsActionOnEndEditing: true];
            }
        }
    }
}
/// The button `link` in the last row's unit column.
pub fn link(sheet: &mut Sheet) {
    let link = sheet.buttons["link"].clone();
    link.setBordered(false);
    // The chain's tint shows the lock (`show_link`), so the button is
    // momentary: a borderless on/off button would also draw its On state.
    link.setButtonType(NSButtonType::MomentaryChange);
    sheet.trailing(&link);
}
/// The aspect Link's symbol, label, tip and state for the form's current lock.
pub fn show_link(sheet: &Sheet, form: &NewProjectForm) {
    let link = &sheet.buttons["link"];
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
pub fn swatch(sheet: &mut Sheet, id: &str, label: &str, rgb: Option<u32>, enabled: bool) {
    let well = NSColorWell::initWithFrame(NSColorWell::alloc(main()), NSRect::ZERO);
    well.setEnabled(enabled);
    if let Some(rgb) = rgb {
        well.setColor(&colour(rgb));
    }
    sheet.swatch(id, label, well);
}
pub fn enable(sheet: &Sheet, button: &str, enabled: bool) {
    sheet.buttons[button].setEnabled(enabled);
}
pub fn show_choice(sheet: &Sheet, id: &str, chosen: Option<usize>) {
    let chosen = chosen.map_or(-1, |at| at as isize);
    if let Some(segments) = (sheet.controls.get(id))
        .and_then(|c| c.downcast_ref::<NSSegmentedControl>())
        .filter(|c| c.selectedSegment() != chosen)
    {
        segments.setSelectedSegment(chosen);
    }
}

/// The card beside the form, and the canvas and proportions on it.
pub struct Picture {
    card: Retained<NSView>,
    canvas: Retained<NSBox>,
    ratio: Retained<NSTextField>,
    /// The gap from the canvas to its proportions.
    gap: f64,
}
impl Picture {
    /// Wide enough for a canvas of `side`.
    pub fn beside(sheet: &mut Sheet, side: f64, tokens: &pm_design::Tokens) -> Self {
        let mtm = main();
        let card = NSView::initWithFrame(NSView::alloc(mtm), NSRect::ZERO);
        let canvas = NSBox::new(mtm);
        canvas.setBoxType(NSBoxType::Custom);
        canvas.setTitlePosition(NSTitlePosition::NoTitle);
        canvas.setBorderWidth(tokens.metrics.border.into());
        canvas.setBorderColor(&NSColor::separatorColor());
        canvas.setCornerRadius(tokens.radius.xs.into());
        card.addSubview(&canvas);
        let ratio = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        ratio.setFont(Some(&NSFont::systemFontOfSize(tokens.typography.label.into())));
        ratio.setTextColor(Some(&colour(tokens.colors.secondary)));
        ratio.setAlignment(NSTextAlignment::Center);
        card.addSubview(&ratio);
        sheet.beside(&card, side + 2. * sheet.layout.pad);
        Self { card, canvas, ratio, gap: sheet.layout.gap }
    }
    pub fn fill(&self, rgb: u32) {
        self.canvas.setFillColor(&colour(rgb));
    }
    pub fn show(&self, canvas: Canvas, animate: bool) {
        let (a, b) = canvas.ratio;
        self.ratio.setStringValue(&NSString::from_str(&format!("{a}:{b}")));
        let card = self.card.bounds().size;
        let label = self.ratio.fittingSize().height.ceil();
        let below = ((card.height - canvas.height - self.gap - label) / 2.).round();
        let frame = |y: f64, width: f64, height: f64| {
            let x = ((card.width - width) / 2.).round();
            NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
        };
        let of_canvas = frame(below + label + self.gap, canvas.width, canvas.height);
        let of_label = frame(below, card.width, label);
        let still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        if animate && !still {
            self.canvas.animator().setFrame(of_canvas);
            self.ratio.animator().setFrame(of_label);
        } else {
            self.canvas.setFrame(of_canvas);
            self.ratio.setFrame(of_label);
        }
    }
}
