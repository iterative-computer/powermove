use crate::view::{array, text};
use crate::{Inspector, InspectorError, PropertyId};
use pm_kernel::commands::{
    comps::{CompCommand, CompPatch},
    keyframes::{EaseSpec, ReplaceKeyframes},
    layers::{LayerCommand, LayerPatch},
    properties::{KeyMode, SetProperty},
};
use pm_kernel::{
    Call, Caller, Command, ContentCommand, EditCall, KeyframeCommand, PropertyCommand, Request,
    WriteBody,
};
use pm_model::{Map, Value};
use std::collections::{HashMap, HashSet};

/// Fields are semantic addresses, shared by native inputs and agent adapters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Binding {
    Property(PropertyId),
    Content {
        layer: String,
        field: String,
    },
    /// Layer fields with animated counterparts use Property(l.<field>).
    Layer {
        layer: String,
        field: String,
    },
    Composition(String),
    SceneParameter(String),
}
impl Binding {
    pub fn property_id(&self) -> Option<PropertyId> {
        match self {
            Self::Property(id) => Some(id.clone()),
            Self::Content { layer, field } => Some(PropertyId::new(layer, format!("c.{field}"))),
            Self::Layer { layer, field } => Some(PropertyId::new(
                layer,
                format!("l.{}", pm_kernel::model::layer_storage_key(field)),
            )),
            _ => None,
        }
    }
    pub fn layer_id(&self) -> Option<&str> {
        match self {
            Self::Property(id) => Some(&id.layer),
            Self::Content { layer, .. } | Self::Layer { layer, .. } => Some(layer),
            _ => None,
        }
    }
    fn retarget(&self, layer: &str, path: Option<String>) -> Self {
        match self {
            Self::Property(id) => Self::Property(PropertyId::new(
                layer,
                path.unwrap_or_else(|| id.path.clone()),
            )),
            Self::Content { field, .. } => Self::Content {
                layer: layer.into(),
                field: field.clone(),
            },
            Self::Layer { field, .. } => Self::Layer {
                layer: layer.into(),
                field: field.clone(),
            },
            _ => self.clone(),
        }
    }
}

/// No host services execute synchronously here. The visual host consumes ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceIntent {
    FocusGraph(PropertyId),
    Reveal(Vec<PropertyId>),
    OpenGraph(PropertyId),
    ActivePath {
        layer: String,
        path: String,
        pen: bool,
    },
    ImportSource {
        layer: String,
        kind: String,
    },
    EnsureFont {
        family: String,
    },
    RefreshFonts,
}
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyAction {
    Diamond,
    Stopwatch,
    AddKey,
    Ease(String),
    Expression(Option<String>),
    Reset(Option<Value>),
}

