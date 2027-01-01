//! The New Project sheet's controls, as Powermove draws them. What they say
//! and do is `project_sheet`'s; `library_appkit.rs` is the Mac's side.
use super::{
    form::NewProjectForm,
    project_sheet::preview::Canvas,
    sheet_layout::native::{Beside, Control, Shared, Sheet},
};

pub fn sheet(title: &str, tokens: &pm_design::Tokens) -> Sheet {
    Sheet::new(title, tokens, true)
}
pub fn title_choice(sheet: &mut Sheet, id: &str, label: &str, options: &[&str], enabled: bool) {
    sheet.title_choice(id, label, options, enabled);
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
    sheet.popup(id, label, labels.collect(), selected, enabled);
}
/// A drawn field always says when its editing ends.
pub fn report_at_end(_: &Sheet, _: [&str; 2]) {}
/// The button `link` in the last row's unit column.
pub fn link(sheet: &mut Sheet) {
    sheet.trailing("link");
}
/// The aspect Link's symbol, label and state for the form's current lock.
pub fn show_link(sheet: &Sheet, form: &NewProjectForm) {
    let (symbol, _, tip) = form.link_presentation();
    sheet.buttons["link"].show(symbol, form.linked == Some(true), tip);
}
pub fn swatch(sheet: &mut Sheet, id: &str, label: &str, rgb: Option<u32>, enabled: bool) {
    sheet.swatch(id, label, rgb, enabled);
}
pub fn enable(sheet: &Sheet, button: &str, enabled: bool) {
    sheet.buttons[button].enable(enabled);
}
pub fn show_choice(sheet: &Sheet, id: &str, shown: Option<usize>) {
    sheet.model.change(|m| {
        if let Some(part) = m.parts.get_mut(id)
            && let Control::Segments { chosen, .. } = &mut part.control
            && *chosen != shown
        {
            *chosen = shown;
            part.set += 1;
        }
    });
}

/// The canvas on the card beside the form, and its proportions.
pub struct Picture(Shared);
impl Picture {
    /// Wide enough for a canvas of `side`.
    pub fn beside(sheet: &mut Sheet, side: f64, _: &pm_design::Tokens) -> Self {
        sheet.beside(side);
        Self(sheet.model.clone())
    }
    fn change(&self, change: impl FnOnce(&mut Beside)) {
        self.0.change(|m| m.beside.as_mut().map(change));
    }
    pub fn fill(&self, rgb: u32) {
        self.change(|beside| beside.rgb = Some(rgb));
    }
    /// The view moves it there.
    pub fn show(&self, canvas: Canvas, _: bool) {
        let (a, b) = canvas.ratio;
        self.change(|beside| {
            beside.canvas = [canvas.width as f32, canvas.height as f32];
            beside.words = format!("{a}:{b}");
        });
    }
}
