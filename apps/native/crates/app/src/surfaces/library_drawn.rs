//! The New Project sheet, as Powermove draws it.
use super::{
    form::*,
    sheet_layout::native::{Push, Sheet},
};
use pm_builtins::{MASTERING_PEAKS, RESOLUTIONS};

/// The aspect Link's symbol, label and state for the form's current lock.
fn show_link(link: &Push, form: &NewProjectForm) {
    let (symbol, _, tip) = form.link_presentation();
    link.show(symbol, form.linked == Some(true), tip);
}

/// S018 fields; publication/validation remain NewProjectForm-owned. The size
/// reports when its editing ends, which applies the aspect link to a whole
/// number rather than to every keystroke.
pub fn new_project_sheet(form: &NewProjectForm, tokens: &pm_design::Tokens) -> (Sheet, ProjectViews) {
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
    (sheet, ProjectViews)
}

pub struct ProjectViews;
impl ProjectViews {
    /// Reads the sheet back into the form after `action`, then shows the form.
    pub fn update(&self, open: &crate::sheets::OpenSheet, form: &mut NewProjectForm, action: &str) {
        form.name = open.text("name");
        form.fps = open.text("fps");
        form.duration = open.text("duration");
        if let Some(colour) = open.changed_colour("background") {
            form.background = colour;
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
                if let Some(link) = open.sheet.buttons.get("link") {
                    show_link(link, form);
                }
            }
            "output" | "masteringPeak" => {
                let picked = open.popup("output").zip(open.popup("masteringPeak"));
                if let Some((output, peak)) = picked {
                    let _ = form.choose_output(output, peak);
                }
                open.sheet.show_row("masteringPeak", form.output.hdr());
            }
            "resolution" => {
                let _ =
                    form.choose_preset(open.popup("resolution").filter(|i| *i < RESOLUTIONS.len()));
                open.set_text("width", &form.width);
                open.set_text("height", &form.height);
            }
            // Mid-edit, a locked size waits for the edit to end; an unlocked
            // one is taken as typed so Create tracks it. Create takes what
            // the fields show, even if Return beat the end of an edit.
            _ if (form.linked != Some(true) || action == "create")
                && (width != form.width || height != form.height) =>
            {
                let _ = form.edit_size(width, height);
            }
            _ => {}
        }
        open.enable("create", form.can_create());
    }
}
