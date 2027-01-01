//! The New Project sheet's AppKit controls.
use super::{
    form::*,
    sheet_layout::native::{Sheet, colour},
};
use crate::sheets::OpenSheet;
use objc2::{
    MainThreadMarker, MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_app_kit::*;
use objc2_foundation::{NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString};

#[path = "project_preview.rs"]
mod preview;
use preview::{Canvas, TILES, row_top};

const PANEL: u32 = 0x211f1e;
const WELL: u32 = 0x322f2e;
const INK: u32 = 0xf6f4f2;
const SUB: u32 = 0xbbb6b2;
const MUTED: u32 = 0xa59f9a;
const ACCENT: u32 = 0xff701f;
const WIDTH: f64 = 808.;
const HEIGHT: f64 = 536.;
const CUSTOM: usize = pm_builtins::RESOLUTIONS.len() + 1; // after separator

/// The aspect Link's symbol, label, tip and state for the form's current lock.
fn show_link(link: &NSButton, form: &NewProjectForm) {
    let (symbol, ax, tip) = form.link_presentation();
    link.setAccessibilityLabel(Some(&NSString::from_str(ax)));
    link.setToolTip(Some(&NSString::from_str(tip)));
    link.setState(if form.linked == Some(true) {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        None,
    );
    link.setImage(image.as_deref());
    let tint = if form.linked == Some(true) {
        colour(ACCENT)
    } else {
        colour(MUTED)
    };
    link.setContentTintColor(Some(&tint));
    // Keep the link symbol visible while pressed.
    link.setAlternateImage(image.as_deref());
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

// Design coordinates are measured from the top; AppKit is bottom-up.
fn place(parent: &NSView, view: &NSView, x: f64, top: f64, w: f64, h: f64) {
    view.setFrame(rect(x, parent.bounds().size.height - top - h, w, h));
    parent.addSubview(view);
}

fn fill(view: &NSView, rgb: u32, radius: f64) {
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setBackgroundColor(Some(&colour(rgb).CGColor()));
        layer.setCornerRadius(radius);
    }
}

fn panel(
    parent: &NSView,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rgb: u32,
    radius: f64,
) -> Retained<NSView> {
    let view = NSView::initWithFrame(NSView::alloc(parent.mtm()), NSRect::ZERO);
    place(parent, &view, x, y, w, h);
    fill(&view, rgb, radius);
    view
}

fn label(parent: &NSView, text: &str, x: f64, w: f64, rgb: u32) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), parent.mtm());
    field.setFont(Some(&NSFont::systemFontOfSize(14.)));
    field.setTextColor(Some(&colour(rgb)));
    place(
        parent,
        &field,
        x,
        (parent.bounds().size.height - 20.) / 2.,
        w,
        20.,
    );
    field
}

fn button_title(button: &NSButton, title: &str, size: f64, ink: u32) {
    let font = NSFont::systemFontOfSize_weight(size, unsafe { NSFontWeightMedium });
    let ink = colour(ink);
    let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
        &[unsafe { NSFontAttributeName }, unsafe {
            NSForegroundColorAttributeName
        }],
        &[font.as_ref(), ink.as_ref()],
    );
    // AppKit font and foreground keys take NSFont and NSColor respectively.
    let title =
        unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(title), &attributes) };
    button.setAttributedTitle(&title);
}

fn icon_button(
    sheet: &mut Sheet,
    parent: &NSView,
    id: &str,
    symbol: &str,
    name: &str,
    x: f64,
    y: f64,
) {
    sheet.button(id, "", true, false, false);
    let button = &sheet.buttons[id];
    button.setBordered(false);
    button.setAccessibilityLabel(Some(&NSString::from_str(name)));
    button.setToolTip(Some(&NSString::from_str(name)));
    button.setImage(
        NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            None,
        )
        .as_deref(),
    );
    button.setContentTintColor(Some(&colour(SUB)));
    place(parent, button, x, y, 28., 28.);
}

fn popup(
    sheet: &mut Sheet,
    row: &NSView,
    id: &str,
    name: &str,
    labels: impl Iterator<Item = String>,
    selected: usize,
) {
    let menu = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(row.mtm()),
        NSRect::ZERO,
        false,
    );
    for item in labels {
        menu.addItemWithTitle(&NSString::from_str(&item));
    }
    if id == "resolution" {
        menu.menu()
            .unwrap()
            .addItem(&NSMenuItem::separatorItem(row.mtm()));
        menu.addItemWithTitle(&NSString::from_str(CUSTOM_PRESET));
    }
    menu.selectItemAtIndex(selected as isize);
    menu.setBordered(false);
    menu.setFont(Some(&NSFont::systemFontOfSize(14.)));
    menu.setAlignment(NSTextAlignment::Left);
    let well = panel(row, 128., 0., 232., 34., WELL, 9.);
    sheet.control(id, name, menu.clone().into_super().into_super());
    place(&well, &menu, 2., 0., 223., 34.);
}

