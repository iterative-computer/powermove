//! Thin v4-host adapter. All document work still uses Inspector and the actor.
//!
//! The application owns generation routing, presentation descriptors, menu/font
//! providers, actual acknowledgements and publication. A handle is a capability
//! allocated here, never a parsed JS property path. Keep one adapter per realm.
use std::collections::HashMap;

use crate::{
    Binding, EditSession, FieldState, Inspector, InspectorError, PropertyAction, ServiceIntent,
    Value,
};
use pm_kernel::{Caller, Request};

#[derive(Clone, Debug)]
struct Entry {
    published_control: bool,
    bindings: Vec<Binding>,
    selection: std::sync::Arc<[String]>,
    document: u64,
}
#[derive(Default)]
pub struct V4Adapter {
    next: u64,
    entries: HashMap<String, Entry>,
    selection: Option<(u64, std::sync::Arc<[String]>)>,
    position_scrub: Option<(u64, String, EditSession)>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum V4Action {
    Diamond,
    RemoveAnimation,
    AddKey,
    Expression(Option<String>),
    Reset(Option<Value>),
    LinkScale,
    SeparateDimensions,
    Ease(String),
    ShowGraph,
}
#[derive(Debug)]
pub enum V4Plan {
    Request(Box<Request>),
    Service(Vec<ServiceIntent>),
}
impl V4Adapter {
    /// Register an opaque immutable address set. New selection uses fresh handles;
    /// late control events cannot follow a reused semantic row id to another layer.
    pub fn register(
        &mut self,
        model: &Inspector,
        bindings: Vec<Binding>,
    ) -> Result<String, InspectorError> {
        if bindings.is_empty() {
            return Err(InspectorError::InvalidInput);
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or(InspectorError::InvalidInput)?;
        let handle = format!("inspector:{}", self.next);
        if !self
            .selection
            .as_ref()
            .is_some_and(|(document, selection)| {
                *document == model.document_id() && selection.as_ref() == model.selected_layers()
            })
        {
            self.selection = Some((model.document_id(), model.selected_layers().into()));
        }
        let selection = self
            .selection
            .as_ref()
            .ok_or(InspectorError::InvalidInput)?
            .1
            .clone();
        self.entries.insert(
            handle.clone(),
            Entry {
                published_control: false,
                bindings,
                selection,
                document: model.published.snapshot.doc_id,
            },
        );
        Ok(handle)
    }
    /// A child binding is valid only while its publication and ancestry still exist.
    pub fn register_control(
        &mut self,
        model: &Inspector,
        binding: Binding,
    ) -> Result<String, InspectorError> {
        let handle = self.register(model, vec![binding])?;
        self.entries.get_mut(&handle).unwrap().published_control = true;
        Ok(handle)
    }

    /// The layers `handle` was made for (it never follows a new selection).
    pub fn selection(&self, handle: &str) -> Option<std::sync::Arc<[String]>> {
        self.entries.get(handle).map(|e| e.selection.clone())
    }
    pub fn dispose(&mut self, handle: &str) {
        self.entries.remove(handle);
    }
    pub fn retire(&mut self) {
        self.position_scrub = None;
        self.entries.clear();
        self.selection = None;
    }
    fn entry(&self, model: &Inspector, handle: &str) -> Result<&Entry, InspectorError> {
        let entry = self
            .entries
            .get(handle)
            .ok_or(InspectorError::InvalidInput)?;
        if entry.selection.as_ref() != model.selected_layers()
            || entry.document != model.published.snapshot.doc_id
        {
            return Err(InspectorError::InvalidInput);
        }
        if entry.published_control {
            Self::control(model, entry)?;
        }
        Ok(entry)
    }
    fn control<'a>(
        model: &'a Inspector,
        entry: &Entry,
    ) -> Result<&'a pm_model::Node, InspectorError> {
        let group = model.primary().ok_or(InspectorError::InvalidInput)?;
        let property = entry.bindings[0]
            .property_id()
            .ok_or(InspectorError::InvalidInput)?;
        if !model.inside_group(&property.layer, group) {
            return Err(InspectorError::InvalidInput);
        }
        crate::view::node_array(model.layer_node(group)?.get("smartControls"))
            .iter()
            .find(|c| {
                crate::view::node_text(c, "layer") == property.layer
                    && crate::view::node_text(c, "path") == property.path
            })
            .ok_or(InspectorError::InvalidInput)
    }
    /// Every property a row action on `handle` reaches: its own channels,
    /// on each selected layer that has them and can be edited.
    pub fn targets(
        &self,
        model: &Inspector,
        handle: &str,
    ) -> Result<Vec<crate::PropertyId>, InspectorError> {
        let mut targets = Vec::new();
        for binding in &self.entry(model, handle)?.bindings {
            for target in model.binding_targets(binding)? {
                if let Some(id) = target.property_id()
                    && !targets.contains(&id)
                {
                    targets.push(id);
                }
            }
        }
        Ok(targets)
    }
    pub fn read(
        &self,
        model: &mut Inspector,
        handle: &str,
        time: f64,
    ) -> Result<Vec<FieldState>, InspectorError> {
        let bindings = self.entry(model, handle)?.bindings.clone();
        bindings
            .iter()
            .map(|binding| model.binding_state(binding, time))
            .collect()
    }
    /// A typed value is absolute; the native live driver uses begin/step below
    /// for from-start deltas. Neither path fans out edits in JS.
    pub fn set(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        values: &[Value],
        time: f64,
    ) -> Result<Request, InspectorError> {
        let entry = self.entry(model, handle)?;
        let request = model.set_many(caller, &entry.bindings, values, time)?;
        Self::control_edit(model, entry, request)
    }

