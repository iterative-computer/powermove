//! The New Project sheet's AppKit controls: the kit's sheet, with a picture
//! of the canvas beside the form and its shape chosen in the title's line.
use super::{
    form::*,
    sheet_layout::native::{Sheet, colour},
};
use crate::sheets::OpenSheet;
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::*;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

#[path = "project_preview.rs"]
mod preview;
use preview::{Canvas, SHAPES};

/// The Resolution menu's last item, after its divider.
const CUSTOM: usize = pm_builtins::RESOLUTIONS.len() + 1;

/// The aspect Link's symbol, label, tip and state for the form's current lock.
fn show_link(link: &NSButton, form: &NewProjectForm) {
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

/// What the sheet shows besides its controls.
pub struct ProjectViews {
    /// The card beside the form, and the canvas and proportions on it.
    card: Retained<NSView>,
    canvas: Retained<NSBox>,
    ratio: Retained<NSTextField>,
    /// The longest a canvas's side stands, and the gap to its proportions.
    side: f64,
    gap: f64,
    danger: u32,
    /// The background as it was written when the sheet opened.
    seed: String,
}

fn popup(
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

/// Publication and validation remain the form's; the caller binds the control
/// ids to its input queue.
pub fn new_project_sheet(
    form: &NewProjectForm,
    tokens: &pm_design::Tokens,
) -> (Sheet, ProjectViews) {
    let mtm = MainThreadMarker::new().unwrap();
    let tokens = &pm_shell::theme::window_tokens(tokens);
    let enabled = !form.submitting;
    let mut sheet = Sheet::new(SHEET_TITLE, tokens, true, mtm);
    let shapes = pm_shell::native_control::segments(mtm, &SHAPES.map(|(name, ..)| name));
    shapes.setEnabled(enabled);
    sheet.title_control("shape", "Shape", shapes);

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
    let side = f64::from(tokens.metrics.form_row) * 4.;
    sheet.beside(&card, side + 2. * sheet.layout.pad);

    sheet.text("name", "Name", &form.name, false, enabled);
    let names = pm_builtins::RESOLUTIONS.iter().map(|(name, ..)| (*name).to_owned());
    let resolution = popup(mtm, names, 0, enabled);
    if let Some(menu) = resolution.menu() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    resolution.addItemWithTitle(&NSString::from_str(CUSTOM_PRESET));
    resolution.selectItemAtIndex(form.preset.unwrap_or(CUSTOM) as isize);
    sheet.control("resolution", "Resolution", resolution.into_super().into_super());
    // `1920 × 1080`, with the inspector Link in the unit column.
    sheet.pair(
        "Size",
        [
            ("width", "Width", &form.width),
            ("height", "Height", &form.height),
        ],
        "",
        enabled,
    );
    for id in ["width", "height"] {
        let field = &sheet.fields[id];
        // A size reports when its editing ends, which applies the aspect link
        // to a whole number rather than to every keystroke.
        field.setContinuous(false);
        // A cell property: NSTextField itself doesn't answer it (sending it
        // there aborted the app on File ▸ New Project).
        if let Some(cell) = field.cell() {
            unsafe {
                let _: () = objc2::msg_send![&*cell, setSendsActionOnEndEditing: true];
            }
        }
    }
    sheet.button("link", "", enabled, false, false);
    let link = sheet.buttons["link"].clone();
    link.setBordered(false);
    // The chain's tint shows the lock (`show_link`), so the button is
    // momentary: a borderless on/off button would also draw its On state.
    link.setButtonType(NSButtonType::MomentaryChange);
    show_link(&link, form);
    sheet.trailing(&link);
    sheet.number("fps", "Frame Rate", &form.fps, "fps", enabled);
    sheet.number("duration", "Duration", &form.duration, "s", enabled);
    let well = NSColorWell::initWithFrame(NSColorWell::alloc(mtm), NSRect::ZERO);
    well.setEnabled(enabled);
    // A preview only. The authored string is read back once the well changes (N3).
    if let Some(rgb) = crate::sheets::hex_colour(&form.background) {
        well.setColor(&colour(rgb));
    }
    sheet.swatch("background", "Background", well);
    // Settings › Project › Color's Output, with its Mastering Peak only for HDR.
    let output = ProjectOutput::ALL.iter().position(|o| *o == form.output);
    let outputs = ProjectOutput::ALL.iter().map(|o| o.label().to_owned());
    let outputs = popup(mtm, outputs, output.unwrap_or_default(), enabled);
    sheet.control("output", "Output", outputs.into_super().into_super());
    let peaks = pm_builtins::MASTERING_PEAKS;
    let peak = peaks.iter().position(|p| *p == form.mastering_peak);
    let peaks = peaks.iter().map(|p| format!("{p} nits"));
    let peaks = popup(mtm, peaks, peak.unwrap_or_default(), enabled);
    sheet.control("masteringPeak", "Mastering Peak", peaks.into_super().into_super());
    sheet.show_row("masteringPeak", form.output.hdr());
    let (label, create, cancel) = form.buttons();
    sheet.button("cancel", "Cancel", cancel, false, true);
    sheet.button("create", label, create, true, false);
    sheet.footer(&["cancel", "create"], None);
    let views = ProjectViews {
        card,
        canvas,
        ratio,
        side,
        gap: sheet.layout.gap,
        danger: tokens.colors.danger,
        seed: form.background.clone(),
    };
    views.refresh(&sheet, form, false);
    (sheet, views)
}

impl ProjectViews {
    /// What the form's values say: the canvas, the shape, what is wrong.
    fn refresh(&self, sheet: &Sheet, form: &NewProjectForm, animate: bool) {
        let errors = form.validation();
        let error = (errors.name).or(errors.size).or(errors.fps).or(errors.duration);
        sheet.set_footer_message(error.unwrap_or_default(), self.danger);
        sheet.buttons["create"].setEnabled(form.can_create());

        let canvas = Canvas::fit(&form.width, &form.height, self.side);
        let shape = canvas.and_then(Canvas::shape).map_or(-1, |at| at as isize);
        if let Some(shapes) = (sheet.controls.get("shape"))
            .and_then(|c| c.downcast_ref::<NSSegmentedControl>())
            .filter(|c| c.selectedSegment() != shape)
        {
            shapes.setSelectedSegment(shape);
        }
        if let Some(rgb) = crate::sheets::hex_colour(&form.background) {
            self.canvas.setFillColor(&colour(rgb));
        }
        // A size being typed keeps the last canvas it made.
        let Some(canvas) = canvas else { return };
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

    /// Reads the sheet back into the form after `action`, then shows the form.
    pub fn update(&self, open: &OpenSheet, form: &mut NewProjectForm, action: &str) {
        form.name = open.text("name");
        form.fps = open.text("fps");
        form.duration = open.text("duration");
        if action == "background" {
            // Returning to the seeded color restores the exact authored string.
            form.background = open
                .changed_colour("background")
                .unwrap_or_else(|| self.seed.clone());
        }
        let (width, height) = (open.text("width"), open.text("height"));
        match action {
            // The end of a size edit: a locked aspect moves the other side.
            "width" | "height" => {
                let is_width = action == "width";
                let draft = if is_width { width } else { height };
                let current = if is_width { &form.width } else { &form.height };
                if draft != *current {
                    let _ = form.edit_dimension(is_width, draft);
                }
                open.set_text("width", &form.width);
                open.set_text("height", &form.height);
            }
            "link" => {
                form.linked = form.linked.map(|linked| !linked);
                show_link(&open.sheet.buttons["link"], form);
            }
            "output" | "masteringPeak" => {
                if let Some((output, peak)) = open.popup("output").zip(open.popup("masteringPeak"))
                {
                    let _ = form.choose_output(output, peak);
                }
                // The sheet is laid out again without its message.
                open.sheet.set_footer_message("", self.danger);
                open.sheet.show_row("masteringPeak", form.output.hdr());
            }
            "resolution" => {
                let preset = open.popup("resolution");
                let preset = preset.filter(|at| *at < pm_builtins::RESOLUTIONS.len());
                let _ = form.choose_preset(preset);
                open.set_text("width", &form.width);
                open.set_text("height", &form.height);
            }
            "shape" => {
                // The shape it already has keeps its size (Wide at 4K).
                let now = Canvas::fit(&form.width, &form.height, self.side);
                let now = now.and_then(Canvas::shape);
                let chosen = open.chosen("shape").filter(|at| Some(*at) != now);
                let preset = chosen.and_then(|at| SHAPES.get(at)).and_then(|(_, w, h)| {
                    (pm_builtins::RESOLUTIONS.iter()).position(|(_, a, b)| (a, b) == (w, h))
                });
                if preset.is_some() {
                    let _ = form.choose_preset(preset);
                }
                open.set_text("width", &form.width);
                open.set_text("height", &form.height);
            }
            _ if width != form.width || height != form.height => {
                if form.linked == Some(true) {
                    // Preview a locked edit without changing the original aspect
                    // used at end-of-edit, even if typing takes several steps.
                    let mut draft = form.clone();
                    let is_width = width != form.width;
                    let _ = draft.edit_dimension(is_width, if is_width { width } else { height });
                    if action != "create" {
                        open.select("resolution", CUSTOM);
                        self.refresh(&open.sheet, &draft, true);
                        return;
                    }
                    // Return can precede end-of-edit: commit exactly the preview.
                    *form = draft;
                    open.set_text("width", &form.width);
                    open.set_text("height", &form.height);
                } else {
                    let _ = form.edit_size(width, height);
                }
            }
            _ => {}
        }
        open.select("resolution", form.preset.unwrap_or(CUSTOM));
        self.refresh(&open.sheet, form, true);
    }
}