fn field(sheet: &mut Sheet, row: &NSView, id: &str, name: &str, value: &str, unit: &str) {
    let size = matches!(id, "width" | "height");
    let x = if id == "height" { 245. } else { 128. };
    let w = if size { 83. } else { 232. };
    let well = panel(row, x, 0., w, 34., WELL, 9.);
    sheet.text(id, name, value, false, true);
    let input = &sheet.fields[id];
    input.setBezeled(false);
    input.setBordered(false);
    input.setDrawsBackground(false);
    input.setTextColor(Some(&colour(INK)));
    input.setFont(Some(&NSFont::systemFontOfSize(14.)));
    let reserve = if unit.is_empty() { 0. } else { 34. };
    place(&well, input, 8., 7., w - 16. - reserve, 20.);
    if !unit.is_empty() {
        label(&well, unit, w - 42., 32., MUTED).setAlignment(NSTextAlignment::Right);
    }
    if size {
        // Commit the linked counterpart once, never compound rounding as
        // digits are typed. This selector belongs to the cell, not the view.
        input.setContinuous(false);
        if let Some(cell) = input.cell() {
            unsafe {
                let _: () = objc2::msg_send![&*cell, setSendsActionOnEndEditing: true];
            }
        }
    }
}

/// Additional presentation state only. Sheet still binds all controls,
/// manages first responder, and supplies the Return/Escape equivalents.
pub struct ProjectViews {
    rows: Vec<Retained<NSView>>,
    preview: Retained<NSImageView>,
    ratio: Retained<NSTextField>,
    hex: Retained<NSTextField>,
    error: Retained<NSTextField>,
    well: Retained<NSColorWell>,
    seed: String,
}