/// Fixed from-start values for one live gesture. Store this until the kernel
/// acknowledges commit/cancel. Selection/time changes cannot retarget a drag.
#[derive(Clone, Debug)]
pub struct EditSession {
    pub(crate) time: f64,
    document: u64,
    owner: Option<pm_kernel::Writer>,
    pub(crate) bindings: Vec<Binding>,
    pub(crate) initial: HashMap<Binding, Value>,
    pub(crate) targets: HashMap<Binding, Vec<Binding>>,
    linked_scale: HashMap<Binding, (Vec<(Binding, f64)>, bool)>,
}
impl Inspector {
    pub fn bound_property(&self, binding: &Binding) -> Option<PropertyId> {
        if let Binding::Content { layer, field } = binding
            && field == "weight"
        {
            return Some(PropertyId::new(layer, self.weight_path(layer)));
        }
        binding.property_id()
    }
    pub(crate) fn translate(
        &self,
        primary: &str,
        target: &str,
        path: &str,
    ) -> Result<Option<String>, InspectorError> {
        let source = self.layer(primary)?;
        let dest = self.layer(target)?;
        if let Some(k) = path.strip_prefix("c.") {
            return Ok(pm_eval::address::can_animate_content(
                self.layer_node(target)?,
                k.as_bytes(),
            )
            .then(|| path.into()));
        }
        if path.starts_with("l.") {
            return Ok((text(&dest, "type") != "audio" || path == "l.on").then(|| path.into()));
        }
        if dest.get("p").and_then(|p| p.get(path)).is_some() {
            return Ok(Some(path.into()));
        }
        if path.starts_with("u.") || path.starts_with("x.") {
            return Ok((text(&source, "type") == text(&dest, "type")
                && (text(&source, "type") != "extension"
                    || source.get("d").and_then(|d| d.get("definition"))
                        == dest.get("d").and_then(|d| d.get("definition"))))
            .then(|| path.into()));
        }
        if ["g.", "mp.", "ta.", "ts."]
            .iter()
            .any(|p| path.starts_with(p))
        {
            return Ok((primary == target).then(|| path.into()));
        }
        if let Some(rest) = path.strip_prefix("m.") {
            let Some((id, key)) = rest.split_once('.') else {
                return Ok(None);
            };
            return Ok(array(source.get("masks"))
                .iter()
                .position(|m| text(m, "id") == id)
                .and_then(|i| array(dest.get("masks")).get(i))
                .map(|m| format!("m.{}.{key}", text(m, "id"))));
        }
        let Some((id, key)) = path.split_once('.') else {
            return Ok(None);
        };
        Ok(array(source.get("fx"))
            .iter()
            .position(|f| text(f, "id") == id)
            .and_then(|i| {
                let a = &array(source.get("fx"))[i];
                let b = array(dest.get("fx")).get(i)?;
                (text(a, "type") == text(b, "type")).then(|| format!("{}.{key}", text(b, "id")))
            }))
    }
    pub(crate) fn binding_targets(
        &self,
        binding: &Binding,
    ) -> Result<Vec<Binding>, InspectorError> {
        self.binding_targets_for(binding, self.primary() == binding.layer_id())
    }
    fn binding_targets_for(
        &self,
        binding: &Binding,
        use_selection: bool,
    ) -> Result<Vec<Binding>, InspectorError> {
        let Some(primary) = binding.layer_id() else {
            return Ok(vec![binding.clone()]);
        };
        self.layer_node(primary)?;
        let selected: Vec<&str> = if use_selection && self.selected.len() > 1
        {
            self.selected.iter().map(String::as_str).collect()
        } else {
            vec![primary]
        };
        let mut out = Vec::new();
        for target in selected {
            if !self.editable(target) {
                continue;
            }
            match binding {
                Binding::Property(id) => {
                    if let Some(path) = if primary == target {
                        Some(id.path.clone())
                    } else {
                        self.translate(primary, target, &id.path)?
                    } {
                        out.push(binding.retarget(target, Some(path)));
                    }
                }
                Binding::Content { field, .. } => {
                    let src = self.layer_node(primary)?;
                    let dst = self.layer_node(target)?;
                    if crate::view::node_text(src, "type") == crate::view::node_text(dst, "type")
                        || (pm_eval::address::can_animate_content(
                            self.layer_node(primary)?,
                            field.as_bytes(),
                        ) && pm_eval::address::can_animate_content(
                            self.layer_node(target)?,
                            field.as_bytes(),
                        ))
                    {
                        if field == "weight" && self.weight_axis(target).is_some() {
                            out.push(Binding::Content {
                                layer: target.into(),
                                field: "fontAxis.wght".into(),
                            });
                        } else {
                            out.push(binding.retarget(target, None));
                        }
                    }
                }
                _ => out.push(binding.retarget(target, None)),
            }
        }
        Ok(out)
    }
    pub(crate) fn read_binding(
        &mut self,
        binding: &Binding,
        time: f64,
    ) -> Result<Value, InspectorError> {
        match binding {
            Binding::Property(id) => self.evaluate(id, time),
            Binding::Content { .. } => {
                match self.evaluate(&self.bound_property(binding).expect("content"), time) {
                    Err(InspectorError::MissingProperty(_)) => Ok(Value::Null),
                    result => result,
                }
            }
            Binding::Layer { layer, field } => {
                let value = self
                    .layer_node(layer)?
                    .get(pm_kernel::model::layer_storage_key(field))
                    .map(pm_model::Node::to_value)
                    .unwrap_or(if field == "continuousRaster" {
                        Value::Bool(false)
                    } else {
                        Value::Null
                    },
                );
                if value.get("kf").is_some() {
                    self.evaluate(
                        &PropertyId::new(layer, format!("l.{}", pm_kernel::model::layer_storage_key(field))),
                        time,
                    )
                } else {
                    Ok(value)
                }
            }
            Binding::Composition(field) => Ok(self.composition_field(match field.as_str() {
                "width" => "w",
                "height" => "h",
                "duration" => "dur",
                _ => field,
            })),
            Binding::SceneParameter(name) => Ok(self
                .composition_field("params")
                .get(name)
                .and_then(|p| p.get("value"))
                .cloned()
                .unwrap_or(Value::Null)),
        }
    }
    /// Absolute typed/select/toggle edit. Numeric selected keys offset from
    /// their evaluated value, exactly as multi-edit.ts:117–140.
    pub fn set(
        &mut self,
        caller: Caller,
        binding: Binding,
        value: Value,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let mut session = self.capture(&[binding], time)?;
        let commands = self.session_commands(&mut session, &[value], false)?;
        self.transaction(caller, commands)
    }
    /// Paired effect coordinates are one batch with independent channel ids.
    pub fn set_many(
        &mut self,
        caller: Caller,
        bindings: &[Binding],
        values: &[Value],
        time: f64,
    ) -> Result<Request, InspectorError> {
        let mut session = self.capture(bindings, time)?;
        let commands = self.session_commands(&mut session, values, false)?;
        self.transaction(caller, commands)
    }
    /// Gives every selected layer its own next value, made from the one it
    /// has: a colour's opacity changes without copying its colour over.
    pub fn set_each(
        &mut self,
        caller: Caller,
        binding: &Binding,
        next: impl Fn(&Value) -> Value,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let session = self.capture(std::slice::from_ref(binding), time)?;
        let mut commands = Vec::new();
        for target in session.targets.get(binding).cloned().unwrap_or_default() {
            if target.layer_id().is_some_and(|id| !self.editable(id)) {
                continue;
            }
            let value = next(&session.initial[&target]);
            commands.extend(self.value_commands(&target, value, time)?);
        }
        self.transaction(caller, commands)
    }
    pub fn begin_edit(
        &mut self,
        caller: Caller,
        bindings: &[Binding],
        time: f64,
    ) -> Result<(EditSession, Request), InspectorError> {
        let mut session = self.capture(bindings, time)?;
        session.owner = Some(caller.writer);
        if session.initial.is_empty() {
            return Err(InspectorError::EmptyEdit);
        }
        Ok((
            session,
            Request::new(
                caller,
                Call::Edit(EditCall::Begin {
                    label: "Edit Content".into(),
                }),
            ),
        ))
    }
    pub fn edit_step(
        &mut self,
        caller: Caller,
        session: &mut EditSession,
        values: &[Value],
    ) -> Result<Request, InspectorError> {
        if session.document != self.published.snapshot.doc_id
            || session.owner != Some(caller.writer)
        {
            return Err(InspectorError::InvalidInput);
        }
        let commands = self.session_commands(session, values, true)?;
        if commands.is_empty() {
            return Err(InspectorError::EmptyEdit);
        }
        let mut commands = commands;
        if caller.origin.is_generated() {
            for command in &mut commands {
                protect_intent(command);
            }
        }
        Ok(Request::new(
            caller,
            Call::Edit(EditCall::Dispatch {
                body: WriteBody::Commands(commands),
            }),
        ))
    }
    pub fn finish_edit(&self, caller: Caller, cancel: bool) -> Request {
        Request::new(
            caller,
            Call::Edit(if cancel {
                EditCall::Cancel
            } else {
                EditCall::Commit { label: None }
            }),
        )
    }
    fn capture(&mut self, bindings: &[Binding], time: f64) -> Result<EditSession, InspectorError> {
        self.capture_with(bindings, time, Self::binding_targets)
    }
    /// A timeline position field can belong to any member of the selection.
    /// Keep its own value as the drag origin while targeting the whole selection.
    pub(crate) fn capture_position_scrub(
        &mut self,
        binding: &Binding,
        time: f64,
    ) -> Result<EditSession, InspectorError> {
        self.capture_with(std::slice::from_ref(binding), time, |model, binding| {
            model.binding_targets_for(binding, true)
        })
    }
    fn capture_with(
        &mut self,
        bindings: &[Binding],
        time: f64,
        resolve: impl Fn(&Self, &Binding) -> Result<Vec<Binding>, InspectorError>,
    ) -> Result<EditSession, InspectorError> {
        if !time.is_finite() || bindings.is_empty() {
            return Err(InspectorError::InvalidInput);
        }
        let mut initial = HashMap::new();
        let mut targets = HashMap::new();
        let mut linked_scale = HashMap::new();
        let mut expanded = bindings.to_vec();
        for binding in bindings {
            if let Binding::Property(id) = binding
                && matches!(id.path.as_str(), "scale.x" | "scale.y" | "scale.z")
            {
                let layer = self.layer_node(&id.layer)?;
                if !matches!(
                    layer.get("scaleLinked").map(pm_model::Node::kind),
                    Some(pm_model::NodeKind::Bool(true))
                ) {
                    continue;
                }
                let three_d = matches!(
                    layer.get("threeD").map(pm_model::Node::kind),
                    Some(pm_model::NodeKind::Bool(true))
                );
                let own = self
                    .read_binding(binding, time)?
                    .as_f64()
                    .ok_or(InspectorError::InvalidInput)?;
                let mut animated = self
                    .property(id)?
                    .is_some_and(|p| !array(p.get("kf")).is_empty());
                let mut others = Vec::new();
                for path in ["scale.x", "scale.y", "scale.z"] {
                    if path == id.path || (path == "scale.z" && !three_d) {
                        continue;
                    }
                    let property = PropertyId::new(&id.layer, path);
                    let Some(channel) = self.property(&property)? else {
                        continue;
                    };
                    let other = Binding::Property(property);
                    if bindings.contains(&other) {
                        continue;
                    }
                    animated |= !array(channel.get("kf")).is_empty();
                    let value = self
                        .read_binding(&other, time)?
                        .as_f64()
                        .ok_or(InspectorError::InvalidInput)?;
                    let ratio = if own.abs() > 1e-8 { value / own } else { 1.0 };
                    expanded.push(other.clone());
                    others.push((other, ratio));
                }
                if !others.is_empty() {
                    linked_scale.insert(binding.clone(), (others, animated));
                }
            }
        }
        for binding in &expanded {
            // A locked primary may still define a shared edit for editable peers.
            initial.insert(binding.clone(), self.read_binding(binding, time)?);
            let captured = resolve(self, binding)?;
            targets.insert(binding.clone(), captured.clone());
            for target in captured {
                initial.insert(target.clone(), self.read_binding(&target, time)?);
            }
        }
        Ok(EditSession {
            time,
            document: self.published.snapshot.doc_id,
            owner: None,
            bindings: bindings.to_vec(),
            initial,
            targets,
            linked_scale,
        })
    }
    pub(crate) fn session_commands(
        &mut self,
        session: &mut EditSession,
        values: &[Value],
        relative: bool,
    ) -> Result<Vec<Command>, InspectorError> {
        if values.len() != session.bindings.len() {
            return Err(InspectorError::InvalidInput);
        }
        let mut commands = Vec::new();
        let mut expanded = Vec::new();
        for (binding, value) in session.bindings.iter().zip(values) {
            let linked = session.linked_scale.get(binding);
            expanded.push((
                binding.clone(),
                value.clone(),
                linked.is_some_and(|(_, animated)| *animated),
            ));
            if let Some((others, animated)) = linked {
                let value = value.as_f64().ok_or(InspectorError::InvalidInput)?;
                for (other, ratio) in others {
                    expanded.push((other.clone(), Value::Number(value * ratio), *animated));
                }
            }
        }
        for (binding, value, force_keyframe) in &expanded {
            // Resolve ids from the gesture's fixed bindings, preserving the
            // original target set even if selection changes mid-gesture.
            let targets = session.targets.get(binding).cloned().unwrap_or_default();
            for target in targets {
                if target.layer_id().is_some_and(|id| !self.editable(id)) {
                    continue;
                }
                let next = if relative {
                    match (
                        value.as_f64(),
                        session.initial.get(binding).and_then(Value::as_f64),
                        session.initial.get(&target).and_then(Value::as_f64),
                    ) {
                        (Some(v), Some(base), Some(own)) => Value::Number(own + (v - base)),
                        _ => value.clone(),
                    }
                } else {
                    value.clone()
                };
                let mut next_commands = self.value_commands(&target, next, session.time)?;
                if *force_keyframe {
                    for command in &mut next_commands {
                        if let Command::Property(PropertyCommand::Set(c)) = command {
                            c.mode = KeyMode::Keyframe;
                        }
                    }
                }
                commands.extend(next_commands);
            }
        }
        Ok(commands)
    }
    fn value_commands(
        &mut self,
        binding: &Binding,
        value: Value,
        time: f64,
    ) -> Result<Vec<Command>, InspectorError> {
        let command = match binding {
            Binding::Property(id) => {
                let mut c = SetProperty::new(&id.layer, &id.path, value, time);
                c.preserve_hand_edits = false;
                c.mark_intent = self
                    .layer_node(&id.layer)?
                    .get("p")
                    .and_then(|p| p.get(&id.path))
                    .is_some();
                PropertyCommand::Set(c).into()
            }
            Binding::Content { layer, field } => {
                let mut patch = Map::new();
                let value = if field == "fontAxis.wght"
                    && value.as_f64().is_some()
                    && self.needs_weight_axis(layer)?
                {
                    crate::content::axis_channel(value)
                } else {
                    value
                };
                patch.insert(field.as_str(), value);
                ContentCommand::Set {
                    layer_id: layer.clone(),
                    patch,
                    time,
                }
                .into()
            }
            Binding::Layer { layer, field } => {
                let mut patch = LayerPatch {
                    time,
                    ..Default::default()
                };
                match field.as_str() {
                    "visible" => patch.visible = Some(boolean(&value)?),
                    "solo" => patch.solo = Some(boolean(&value)?),
                    "threeD" => patch.three_d = Some(boolean(&value)?),
                    "scaleLinked" => patch.scale_linked = Some(boolean(&value)?),
                    "separateDimensions" => patch.separate_dimensions = Some(boolean(&value)?),
                    "motionBlur" => patch.motion_blur = Some(boolean(&value)?),
                    "continuousRaster" => patch.continuous_raster = Some(boolean(&value)?),
                    "color" => patch.color = Some(string(&value)?),
                    "name" => patch.name = Some(string(&value)?),
                    "blend" => patch.blend = Some(string(&value)?),
                    "parent" => {
                        patch.parent = Some(pm_kernel::commands::layers::ParentChange {
                            parent: nullable_string(&value)?,
                            time,
                        })
                    }
                    "matteSource" => patch.matte_source = Some(nullable_string(&value)?),
                    _ => return Err(InspectorError::InvalidInput),
                }
                LayerCommand::Set {
                    layer_id: layer.clone(),
                    patch,
                }
                .into()
            }
            Binding::Composition(field) => {
                let mut patch = CompPatch::default();
                match field.as_str() {
                    "width" => patch.width = Some(numeric(&value)?),
                    "height" => patch.height = Some(numeric(&value)?),
                    "duration" => patch.duration = Some(numeric(&value)?),
                    "fps" => patch.fps = Some(numeric(&value)?),
                    "bg" => {
                        let s = value.as_str().ok_or(InspectorError::InvalidInput)?;
                        if s.len() != 7
                            || !s.starts_with('#')
                            || !s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
                        {
                            return Err(InspectorError::InvalidInput);
                        }
                        patch.background = Some(s.to_owned());
                    }
                    "backgroundFill" => patch.background_fill = Some(value),
                    _ => return Err(InspectorError::InvalidInput),
                }
                CompCommand::Set {
                    patch: Box::new(patch),
                }
                .into()
            }
            Binding::SceneParameter(name) => CompCommand::SetSceneParameter {
                name: name.clone(),
                value,
                label: None,
                control: None,
                min: None,
                max: None,
                options: None,
            }
            .into(),
        };
        Ok(vec![command])
    }
    pub(crate) fn transaction(
        &self,
        caller: Caller,
        mut commands: Vec<Command>,
    ) -> Result<Request, InspectorError> {
        if commands.is_empty() {
            return Err(InspectorError::EmptyEdit);
        }
        if caller.origin.is_generated() {
            for command in &mut commands {
                protect_intent(command);
            }
        }
        Ok(Request::new(
            caller,
            Call::Transact {
                label: None,
                body: WriteBody::Commands(commands),
                expected_revision: Some(self.revision()),
            },
        ))
    }
    /// Full typed command vocabulary for masks, path/text/caption structure,
    /// alignment, parenting and retiming. Kernel validates it atomically.
    pub fn commands(
        &self,
        caller: Caller,
        commands: Vec<Command>,
    ) -> Result<Request, InspectorError> {
        self.transaction(caller, commands)
    }
    /// Every transform value of the selected layers back to its default, in
    /// one step, as the timeline's Reset.
    pub fn reset_transform(&mut self, caller: Caller, time: f64) -> Result<Request, InspectorError> {
        const PATHS: [&str; 13] = [
            "anchor.x", "anchor.y", "anchor.z", "position.x", "position.y", "position.z",
            "scale.x", "scale.y", "scale.z", "rotation", "rotation.x", "rotation.y", "opacity",
        ];
        let layers: Vec<String> = self
            .selected_layers()
            .iter()
            .filter(|id| self.editable(id))
            .cloned()
            .collect();
        let mut commands = Vec::new();
        for layer in layers {
            for path in PATHS {
                let id = PropertyId::new(&layer, path);
                if self.property(&id)?.is_some() {
                    commands.push(
                        PropertyCommand::Reset {
                            layer_id: id.layer,
                            channel: id.path,
                            default: None,
                            time,
                        }
                        .into(),
                    );
                }
            }
        }
        if commands.is_empty() {
            return Err(InspectorError::InvalidInput);
        }
        self.transaction(caller, commands)
    }
    pub fn property_action(
        &mut self,
        caller: Caller,
        ids: &[PropertyId],
        action: PropertyAction,
        time: f64,
    ) -> Result<Request, InspectorError> {
        let mut targets = Vec::new();
        let mut seen = HashSet::new();
        for id in ids {
            for b in self.binding_targets(&Binding::Property(id.clone()))? {
                if let Binding::Property(id) = b
                    && seen.insert(id.clone())
                {
                    targets.push(id);
                }
            }
        }
        self.property_action_targets(caller, ids, targets, action, time)
    }
    pub(crate) fn property_action_targets(
        &mut self,
        caller: Caller,
        ids: &[PropertyId],
        targets: Vec<PropertyId>,
        action: PropertyAction,
        time: f64,
    ) -> Result<Request, InspectorError> {
        if !time.is_finite() {
            return Err(InspectorError::InvalidInput);
        }
        let mut commands = Vec::new();
        let remove = !targets.is_empty()
            && targets
                .iter()
                .all(|id| self.key_at(id, time).ok().flatten().is_some());
        let disable = ids.iter().any(|id| {
            self.property(id)
                .ok()
                .flatten()
                .is_some_and(|p| !array(p.get("kf")).is_empty())
        });
        for id in targets {
            if id.path == "c.fontAxis.wght" && self.needs_weight_axis(&id.layer)? {
                let value = self.evaluate(&id, time)?;
                commands.extend(self.value_commands(
                    &Binding::Content {
                        layer: id.layer.clone(),
                        field: "fontAxis.wght".into(),
                    },
                    value,
                    time,
                )?);
            }
            match &action {
                PropertyAction::Diamond if remove => {
                    if let Some(k) = self.key_at(&id, time)? {
                        commands.push(
                            KeyframeCommand::DeleteAt {
                                key_ids: vec![text(&k, "i").into()],
                                time,
                            }
                            .into(),
                        );
                    }
                }
                PropertyAction::Diamond | PropertyAction::AddKey => {
                    if self.key_at(&id, time)?.is_none() {
                        commands.push(
                            KeyframeCommand::Add {
                                layer_id: id.layer.clone(),
                                channel: id.path.clone(),
                                time,
                                key_id: pm_kernel::new_id("k"),
                                value: Some(self.evaluate(&id, time)?),
                            }
                            .into(),
                        );
                    }
                }
                PropertyAction::Stopwatch => {
                    let value = self.evaluate(&id, time)?;
                    if disable {
                        commands.push(replace(&id, time, None));
                    }
                    let mut c = SetProperty::new(&id.layer, &id.path, value, time);
                    c.mode = if disable {
                        KeyMode::Static
                    } else {
                        KeyMode::Keyframe
                    };
                    c.preserve_hand_edits = false;
                    commands.push(PropertyCommand::Set(c).into());
                }
                PropertyAction::Expression(expression) => commands.push(
                    PropertyCommand::SetExpression {
                        layer_id: id.layer.clone(),
                        channel: id.path.clone(),
                        expression: expression
                            .as_ref()
                            .map(|e| e.trim().to_owned())
                            .filter(|e| !e.is_empty()),
                    }
                    .into(),
                ),
                PropertyAction::Ease(preset) => {
                    if ![
                        "power",
                        "linear",
                        "easeInOut",
                        "expoOut",
                        "backOut",
                        "glide",
                        "snap",
                    ]
                    .contains(&preset.as_str())
                    {
                        return Err(InspectorError::InvalidInput);
                    }
                    let keys = self
                        .property(&id)?
                        .map(|p| {
                            array(p.get("kf"))
                                .iter()
                                .map(|k| text(k, "i").into())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    // The kernel caps SetEasing to 1000 ids per command.
                    for chunk in keys.chunks(1000) {
                        commands.push(
                            KeyframeCommand::SetEasing {
                                key_ids: chunk.to_vec(),
                                curve: EaseSpec::Preset(preset.clone()),
                            }
                            .into(),
                        );
                    }
                }
                PropertyAction::Reset(default) => {
                    let default = default
                        .clone()
                        .or_else(|| self.effect_parameter_default(&id).ok().flatten());
                    commands.push(
                        PropertyCommand::Reset {
                            layer_id: id.layer.clone(),
                            channel: id.path.clone(),
                            default,
                            time,
                        }
                        .into(),
                    );
                }
            }
        }
        self.transaction(caller, commands)
    }
    fn effect_parameter_default(&self, id: &PropertyId) -> Result<Option<Value>, InspectorError> {
        let layer = self.layer(&id.layer)?;
        if let Some(key) = id.path.strip_prefix("x.") {
            let definition = layer
                .get("d")
                .map(|d| text(d, "definition"))
                .unwrap_or_default();
            let Some(param) = self.layer_param(definition, key) else {
                return Ok(None);
            };
            if let Some((width, factor)) = param.default_from {
                // As main: the layer's own size, else the composition's.
                let field = if width { "w" } else { "h" };
                let positive = |v: Option<&Value>| {
                    v.and_then(|v| v.get("v").or(Some(v)))
                        .and_then(Value::as_f64)
                        .filter(|n| n.is_finite() && *n > 0.)
                };
                let size = positive(layer.get("d").and_then(|d| d.get(field)))
                    .or_else(|| positive(Some(&self.composition_field(field))))
                    .unwrap_or(1.);
                let value = size * factor;
                if value.is_finite() {
                    return Ok(Some(Value::from(value)));
                }
            }
            return Ok(param.default.clone());
        }
        if let Some((effect, key)) = id.path.split_once('.') {
            let effect = array(layer.get("fx"))
                .iter()
                .find(|f| text(f, "id") == effect);
            if let Some(effect) = effect {
                return Ok(self
                    .definitions
                    .get(text(effect, "type"))
                    .and_then(|d| d.params.iter().find(|p| p.key == key))
                    .map(|p| p.default.clone()));
            }
        }
        Ok(None)
    }
}
fn replace(id: &PropertyId, time: f64, expression: Option<Option<String>>) -> Command {
    KeyframeCommand::Replace(Box::new(ReplaceKeyframes {
        layer_id: id.layer.clone(),
        channel: id.path.clone(),
        keyframes: vec![],
        replace: true,
        expression,
        preserve_hand_edits: false,
        time,
    }))
    .into()
}
fn numeric(v: &Value) -> Result<f64, InspectorError> {
    v.as_f64()
        .filter(|n| n.is_finite())
        .ok_or(InspectorError::InvalidInput)
}
fn boolean(v: &Value) -> Result<bool, InspectorError> {
    v.as_bool().ok_or(InspectorError::InvalidInput)
}
fn string(v: &Value) -> Result<String, InspectorError> {
    v.as_str()
        .map(str::to_owned)
        .ok_or(InspectorError::InvalidInput)
}
fn nullable_string(v: &Value) -> Result<Option<String>, InspectorError> {
    if v.is_null() {
        Ok(None)
    } else {
        string(v).map(Some)
    }
}
fn protect_intent(command: &mut Command) {
    match command {
        Command::Property(PropertyCommand::Set(c)) => {
            c.preserve_hand_edits = true;
            c.mark_intent = false;
        }
        Command::Keyframe(KeyframeCommand::Replace(c)) => c.preserve_hand_edits = true,
        _ => {}
    }
}
