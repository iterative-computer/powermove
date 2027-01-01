//! Selecting what a layer holds by its row, as After Effects does: its masks,
//! effects, text animators, their groups and single properties. Delete then
//! removes those, never the layer they stand under.
use crate::{HostEffect, Modifiers, ModelError, Plan, RowId, TimelineMode, TimelineModel};
use pm_kernel::{
    Call, Command, EffectCommand, KeyframeCommand, MaskCommand, SelectionCall, TextCommand,
    WriteBody,
};
use std::collections::HashSet;

/// A view choice like the selected transition: not saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowSelection {
    rows: Vec<RowId>,
    anchor: Option<RowId>,
    /// The layers the rows belong to: any other layer selection ends this one.
    layers: Vec<String>,
    /// Delete is the rows'. It stays so once they are gone: a second Delete
    /// must not remove their layer.
    active: bool,
}

/// Rows a Shift-click takes together: a range of masks leaves out the
/// properties open between them.
#[derive(PartialEq, Eq)]
enum Kind {
    Item,
    Group,
    Property,
}
fn kind(row: &RowId) -> Option<Kind> {
    Some(match row {
        RowId::Layer(_) => return None,
        RowId::Animator { .. } | RowId::Effect { .. } => Kind::Item,
        RowId::Section { section, .. } if section.contains(':') => Kind::Item,
        RowId::Section { .. } | RowId::Text(_) | RowId::Transform(_) => Kind::Group,
        RowId::Path { .. } => Kind::Item,
        RowId::Property { .. } => Kind::Property,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Item {
    Mask(String),
    Effect(String),
    Animator(String),
    Keys(String),
}

impl TimelineModel {
    pub fn selected_rows(&self) -> &RowSelection {
        &self.row_selection
    }
    pub fn row_selected(&self, row: &RowId) -> bool {
        self.row_selection.rows.contains(row)
    }
    pub fn has_row_selection(&self) -> bool {
        self.row_selection.active
    }
    pub fn clear_row_selection(&mut self) {
        self.row_selection = RowSelection::default();
    }
    /// Take the rows another model of the same timeline has selected.
    pub fn adopt_row_selection(&mut self, other: &TimelineModel) {
        if self.row_selection != other.row_selection {
            self.row_selection = other.row_selection.clone();
            self.keep_shown_rows();
        }
    }

    /// Click a row inside a layer: Command adds or removes it, Shift extends
    /// to it. Its layer is selected with it.
    pub fn select_row(&mut self, row: &RowId, mods: Modifiers) -> Result<Vec<Call>, ModelError> {
        let wanted = kind(row).ok_or(ModelError::InvalidGesture)?;
        let to = self.row_position(row).ok_or(ModelError::HiddenRow)?;
        let previous = &self.row_selection;
        let from = previous.anchor.as_ref().filter(|_| mods.shift).and_then(|a| self.row_position(a));
        let mut anchor = Some(row.clone());
        let mut rows = if mods.command() { previous.rows.clone() } else { vec![] };
        if let Some(from) = from {
            anchor = previous.anchor.clone();
            for row in &self.rows[from.min(to)..=from.max(to)] {
                if kind(&row.id).as_ref() == Some(&wanted) && !rows.contains(&row.id) {
                    rows.push(row.id.clone());
                }
            }
        } else if let Some(at) = rows.iter().position(|r| r == row) {
            rows.remove(at);
        } else {
            rows.push(row.clone());
        }
        let mut layers: Vec<String> = vec![];
        for row in if rows.is_empty() { std::slice::from_ref(row) } else { &rows } {
            let owner = self.row_owner(row);
            if !layers.iter().any(|id| id == owner) {
                layers.push(owner.to_owned());
            }
        }
        self.key_selection_active = false;
        let mut calls = vec![SelectionCall::Layers { ids: layers.clone(), add: false }];
        if let RowId::Property { layer_id, channel } = row {
            self.graph_focus = Some((layer_id.clone(), channel.clone()));
            calls.push(SelectionCall::Channel(Some(channel.clone())));
        }
        self.row_selection = RowSelection { rows, anchor, layers, active: true };
        Ok(vec![SelectionCall::Batch(calls).user().into()])
    }

    /// The layer a click on `row` selects: a group's own control stands for
    /// its group.
    fn row_owner<'a>(&'a self, row: &'a RowId) -> &'a str {
        match row {
            RowId::Property { layer_id, channel } => self
                .control_row(layer_id, channel)
                .map_or(layer_id, |(group, _)| group),
            _ => row_layer(row),
        }
    }

    /// Layers or keys selected elsewhere end the row selection.
    pub(crate) fn follow_row_selection(&mut self) {
        if !self.row_selection.active {
            return;
        }
        let owners: HashSet<&String> = self.row_selection.layers.iter().collect();
        if !self.selection.keys().is_empty()
            || owners != self.selection.layers().iter().collect::<HashSet<_>>()
        {
            self.clear_row_selection();
        }
    }

    /// A row that closed or went with an edit is no longer selected.
    pub(crate) fn keep_shown_rows(&mut self) {
        if self.row_selection.rows.is_empty() {
            return;
        }
        let mut rows = std::mem::take(&mut self.row_selection.rows);
        rows.retain(|row| {
            self.row_position(row).is_some()
                && (self.mode == TimelineMode::Layers || matches!(row, RowId::Property { .. }))
        });
        self.row_selection.rows = rows;
    }

    /// Delete with rows selected: `None` while Delete is the layers'.
    pub(crate) fn delete_rows(&self, time: f64) -> Option<Plan> {
        if !self.row_selection.active {
            return None;
        }
        let mut items: Vec<(&str, Item)> = vec![];
        let mut locked = None;
        // In the outline's order, whatever the order they were picked in.
        let mut rows: Vec<&RowId> = self.row_selection.rows.iter().collect();
        rows.sort_by_key(|row| self.row_position(row));
        for row in rows {
            let id = row_layer(row);
            let Some(layer) = self.index.layer(id) else { continue };
            let found: Vec<Item> = match row {
                RowId::Section { section, .. } => match section.split_once(':') {
                    Some(("mask", mask)) => vec![Item::Mask(mask.into())],
                    Some((_, effect)) => vec![Item::Effect(effect.into())],
                    None if section == "masks" => layer.masks.iter().cloned().map(Item::Mask).collect(),
                    None if section == "effects" => {
                        layer.effects.iter().map(|(id, _)| Item::Effect(id.clone())).collect()
                    }
                    None => vec![],
                },
                RowId::Effect { effect, .. } => vec![Item::Effect(effect.clone())],
                RowId::Animator { animator, .. } => vec![Item::Animator(animator.clone())],
                RowId::Path { path, .. } => path
                    .strip_prefix("mp.")
                    .map(|mask| Item::Mask(mask.into()))
                    .into_iter()
                    .collect(),
                RowId::Property { channel, .. } => self
                    .track_channels(id, channel)
                    .into_iter()
                    .filter(|c| !c.keys.is_empty())
                    .map(|c| Item::Keys(c.path.clone()))
                    .collect(),
                RowId::Layer(_) | RowId::Text(_) | RowId::Transform(_) => vec![],
            };
            if found.is_empty() {
                continue;
            }
            if layer.effectively_locked {
                locked = locked.or(Some(id));
                continue;
            }
            for item in found {
                if !items.contains(&(id, item.clone())) {
                    items.push((id, item));
                }
            }
        }
        // A removed mask, effect or animator takes its keyframes along.
        let removed: HashSet<(&str, String)> = items
            .iter()
            .filter_map(|(layer, item)| match item {
                Item::Mask(id) => Some((*layer, format!("mask:{id}"))),
                Item::Effect(id) => Some((*layer, format!("fx:{id}"))),
                _ => None,
            })
            .collect();
        let animators: Vec<(&str, String)> = items
            .iter()
            .filter_map(|(layer, item)| match item {
                Item::Animator(id) => Some((*layer, format!("ta.{id}."))),
                _ => None,
            })
            .collect();
        items.retain(|(layer, item)| {
            let Item::Keys(path) = item else { return true };
            let sections = self.index.layer(layer).map_or(vec![], |l| l.sections_of(path));
            !sections.into_iter().any(|section| removed.contains(&(*layer, section)))
                && !animators.iter().any(|(owner, prefix)| owner == layer && path.starts_with(prefix))
        });
        let mut plan = Plan::default();
        if !items.is_empty() {
            let label = label(&items);
            let commands: Vec<Command> = items
                .into_iter()
                .map(|(layer, item)| {
                    let layer_id = layer.to_owned();
                    match item {
                        Item::Mask(id) => MaskCommand::Remove { layer_id, mask_ids: vec![id] }.into(),
                        Item::Effect(effect) => EffectCommand::Remove { layer_id, effect }.into(),
                        Item::Animator(animator_id) => {
                            TextCommand::RemoveAnimator { layer_id, animator_id }.into()
                        }
                        Item::Keys(channel) => {
                            KeyframeCommand::ClearAll { layer_id, channel, time }.into()
                        }
                    }
                })
                .collect();
            plan.calls.push(Call::Transact {
                label: Some(label.into()),
                body: WriteBody::Commands(commands),
                expected_revision: Some(self.index.revision),
            });
        }
        if let Some(id) = locked {
            plan.effects.push(self.locked_delete(id));
        }
        Some(plan)
    }

    fn locked_delete(&self, id: &str) -> HostEffect {
        let name = |id: &str| self.index.layer(id).map(|l| l.name.to_string_lossy());
        let owner = self.index.locking_layer(id).map_or(id, |l| l.id.as_str());
        let layer = name(id).unwrap_or_default();
        HostEffect::LockedStrip {
            layer: owner.to_owned(),
            document: self.index.doc_id,
            composition: self.index.comp_id.clone(),
            trim: false,
            message: Some(if owner == id {
                format!("“{layer}” is locked — can't delete")
            } else {
                format!("“{layer}” is inside locked group “{}”", name(owner).unwrap_or_default())
            }),
        }
    }
}

fn row_layer(row: &RowId) -> &str {
    match row {
        RowId::Layer(id) | RowId::Text(id) | RowId::Transform(id) => id,
        RowId::Animator { layer_id, .. }
        | RowId::Section { layer_id, .. }
        | RowId::Effect { layer_id, .. }
        | RowId::Path { layer_id, .. }
        | RowId::Property { layer_id, .. } => layer_id,
    }
}

/// The Undo step's name.
fn label(items: &[(&str, Item)]) -> &'static str {
    let all = |test: fn(&Item) -> bool| items.iter().all(|(_, item)| test(item));
    let one = items.len() == 1;
    if all(|i| matches!(i, Item::Mask(_))) {
        if one { "Remove Mask" } else { "Remove Masks" }
    } else if all(|i| matches!(i, Item::Effect(_))) {
        if one { "Remove Effect" } else { "Remove Effects" }
    } else if all(|i| matches!(i, Item::Animator(_))) {
        if one { "Remove Text Animator" } else { "Remove Text Animators" }
    } else if all(|i| matches!(i, Item::Keys(_))) {
        "Clear Keyframes"
    } else {
        "Delete"
    }
}