pub fn new_project_sheet(
    form: &NewProjectForm,
    tokens: &pm_design::Tokens,
    mtm: MainThreadMarker,
) -> (Sheet, ProjectViews) {
    let mut sheet = Sheet::new(
        SHEET_TITLE,
        &pm_shell::theme::window_tokens(tokens),
        false,
        mtm,
    );
    let root = sheet.content.clone();
    sheet.window.setContentSize(NSSize::new(WIDTH, HEIGHT));
    sheet.window.setAppearance(
        NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
    );
    sheet.window.setBackgroundColor(Some(&colour(PANEL)));
    fill(&root, PANEL, 22.);
    let title = label(&root, SHEET_TITLE, 22., 400., INK);
    title.setFont(Some(&NSFont::systemFontOfSize_weight(21., unsafe {
        NSFontWeightSemibold
    })));
    title.setFrame(rect(22., HEIGHT - 46., 400., 28.));
    icon_button(&mut sheet, &root, "close", "xmark", "Close", 756., 18.);

    let preview = NSImageView::initWithFrame(NSImageView::alloc(mtm), NSRect::ZERO);
    place(&root, &preview, 24., 64., 368., 276.);
    fill(&preview, 0x181615, 12.);
    let ratio = label(&root, "", 24., 368., INK);
    ratio.setAlignment(NSTextAlignment::Center);
    for (i, (id, _, _)) in TILES.iter().enumerate() {
        sheet.button(id, id, !form.submitting, false, false);
        let button = &sheet.buttons[*id];
        button.setBordered(false);
        button.setImagePosition(NSCellImagePosition::ImageOnly);
        button.setAccessibilityLabel(Some(&NSString::from_str(id)));
        place(&root, button, 24. + 94. * i as f64, 352., 86., 80.);
    }

    let rows: Vec<_> = [
        "Name",
        "Resolution",
        "Size",
        "Frame Rate",
        "Duration",
        "Background",
        "Output",
        "Mastering Peak",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, name)| {
        let row = panel(
            &root,
            424.,
            row_top(i, form.output.hdr()),
            360.,
            34.,
            PANEL,
            0.,
        );
        label(&row, name, -2., 128., SUB);
        row
    })
    .collect();
    field(&mut sheet, &rows[0], "name", "Name", &form.name, "");
    popup(
        &mut sheet,
        &rows[1],
        "resolution",
        "Resolution",
        pm_builtins::RESOLUTIONS
            .iter()
            .map(|(s, _, _)| s.split(" · ").next().unwrap_or(s).to_string()),
        form.preset.unwrap_or(CUSTOM),
    );
    field(&mut sheet, &rows[2], "width", "Width", &form.width, "");
    field(&mut sheet, &rows[2], "height", "Height", &form.height, "");
    sheet.button("link", "", !form.submitting, false, false);
    let link = &sheet.buttons["link"];
    link.setBordered(false);
    show_link(link, form);
    place(&rows[2], link, 213., 3., 30., 28.);
    label(&rows[2], "px", 334., 26., SUB);
    field(&mut sheet, &rows[3], "fps", "Frame Rate", &form.fps, "fps");
    field(
        &mut sheet,
        &rows[4],
        "duration",
        "Duration",
        &form.duration,
        "s",
    );

    let background = panel(&rows[5], 128., 0., 232., 34., WELL, 9.);
    let well = NSColorWell::initWithFrame(NSColorWell::alloc(mtm), NSRect::ZERO);
    if let Some(rgb) = crate::sheets::hex_colour(&form.background) {
        well.setColor(&colour(rgb));
    }
    sheet.swatch("background", "Background", well.clone());
    // Clip the round system swatch, retaining native picking and drag/drop.
    let swatch = panel(&background, 10., 7., 20., 20., 0x645f5c, 4.);
    let inset = panel(&swatch, 1., 1., 18., 18., WELL, 3.);
    if let Some(layer) = inset.layer() {
        layer.setMasksToBounds(true);
    }
    place(&inset, &well, -6., -6., 30., 30.);
    let hex = label(&background, &form.background, 38., 154., INK);
    icon_button(
        &mut sheet,
        &background,
        "sample",
        "eyedropper",
        "Sample screen color",
        198.,
        3.,
    );

    popup(
        &mut sheet,
        &rows[6],
        "output",
        "Output",
        ProjectOutput::ALL.iter().map(|o| o.label().to_owned()),
        ProjectOutput::ALL
            .iter()
            .position(|o| *o == form.output)
            .unwrap_or_default(),
    );
    popup(
        &mut sheet,
        &rows[7],
        "masteringPeak",
        "Mastering Peak",
        pm_builtins::MASTERING_PEAKS
            .iter()
            .map(|p| format!("{p} nits")),
        pm_builtins::MASTERING_PEAKS
            .iter()
            .position(|p| *p == form.mastering_peak)
            .unwrap_or_default(),
    );

    panel(&root, 24., 460., 760., 1., 0x393534, 0.);
    let error = label(&root, "", 22., 552., tokens.colors.danger);
    error.setFrame(rect(22., 28., 552., 20.));
    let (create_label, create, cancel) = form.buttons();
    sheet.button("cancel", "Cancel", cancel, false, true);
    sheet.button("create", create_label, create, true, false);
    for (id, title, x, w, bg, ink) in [
        ("cancel", "Cancel", 607., 80., WELL, INK),
        ("create", create_label, 699., 85., ACCENT, 0x25150b),
    ] {
        let button = &sheet.buttons[id];
        button.setBordered(false);
        fill(button, bg, 10.);
        button_title(button, title, 14., ink);
        place(&root, button, x, 480., w, 36.);
    }
    for button in sheet.buttons.values() {
        button.setFocusRingType(NSFocusRingType::Exterior);
        button.setButtonType(NSButtonType::MomentaryPushIn);
    }
    for control in sheet.controls.values() {
        control.setFocusRingType(NSFocusRingType::Exterior);
    }
    for field in sheet.fields.values() {
        field.setFocusRingType(NSFocusRingType::Exterior);
    }
    let views = ProjectViews {
        rows,
        preview,
        ratio,
        well,
        hex,
        error,
        seed: form.background.clone(),
    };
    views.refresh(&sheet, form);
    (sheet, views)
}

fn preview_image(canvas: Option<Canvas>, rgb: u32) -> Retained<NSImage> {
    let draw = block2::RcBlock::new(move |_: NSRect| -> Bool {
        colour(0x403937).setFill();
        let dots = NSBezierPath::bezierPath();
        for y in (6..276).step_by(12) {
            for x in (10..368).step_by(12) {
                dots.appendBezierPathWithOvalInRect(rect(x as f64, y as f64, 1.5, 1.5));
            }
        }
        dots.fill();
        if let Some(Canvas {
            width: w,
            height: h,
            ..
        }) = canvas
        {
            let (x, y) = ((368. - w) / 2., (276. - h) / 2.);
            colour(rgb).setFill();
            NSBezierPath::fillRect(rect(x, y, w, h));
            colour(ACCENT).set();
            let border = NSBezierPath::bezierPathWithRect(rect(x, y, w, h));
            border.setLineWidth(1.);
            border.stroke();
            for left in [x, x + w] {
                for bottom in [y, y + h] {
                    NSBezierPath::fillRect(rect(left - 3.5, bottom - 3.5, 7., 7.));
                }
            }
        }
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(368., 276.), false, &draw)
}

fn tile_icon(name: &'static str, w: u32, h: u32, selected: bool) -> Retained<NSImage> {
    let draw = block2::RcBlock::new(move |_: NSRect| -> Bool {
        let scale = (29. / w as f64).min(23. / h as f64);
        let (w, h) = ((w as f64 * scale).round(), (h as f64 * scale).round());
        let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            rect((80. - w) / 2., 46. - h / 2., w, h),
            2.,
            2.,
        );
        colour(if selected { 0x713818 } else { 0x393635 }).setFill();
        path.fill();
        colour(if selected { ACCENT } else { SUB }).setStroke();
        path.stroke();
        let font = NSFont::systemFontOfSize(13.);
        let ink = colour(if selected { 0xff9252 } else { SUB });
        let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
            &[unsafe { NSFontAttributeName }, unsafe {
                NSForegroundColorAttributeName
            }],
            &[font.as_ref(), ink.as_ref()],
        );
        let text = NSString::from_str(name);
        // Draw both parts in one centred image, not at opposite button edges.
        unsafe {
            let size = text.sizeWithAttributes(Some(&attributes));
            text.drawAtPoint_withAttributes(
                NSPoint::new((80. - size.width) / 2., 11.),
                Some(&attributes),
            );
        }
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(80., 72.), false, &draw)
}

