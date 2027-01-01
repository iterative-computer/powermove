//! The New Project sheet: its rows, what each choice does to the form, and what
//! the form says back. The controls and the canvas beside them are `controls`'
//! (`library_appkit.rs` on the Mac, `library_drawn.rs` elsewhere).
use super::{
    appkit as controls,
    form::*,
    sheet_layout::native::Sheet,
};
use crate::sheets::{OpenSheet, hex_colour};

#[path = "project_preview.rs"]
pub(super) mod preview;
use preview::{Canvas, SHAPES};

/// The Resolution menu's last item, after its divider.
const CUSTOM: usize = pm_builtins::RESOLUTIONS.len() + 1;

/// What the sheet shows besides its controls.
pub struct ProjectViews {
    picture: controls::Picture,
    /// The longest a canvas's side stands.
    side: f64,
    danger: u32,
    /// The background as it was written when the sheet opened.
    seed: String,
}

/// Publication and validation remain the form's; the caller binds the control
/// ids to its input queue.
pub fn new_project_sheet(form: &NewProjectForm, tokens: &pm_design::Tokens) -> (Sheet, ProjectViews) {
    let tokens = &pm_shell::theme::window_tokens(tokens);
    let enabled = !form.submitting;
    let mut sheet = controls::sheet(SHEET_TITLE, tokens);
    controls::title_choice(&mut sheet, "shape", "Shape", &SHAPES.map(|(name, ..)| name), enabled);
    let side = f64::from(tokens.metrics.form_row) * 4.;
    let picture = controls::Picture::beside(&mut sheet, side, tokens);

    sheet.text("name", "Name", &form.name, false, enabled);
    let sizes = pm_builtins::RESOLUTIONS.iter().map(|(name, ..)| *name);
    let sizes = sizes.chain(["", CUSTOM_PRESET]).map(str::to_owned);
    controls::popup(&mut sheet, "resolution", "Resolution", sizes, form.preset.unwrap_or(CUSTOM), enabled);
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
    // A size reports when its editing ends, which applies the aspect link
    // to a whole number rather than to every keystroke.
    controls::report_at_end(&sheet, ["width", "height"]);
    sheet.button("link", "", enabled, false, false);
    controls::link(&mut sheet);
    controls::show_link(&sheet, form);
    sheet.number("fps", "Frame Rate", &form.fps, "fps", enabled);
    sheet.number("duration", "Duration", &form.duration, "s", enabled);
    // A preview only. The authored string is read back once the well changes (N3).
    controls::swatch(&mut sheet, "background", "Background", hex_colour(&form.background), enabled);
    // Settings › Project › Color's Output, with its Mastering Peak only for HDR.
    let output = ProjectOutput::ALL.iter().position(|o| *o == form.output);
    let outputs = ProjectOutput::ALL.iter().map(|o| o.label().to_owned());
    controls::popup(&mut sheet, "output", "Output", outputs, output.unwrap_or_default(), enabled);
    let peaks = pm_builtins::MASTERING_PEAKS;
    let peak = peaks.iter().position(|p| *p == form.mastering_peak);
    let peaks = peaks.iter().map(|p| format!("{p} nits"));
    controls::popup(&mut sheet, "masteringPeak", "Mastering Peak", peaks, peak.unwrap_or_default(), enabled);
    sheet.show_row("masteringPeak", form.output.hdr());
    let (label, create, cancel) = form.buttons();
    sheet.button("cancel", "Cancel", cancel, false, true);
    sheet.button("create", label, create, true, false);
    sheet.footer(&["cancel", "create"], None);
    let views = ProjectViews {
        picture,
        side,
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
        controls::enable(sheet, "create", form.can_create());

        let canvas = Canvas::fit(&form.width, &form.height, self.side);
        controls::show_choice(sheet, "shape", canvas.and_then(Canvas::shape));
        if let Some(rgb) = hex_colour(&form.background) {
            self.picture.fill(rgb);
        }
        // A size being typed keeps the last canvas it made.
        if let Some(canvas) = canvas {
            self.picture.show(canvas, animate);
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
                controls::show_link(&open.sheet, form);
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
