//! The sheet Powermove draws itself. What the person does reaches its caller
//! as the same ids as the Mac's: `changed:{id}` as a field is typed in, `{id}`
//! when an edit ends, a choice is made or a button is pressed.
use super::*;
use crate::dialogs::{
    NativePiece, Surface,
    sheet_layout::native::{Control, Label, Sheet},
};
use std::collections::BTreeMap;

pub type SheetParts = (Sheet, BTreeMap<String, Label>);

/// A presented sheet and its stream of control ids.
pub struct OpenSheet {
    pub sheet: Sheet,
    /// What each colour showed when the sheet opened.
    seeded: BTreeMap<String, Option<u32>>,
    /// Each field's description line, which can change while the sheet is open.
    descriptions: BTreeMap<String, Label>,
    pub actions: async_channel::Receiver<String>,
}
impl OpenSheet {
    pub fn present(
        (sheet, descriptions): SheetParts,
        _owner: &pm_shell::OsWindowRef,
        _first: Option<&str>,
    ) -> Self {
        let (tx, actions) = async_channel::unbounded();
        let _ = tx.try_send("cancel".into());
        let seeded = sheet.model.read(|m| {
            m.parts
                .iter()
                .filter_map(|(id, part)| match part.control {
                    Control::Colour(rgb) => Some((id.clone(), rgb)),
                    _ => None,
                })
                .collect()
        });
        Self { sheet, seeded, descriptions, actions }
    }
    /// The drawn sheet always hears Return and Escape itself.
    pub fn use_sheet_keys(&self) {}
    /// Rewrites a field's description line (its reserved height stays).
    pub fn describe(&self, id: &str, text: &str, rgb: u32) {
        if let Some(label) = self.descriptions.get(id) {
            label.set(text, rgb);
        }
    }
    fn control<R>(&self, id: &str, read: impl FnOnce(&Control) -> Option<R>) -> Option<R> {
        self.sheet.model.read(|m| read(&m.parts.get(id)?.control))
    }
    fn change(&self, id: &str, change: impl FnOnce(&mut Control)) {
        self.sheet.model.change(|m| {
            if let Some(part) = m.parts.get_mut(id) {
                part.set += 1;
                change(&mut part.control);
            }
        });
    }
    pub fn text(&self, id: &str) -> String {
        self.control(id, |control| match control {
            Control::Text { value, .. } | Control::Number(value) | Control::Editor { value, .. } => {
                Some(value.clone())
            }
            Control::Switch(on) => Some(on.to_string()),
            _ => None,
        })
        .unwrap_or_default()
    }
    pub fn popup(&self, id: &str) -> Option<usize> {
        self.control(id, |control| match control {
            Control::Popup { selected, .. } => Some(*selected),
            _ => None,
        })
    }
    /// Whether the radio or switch `id` is on.
    pub fn on(&self, id: &str) -> bool {
        self.control(id, |control| match control {
            Control::Radio { on, .. } | Control::Switch(on) => Some(*on),
            _ => None,
        })
        .unwrap_or_default()
    }
    /// The segment chosen of a [`Sheet::choice`], if one is.
    pub fn chosen(&self, id: &str) -> Option<usize> {
        self.control(id, |control| match control {
            Control::Segments { chosen, .. } => *chosen,
            _ => None,
        })
    }
    pub fn choose(&self, id: &str, segment: usize) {
        self.change(id, |control| {
            if let Control::Segments { chosen, .. } = control {
                *chosen = Some(segment);
            }
        });
    }
    pub fn select(&self, id: &str, index: usize) {
        self.change(id, |control| {
            if let Control::Popup { selected, .. } = control {
                *selected = index;
            }
        });
    }
    pub fn set_text(&self, id: &str, text: &str) {
        self.change(id, |control| {
            if let Control::Text { value, .. } | Control::Number(value) = control {
                *value = text.into();
            }
        });
    }
    pub fn enable(&self, id: &str, enabled: bool) {
        self.sheet.model.change(|m| {
            if let Some(part) = m.parts.get_mut(id) {
                part.enabled = enabled;
            }
        });
    }
    /// The colour as `#RRGGBB`, only once the person has changed it: one left
    /// alone never rewrites the authored string it was seeded from.
    pub fn changed_colour(&self, id: &str) -> Option<String> {
        let now = self.control(id, |control| match control {
            Control::Colour(rgb) => *rgb,
            _ => None,
        })?;
        (self.seeded.get(id) != Some(&Some(now))).then(|| format!("#{now:06X}"))
    }
    pub fn close(&self) {}
}
thread_local! {
    /// The app, for sheets asked for where only their window is at hand.
    static APP: std::cell::RefCell<Option<gpui::AsyncApp>> = const { std::cell::RefCell::new(None) };
}
/// Lets sheets and questions be shown. Once, as the app starts.
pub fn install(cx: &mut gpui::App) {
    APP.set(Some(cx.to_async()));
}
/// Runs `work` on the app's own thread; without an app, never.
pub fn spawn(work: impl Future<Output = ()> + 'static) {
    APP.with_borrow(|app| {
        if let Some(app) = app {
            app.spawn(async move |_| work.await).detach();
        }
    });
}
/// `Surface` forms: labelled controls in spec order and its footer buttons.
/// A multi-value number field makes one field per value: `{id}.0`, `{id}.1`.
/// Returns the sheet and its fields' description lines.
pub fn from_surface(surface: &Surface, tokens: &pm_design::Tokens) -> SheetParts {
    let tokens = &pm_shell::theme::window_tokens(tokens);
    let mut descriptions = BTreeMap::new();
    // An expression editor is the wide sheet: its field holds a line of source.
    let mut sheet = Sheet::new(&surface.title, tokens, surface.expression_editor);
    if let Some(line) = &surface.line {
        sheet.line(line, tokens.typography.body.into(), tokens.colors.secondary);
    }
    for field in &surface.fields {
        let value = field.values.first().map_or("", String::as_str);
        if let Some(group) = surface
            .groups
            .iter()
            .find(|g| g.fields.first() == Some(&field.id.as_str()))
        {
            sheet.heading(group.title);
        }
        match field.piece {
            NativePiece::NumberField if field.values.len() == 2 => {
                let (a, b) = (format!("{}.0", field.id), format!("{}.1", field.id));
                sheet.pair(
                    &field.label,
                    [(&a, "Width", &field.values[0]), (&b, "Height", &field.values[1])],
                    &field.unit,
                    field.enabled,
                );
            }
            NativePiece::NumberField => {
                sheet.number(&field.id, &field.label, value, &field.unit, field.enabled)
            }
            NativePiece::ColourWell => {
                sheet.swatch(&field.id, &field.label, hex_colour(value), field.enabled)
            }
            NativePiece::PopUpButton => {
                sheet.popup(&field.id, &field.label, field.values.clone(), field.selected, field.enabled)
            }
            // A yes-or-no field, read back as "true" or "false" (`OpenSheet::text`).
            NativePiece::Checkbox => {
                sheet.toggle(&field.id, &field.label, value == "true", field.enabled)
            }
            NativePiece::TextArea => sheet.prose(&field.id, &field.label, value, PROSE_LINES),
            _ if surface.expression_editor => {
                sheet.editor(&field.id, &field.label, value, EXPRESSION_LINES)
            }
            _ => sheet.text(&field.id, &field.label, value, field.secure, field.enabled),
        }
        if let Some(placeholder) = field.placeholder {
            sheet.placeholder(&field.id, placeholder);
        }
        if let Some(text) = &field.description {
            // Reserve the longest thing the line says (a duration's cut-off warning).
            let reserve = if field.id == "duration" {
                crate::dialogs::cut_many(99)
            } else {
                text.clone()
            };
            let rgb = if field.warning { tokens.colors.warning } else { tokens.colors.muted };
            if surface.expression_editor {
                // Under an expression, on the sheet's text column: what the
                // parser makes of what is typed (two lines kept for it, so
                // the sheet never changes height), then the names an
                // expression can use.
                let (status, bad) = crate::expression_sheet::status(value);
                let label = sheet.line_reserving(
                    &status,
                    "\n",
                    tokens.typography.label.into(),
                    if bad { tokens.colors.danger } else { rgb },
                );
                descriptions.insert(field.id.clone(), label);
                sheet.line(text, tokens.typography.minimum.into(), tokens.colors.muted);
            } else {
                descriptions.insert(field.id.clone(), sheet.note(text, &reserve, rgb));
            }
        }
        if let Some(error) = field.error {
            sheet.note(error, error, tokens.colors.danger);
        }
    }
    if let Some(warning) = &surface.warning {
        sheet.line(warning, tokens.typography.minimum.into(), tokens.colors.warning);
    }
    let mut order = Vec::new();
    for button in &surface.buttons {
        sheet.button(button.id, button.label, button.enabled, button.default, button.label == "Cancel");
        order.push(button.id);
    }
    sheet.model.write(|m| m.editing = surface.expression_editor);
    sheet.footer(&order, None);
    (sheet, descriptions)
}