impl ProjectViews {
    fn refresh(&self, sheet: &Sheet, form: &NewProjectForm) {
        let hdr = form.output.hdr();
        for (i, row) in self.rows.iter().enumerate() {
            row.setHidden(i == 7 && !hdr);
            row.setFrameOrigin(NSPoint::new(424., HEIGHT - row_top(i, hdr) - 34.));
        }
        self.hex
            .setStringValue(&NSString::from_str(&form.background));
        let errors = form.validation();
        let message = errors
            .name
            .or(errors.size)
            .or(errors.fps)
            .or(errors.duration)
            .unwrap_or("");
        self.error.setStringValue(&NSString::from_str(message));
        let create = &sheet.buttons["create"];
        create.setEnabled(form.can_create());
        create.setAlphaValue(if form.can_create() { 1. } else { 0.48 });

        let canvas = Canvas::fit(&form.width, &form.height);
        let rgb = crate::sheets::hex_colour(&form.background).unwrap_or(0x100e0f);
        self.preview.setImage(Some(&preview_image(canvas, rgb)));
        let ratio = canvas
            .map(|c| format!("{}:{}", c.ratio.0, c.ratio.1))
            .unwrap_or_default();
        self.ratio.setStringValue(&NSString::from_str(&ratio));
        let brightness = ((rgb >> 16) * 299 + ((rgb >> 8) & 255) * 587 + (rgb & 255) * 114) / 1000;
        let outside =
            canvas.is_some_and(|c| c.width < ratio.len() as f64 * 16. + 14. || c.height < 44.);
        let dark = !outside && brightness > 145;
        self.ratio
            .setTextColor(Some(&colour(if dark { 0x151312 } else { INK })));
        self.ratio.setFont(Some(&NSFont::systemFontOfSize_weight(
            if outside { 16. } else { 28. },
            unsafe { NSFontWeightSemibold },
        )));
        self.ratio.setFrame(rect(
            24.,
            if outside {
                HEIGHT - 337.
            } else {
                HEIGHT - 220.
            },
            368.,
            if outside { 22. } else { 36. },
        ));
        for (id, w, h) in TILES {
            let button = &sheet.buttons[id];
            let selected = canvas.is_some_and(|c| {
                u64::from(c.ratio.0) * u64::from(h) == u64::from(c.ratio.1) * u64::from(w)
            });
            fill(button, if selected { 0x41291d } else { WELL }, 11.);
            button.setImage(Some(&tile_icon(id, w, h, selected)));
            unsafe {
                button.setAccessibilityValue(Some(&objc2_foundation::NSNumber::new_bool(selected)));
            }
        }
    }

    fn sample(&self) {
        let well = self.well.clone();
        let handler = block2::RcBlock::new(move |picked: *mut NSColor| {
            // AppKit supplies a valid color on the main thread, or nil on Escape.
            if let Some(color) = unsafe { picked.as_ref() } {
                well.setColor(color);
                unsafe {
                    well.sendAction_to(well.action(), well.target().as_deref());
                }
            }
        });
        unsafe { NSColorSampler::new().showSamplerWithSelectionHandler(&handler) };
    }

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
        let tile = TILES.iter().find(|(id, _, _)| *id == action);
        match action {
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
            }
            "sample" => self.sample(),
            _ if action == "resolution" || tile.is_some() => {
                let preset = if let Some((_, w, h)) = tile {
                    pm_builtins::RESOLUTIONS
                        .iter()
                        .position(|(_, pw, ph)| (pw, ph) == (w, h))
                } else {
                    open.popup("resolution")
                        .filter(|i| *i < pm_builtins::RESOLUTIONS.len())
                };
                let _ = form.choose_preset(preset);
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
                        self.refresh(&open.sheet, &draft);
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
        self.refresh(&open.sheet, form);
    }
}
