//! Sheets for app surfaces. Controls only enqueue their stable ids;
//! the caller reads values and validates on its own turn, so no control callback
//! ever does work. One presenter serves every form on the sheet_layout recipe.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub mod export;
#[cfg(not(target_os = "macos"))]
pub mod layer;
#[cfg(not(target_os = "macos"))]
mod view;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

use crate::dialogs::{NativePiece, Surface, sheet_layout::native::Sheet};
use std::collections::BTreeMap;

/// `Surface` forms: labelled controls in spec order and its footer buttons.
/// A multi-value number field makes one well per value: `{id}.0`, `{id}.1`.
/// Returns the sheet and its fields' description lines.
pub fn from_surface(surface: &Surface, tokens: &pm_design::Tokens) -> SheetParts {
    let tokens = &pm_shell::theme::window_tokens(tokens);
    #[cfg(target_os = "macos")]
    let mtm = objc2::MainThreadMarker::new().unwrap();
    let mut descriptions = BTreeMap::new();
    // An expression editor is the wide sheet: its field holds a line of source.
    #[cfg(not(target_os = "macos"))]
    let mut sheet = Sheet::new(&surface.title, tokens, surface.expression_editor);
    #[cfg(target_os = "macos")]
    let mut sheet = Sheet::new(&surface.title, tokens, surface.expression_editor, mtm);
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
                    [
                        (&a, "Width", &field.values[0]),
                        (&b, "Height", &field.values[1]),
                    ],
                    &field.unit,
                    field.enabled,
                );
            }
            NativePiece::NumberField => {
                sheet.number(&field.id, &field.label, value, &field.unit, field.enabled)
            }
            NativePiece::ColourWell => {
                #[cfg(target_os = "macos")]
                mac::colour_well(&mut sheet, field, value, mtm);
                #[cfg(not(target_os = "macos"))]
                sheet.swatch(&field.id, &field.label, hex_colour(value), field.enabled);
            }
            NativePiece::PopUpButton => {
                #[cfg(target_os = "macos")]
                mac::popup(&mut sheet, field, mtm);
                #[cfg(not(target_os = "macos"))]
                sheet.popup(&field.id, &field.label, field.values.clone(), field.selected, field.enabled);
            }
            // A yes-or-no field: the system switch, read back as "true" or
            // "false" (`OpenSheet::text`).
            NativePiece::Checkbox => {
                sheet.toggle(&field.id, &field.label, value == "true", field.enabled)
            }
            NativePiece::Fact => sheet.fact(&field.label, value),
            NativePiece::TextArea => sheet.prose(&field.id, &field.label, value, PROSE_LINES),
            _ if surface.expression_editor => {
                sheet.editor(&field.id, &field.label, value, EXPRESSION_LINES)
            }
            _ => sheet.text(&field.id, &field.label, value, field.secure, field.enabled),
        }
        #[cfg(target_os = "macos")]
        mac::placeholder(&mut sheet, field);
        #[cfg(not(target_os = "macos"))]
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
            let rgb = if field.warning {
                tokens.colors.warning
            } else {
                tokens.colors.muted
            };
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
                let label = sheet.note(text, &reserve, rgb);
                descriptions.insert(field.id.clone(), label);
            }
        }
        if let Some(error) = field.error {
            sheet.note(error, error, tokens.colors.danger);
        }
    }
    if let Some(warning) = &surface.warning {
        sheet.line(
            warning,
            tokens.typography.minimum.into(),
            tokens.colors.warning,
        );
    }
    if let Some((text, longest)) = &surface.below {
        let (size, rgb) = (tokens.typography.label.into(), tokens.colors.secondary);
        descriptions.insert("below".into(), sheet.line_reserving(text, longest, size, rgb));
    }
    let mut order = Vec::new();
    for button in &surface.buttons {
        sheet.button(
            button.id,
            button.label,
            button.enabled,
            button.default,
            button.label == "Cancel",
        );
        // Return is a new line in an editor: its sheet applies on ⌘Return.
        #[cfg(target_os = "macos")]
        if surface.expression_editor
            && button.default
            && let Some(button) = sheet.buttons.get(button.id)
        {
            mac::command_return(button);
        }
        order.push(button.id);
    }
    #[cfg(not(target_os = "macos"))]
    sheet.model.write(|m| m.editing = surface.expression_editor);
    sheet.footer(&order, None);
    (sheet, descriptions)
}

/// The height a sheet over `window` may have.
pub fn room(window: &gpui::Window, t: &pm_design::Tokens) -> f32 {
    f32::from(window.viewport_size().height) - 2. * t.space.lg
}
/// `#RGB` or `#RRGGBB`. Anything else leaves a well unseeded.
pub fn hex_colour(hex: &str) -> Option<u32> {
    let digits = hex.strip_prefix('#')?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(value),
        3 => {
            let (r, g, b) = ((value >> 8) & 15, (value >> 4) & 15, value & 15);
            Some(r * 0x110000 + g * 0x1100 + b * 0x11)
        }
        _ => None,
    }
}
/// The lines an expression's editor shows before it scrolls.
const EXPRESSION_LINES: usize = 7;
/// The lines a prose field (an About) shows before it scrolls.
const PROSE_LINES: usize = 5;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_seeds_only_what_it_can_read() {
        assert_eq!(hex_colour("#1a1a2e"), Some(0x1a1a2e));
        assert_eq!(hex_colour("#fff"), Some(0xffffff));
        assert_eq!(hex_colour("#FFFFFF00"), None);
        assert_eq!(hex_colour("red"), None);
        assert_eq!(hex_colour(""), None);
    }
}
