//! The New Project sheet, as Powermove draws it.
use super::{
    form::*,
    sheet_layout::native::{Push, Sheet},
};
use pm_builtins::{MASTERING_PEAKS, RESOLUTIONS};

/// The aspect Link's symbol, label and state for the form's current lock.
pub fn show_link(link: &Push, form: &NewProjectForm) {
    let (symbol, _, tip) = form.link_presentation();
    link.show(symbol, form.linked == Some(true), tip);
}

/// S018 fields; publication/validation remain NewProjectForm-owned. The size
/// reports when its editing ends, which applies the aspect link to a whole
/// number rather than to every keystroke.
pub fn new_project_sheet(form: &NewProjectForm, tokens: &pm_design::Tokens) -> Sheet {
    let errors = form.validation();
    let tokens = &pm_shell::theme::window_tokens(tokens);
    let open = !form.submitting;
    let mut sheet = Sheet::new(SHEET_TITLE, tokens, false);
    let wrong = |sheet: &mut Sheet, error: Option<&str>| {
        if let Some(error) = error {
            sheet.note(error, error, tokens.colors.danger);
        }
    };
    sheet.text("name", "Name", &form.name, false, open);
    wrong(&mut sheet, errors.name);
    // As the Mac's menu: a rule before Custom, whose place it takes.
    let sizes = RESOLUTIONS.iter().map(|size| size.0).chain(["", CUSTOM_PRESET]);
    sheet.popup(
        "resolution",
        "Resolution",
        sizes.map(str::to_owned).collect(),
        form.preset.unwrap_or(RESOLUTIONS.len() + 1),
        open,
    );
    sheet.pair(
        "Size",
        [("width", "Width", &form.width), ("height", "Height", &form.height)],
        "",
        open,
    );
    sheet.button("link", "", open, false, false);
    show_link(&sheet.buttons["link"], form);
    sheet.trailing("link");
    wrong(&mut sheet, errors.size);
    sheet.number("fps", "Frame Rate", &form.fps, "fps", open);
    wrong(&mut sheet, errors.fps);
    sheet.number("duration", "Duration", &form.duration, "s", open);
    wrong(&mut sheet, errors.duration);
    // A preview only. The authored string is read back once it changes (N3).
    sheet.swatch("background", "Background", crate::sheets::hex_colour(&form.background), open);
    // Settings › Project › Color's Output, with its Mastering Peak only for HDR.
    sheet.popup(
        "output",
        "Output",
        ProjectOutput::ALL.iter().map(|o| o.label().to_owned()).collect(),
        ProjectOutput::ALL.iter().position(|o| *o == form.output).unwrap_or_default(),
        open,
    );
    sheet.popup(
        "masteringPeak",
        "Mastering Peak",
        MASTERING_PEAKS.iter().map(|p| format!("{p} nits")).collect(),
        MASTERING_PEAKS.iter().position(|p| *p == form.mastering_peak).unwrap_or_default(),
        open,
    );
    sheet.show_row("masteringPeak", form.output.hdr());
    let (label, create, cancel) = form.buttons();
    sheet.button("cancel", "Cancel", cancel, false, true);
    sheet.button("create", label, create, true, false);
    sheet.footer(&["cancel", "create"], None);
    sheet
}
