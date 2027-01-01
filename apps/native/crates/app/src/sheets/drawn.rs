//! The sheet Powermove draws itself. What the person does reaches its caller
//! as the same ids as the Mac's: `changed:{id}` as a field is typed in, `{id}`
//! when an edit ends, a choice is made or a button is pressed.
use super::{view::SheetView, *};
pub use layer::{install, spawn};
use crate::dialogs::{
    sheet_layout::native::{Control, Label, Sheet},
};
use std::{collections::BTreeMap, rc::Rc};

pub type SheetParts = (Sheet, BTreeMap<String, Label>);

/// Rewrites a line of a sheet, its colour `rgb` as before.
pub fn retext(label: &Label, text: &str, rgb: u32) {
    label.set(text, rgb);
}

/// A presented sheet and its stream of control ids.
pub struct OpenSheet {
    pub sheet: Sheet,
    /// What each colour showed when the sheet opened.
    seeded: BTreeMap<String, Option<u32>>,
    /// Each field's description line, which can change while the sheet is open.
    descriptions: BTreeMap<String, Label>,
    pub actions: async_channel::Receiver<String>,
    id: u64,
}
impl OpenSheet {
    pub fn present(
        (sheet, descriptions): SheetParts,
        owner: &pm_shell::OsWindowRef,
        first: Option<&str>,
    ) -> Self {
        let (tx, actions) = async_channel::unbounded();
        let seeded = sheet.model.read(|m| {
            m.parts
                .iter()
                .filter_map(|(id, part)| match part.control {
                    Control::Colour(rgb) => Some((id.clone(), rgb)),
                    _ => None,
                })
                .collect()
        });
        let (model, first, dismissed) = (sheet.model.clone(), first.map(str::to_owned), tx.clone());
        let send = Rc::new(move |id| {
            let _ = tx.try_send(id);
        });
        let id = layer::stand(
            owner,
            false,
            move || {
                let _ = dismissed.try_send("cancel".into());
            },
            move |window, cx| SheetView::new(model, first, send, window, cx),
        );
        Self { sheet, seeded, descriptions, actions, id }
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
            Control::Switch(on) => Some(on.to_string()),
            _ => control.text().map(str::to_owned),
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
            if let Some(value) = control.text_mut() {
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
    /// Gives `id` the keyboard.
    pub fn enter(&self, id: &str) {
        self.sheet.model.change(|m| m.enter = Some(id.into()));
    }
    pub fn close(&self) {
        layer::leave(self.id);
    }
}