    // A scrub replaces each preview from its starting document. Check for a
    // missing default there, not on the previous preview shown by the panel.
    fn control_edit(
        model: &Inspector,
        entry: &Entry,
        mut request: Request,
    ) -> Result<Request, InspectorError> {
        if entry.published_control
            && let pm_kernel::Call::Transact {
                label,
                body: pm_kernel::WriteBody::Commands(commands),
                ..
            } = &mut request.call
        {
            let id = entry.bindings[0]
                .property_id()
                .ok_or(InspectorError::InvalidInput)?;
            // The kernel derives the undo label from the first command.
            if label.is_none() {
                *label = commands.first().map(|command| command.label());
            }
            commands.insert(
                0,
                pm_kernel::GroupCommand::RememberControlDefault {
                    group_id: model.primary().ok_or(InspectorError::InvalidInput)?.into(),
                    layer_id: id.layer,
                    path: id.path,
                }
                .into(),
            );
        }
        Ok(request)
    }

    /// Each layer's own next value (see [`Inspector::set_each`]).
    pub fn set_each(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        next: impl Fn(&Value) -> Value,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let entry = self.entry(model, handle)?;
        let [binding] = entry.bindings.as_slice() else {
            return Err(InspectorError::InvalidInput);
        };
        let request = model.set_each(caller, binding, next, time)?;
        Self::control_edit(model, entry, request)
    }
    /// Native gesture steps replace the previous preview. Reuse the original
    /// values even after the panel has published a preview back to the model.
    pub fn scrub_position(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        gesture: u64,
        value: f64,
        time: f64,
    ) -> Result<Option<Request>, InspectorError> {
        if model.selected_layers().len() < 2 {
            return Ok(None);
        }
        if let Some((active, origin, _)) = &self.position_scrub
            && *active == gesture
            && origin != handle
        {
            return Err(InspectorError::InvalidInput);
        }
        let entry = self.entry(model, handle)?;
        let [binding @ Binding::Property(id)] = entry.bindings.as_slice() else {
            return Ok(None);
        };
        if !matches!(id.path.as_str(), "position.x" | "position.y" | "position.z")
            || !entry.selection.contains(&id.layer)
        {
            return Ok(None);
        }
        if self
            .position_scrub
            .as_ref()
            .is_none_or(|(active, ..)| *active != gesture)
        {
            let session = model.capture_position_scrub(binding, time)?;
            self.position_scrub = Some((gesture, handle.into(), session));
        }
        let (_, _, session) = self.position_scrub.as_mut().unwrap();
        let commands = model.session_commands(session, &[value.into()], true)?;
        model.transaction(caller, commands).map(Some)
    }
    pub fn finish_scrub(&mut self, gesture: u64) {
        if self
            .position_scrub
            .as_ref()
            .is_some_and(|(active, ..)| *active == gesture)
        {
            self.position_scrub = None;
        }
    }
    pub fn begin(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        time: f64,
    ) -> Result<(EditSession, Request), InspectorError> {
        let bindings = self.entry(model, handle)?.bindings.clone();
        model.begin_edit(caller, &bindings, time)
    }
    pub fn action(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        action: V4Action,
        time: f64,
    ) -> Result<V4Plan, InspectorError> {
        let entry = self.entry(model, handle)?;
        let bindings = entry.bindings.clone();
        let mut ids = bindings
            .iter()
            .filter_map(|binding| model.bound_property(binding))
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Err(InspectorError::InvalidInput);
        }
        if action == V4Action::ShowGraph {
            return Ok(V4Plan::Service(model.graph_intents(
                ids[0].clone(),
                bindings.len() > 1,
                true,
            )?));
        }
        if action == V4Action::SeparateDimensions {
            if !ids
                .iter()
                .all(|id| matches!(id.path.as_str(), "position.x" | "position.y" | "position.z"))
            {
                return Err(InspectorError::InvalidInput);
            }
            let layer = &ids[0].layer;
            let separate = model
                .layer(layer)?
                .get("separateDimensions")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            return model
                .set(
                    caller,
                    Binding::Layer {
                        layer: layer.clone(),
                        field: "separateDimensions".into(),
                    },
                    (!separate).into(),
                    time,
                )
                .map(|request| V4Plan::Request(Box::new(request)));
        }
        if action == V4Action::LinkScale {
            if !ids
                .iter()
                .all(|id| matches!(id.path.as_str(), "scale.x" | "scale.y" | "scale.z"))
            {
                return Err(InspectorError::InvalidInput);
            }
            let layer = &ids[0].layer;
            let linked = model
                .layer(layer)?
                .get("scaleLinked")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            return model
                .set(
                    caller,
                    Binding::Layer {
                        layer: layer.clone(),
                        field: "scaleLinked".into(),
                    },
                    (!linked).into(),
                    time,
                )
                .map(|request| V4Plan::Request(Box::new(request)));
        }
        let property_action = match action {
            V4Action::Diamond => PropertyAction::Diamond,
            V4Action::AddKey => PropertyAction::AddKey,
            V4Action::RemoveAnimation => {
                // Stopwatch on a static property would ADD animation. Option
                // click and the explicit menu action must only remove it.
                let mut animated = Vec::new();
                for binding in &bindings {
                    for target in model.binding_targets(binding)? {
                        if let Some(id) = target.property_id()
                            && model
                                .property(&id)?
                                .is_some_and(|prop| !crate::view::array(prop.get("kf")).is_empty())
                        {
                            animated.push(id);
                        }
                    }
                }
                if animated.is_empty() {
                    return Err(InspectorError::EmptyEdit);
                }
                // Make the model's disable decision see animated members even
                // when the primary member is static. Its target set deduplicates.
                ids.extend(animated);
                PropertyAction::Stopwatch
            }
            V4Action::Ease(preset) => PropertyAction::Ease(preset),
            V4Action::Expression(value) => PropertyAction::Expression(value),
            V4Action::Reset(_) if entry.published_control => {
                let default = match Self::control(model, entry)?.get("default") {
                    Some(saved) => saved.to_value(),
                    None => {
                        // Reset can itself be the first edit in an older group.
                        let id = &ids[0];
                        pm_kernel::commands::groups::control_default(
                            &model.layer(&id.layer)?,
                            &id.path,
                        )
                        .ok_or(InspectorError::InvalidInput)?
                    }
                };
                PropertyAction::Reset(Some(default))
            }
            V4Action::Reset(value) => PropertyAction::Reset(value),
            V4Action::ShowGraph | V4Action::LinkScale | V4Action::SeparateDimensions => {
                unreachable!()
            }
        };
        // Each selected layer can have a different backing weight channel.
        let request = if matches!(bindings.as_slice(), [Binding::Content { field, .. }] if field == "weight")
        {
            model.property_action_targets(
                caller,
                &ids,
                self.targets(model, handle)?,
                property_action,
                time,
            )
        } else {
            model.property_action(caller, &ids, property_action, time)
        }?;
        let request = Self::control_edit(model, entry, request)?;
        Ok(V4Plan::Request(Box::new(request)))
    }
}
