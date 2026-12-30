//! Thin v4 control adapter. Rust retains selection, timing, history and UI state.
//! Platform hit testing, native fields and rendering are explicit host work.
use crate::tracks::{Area, Layout};
use crate::{
    ClientError, GraphDisplay, HostEffect, KeyInput, LayerSwitch, ModelError, Modifiers, Plan,
    PropertyFacts, RowId, TimelineClient, TimelineMode, resolve_key,
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
pub enum Error {
    InvalidIntent(&'static str),
    MissingHost(&'static str),
    Model(ModelError),
    Client(ClientError),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error {
    /// What to tell the person when the project itself refused the edit; the
    /// rest are a control's own mistakes, for the log.
    pub fn refusal(&self) -> Option<String> {
        match self {
            Self::Client(
                e @ (ClientError::Kernel(_)
                | ClientError::Rejected(_)
                | ClientError::DocumentChanged),
            ) => Some(e.to_string()),
            _ => None,
        }
    }
}
impl std::error::Error for Error {}
impl From<ModelError> for Error {
    fn from(value: ModelError) -> Self {
        Self::Model(value)
    }
}
impl From<ClientError> for Error {
    fn from(value: ClientError) -> Self {
        Self::Client(value)
    }
}

/// Native transport time and monotonic reveal time, supplied by the application.
/// Shell must arbitrate extension shortcuts and text ownership before admitting
/// key events. Coordinates never become authored times in this adapter.
pub struct Context<'a> {
    pub time: f64,
    pub expected_document: u64,
    /// The document may move on before the command runs (an agent edits, a drag
    /// is saved): what it is on is found again by its id. Only a command on a
    /// lane, which is named by its place, needs the revision it was made on.
    pub expected_revision: u64,
    pub millis: u64,
    pub in_field: bool,
    pub keys_admitted: bool,
    pub property_facts: &'a PropertyFacts,
}

/// Timecode typed in the timeline header: `HH:MM:SS:FF` with any leading fields
/// omitted, or a bare frame count. The inverse of the header, which counts
/// whole seconds of the nominal rate (30 at 29.97), so typed text lands on the
/// frame it names.
pub fn parse_timecode(text: &str, fps: f64) -> Option<f64> {
    let fields: Vec<f64> = text
        .trim()
        .split([':', ';', '.'])
        .map(|field| field.parse::<u32>().ok().map(f64::from))
        .collect::<Option<_>>()?;
    let (frames, seconds) = fields.split_last()?;
    let seconds = seconds.iter().fold(0., |sum, field| sum * 60. + field);
    let nominal = fps.round().max(1.);
    (fps > 0.).then(|| (seconds * nominal + frames) / fps)
}
/// Collision-free stable IDs, even when imported layer IDs contain punctuation.
pub fn row_id(row: &RowId) -> String {
    match row {
        RowId::Effect { layer_id, effect } => serde_json::to_string(&("effect", layer_id, effect)),
        RowId::Path { layer_id, path } => serde_json::to_string(&("path", layer_id, path)),
        RowId::Animator { layer_id, animator } => serde_json::to_string(&("animator", layer_id, animator)),
        RowId::Text(id) => serde_json::to_string(&("text", id)),
        RowId::Transform(id) => serde_json::to_string(&("transform", id)),
        RowId::Section { layer_id, section } => serde_json::to_string(&("section", layer_id, section)),
        RowId::Layer(id) => serde_json::to_string(&("layer", id)),
        RowId::Property { layer_id, channel } => {
            serde_json::to_string(&("property", layer_id, channel))
        }
    }
    .expect("row identifiers contain only strings")
}
pub fn parse_row(id: &str) -> Result<RowId, Error> {
    let parts: Vec<String> =
        serde_json::from_str(id).map_err(|_| Error::InvalidIntent("row id"))?;
    match parts.as_slice() {
        [kind, layer, animator] if kind == "animator" && !layer.is_empty() && !animator.is_empty() =>
            Ok(RowId::Animator { layer_id: layer.clone(), animator: animator.clone() }),
        [kind, id] if kind == "text" && !id.is_empty() => Ok(RowId::Text(id.clone())),
        [kind, id] if kind == "transform" && !id.is_empty() => Ok(RowId::Transform(id.clone())),
        [kind, layer, section] if kind == "section" && !layer.is_empty() && !section.is_empty() =>
            Ok(RowId::Section { layer_id: layer.clone(), section: section.clone() }),
        [kind, id] if kind == "layer" && !id.is_empty() => Ok(RowId::Layer(id.clone())),
        [kind, layer_id, channel]
            if kind == "property" && !layer_id.is_empty() && !channel.is_empty() =>
        {
            Ok(RowId::Property {
                layer_id: layer_id.clone(),
                channel: channel.clone(),
            })
        }
        [kind, layer_id, effect]
            if kind == "effect" && !layer_id.is_empty() && !effect.is_empty() =>
        {
            Ok(RowId::Effect {
                layer_id: layer_id.clone(),
                effect: effect.clone(),
            })
        }
        [kind, layer_id, path] if kind == "path" && !layer_id.is_empty() && !path.is_empty() => {
            Ok(RowId::Path {
                layer_id: layer_id.clone(),
                path: path.clone(),
            })
        }
        _ => Err(Error::InvalidIntent("row id")),
    }
}
/// The app commands the timeline's empty state offers (v1's buttons).
pub const RUN_COMMANDS: [&str; 5] = ["newText", "newShape", "newSolid", "newNull", "import"];

fn string<'a>(v: &'a Value, key: &'static str) -> Result<&'a str, Error> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or(Error::InvalidIntent(key))
}
fn boolean(v: &Value, key: &'static str) -> Result<bool, Error> {
    v.get(key)
        .and_then(Value::as_bool)
        .ok_or(Error::InvalidIntent(key))
}
fn modifiers(v: &Value) -> Result<Modifiers, Error> {
    let flag = |key| match v.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(Error::InvalidIntent("modifiers")),
    };
    Ok(Modifiers {
        shift: flag("shiftKey")?,
        alt: flag("altKey")?,
        meta: flag("metaKey")?,
        control: flag("ctrlKey")?,
    })
}
/// `["track", area, lane]` (see `track_window`).
pub fn parse_track_row(id: &str) -> Option<(crate::tracks::Area, usize)> {
    use crate::tracks::Area;
    let parts: Vec<Value> = serde_json::from_str(id).ok()?;
    match parts.as_slice() {
        [kind, area, lane] if kind.as_str() == Some("track") => {
            let area = match area.as_str()? {
                "Video" => Area::Video,
                "Audio" => Area::Audio,
                "Captions" => Area::Captions,
                _ => return None,
            };
            Some((area, usize::try_from(lane.as_u64()?).ok()?))
        }
        _ => None,
    }
}
fn track_row(intent: &Value) -> Option<(crate::tracks::Area, usize)> {
    parse_track_row(intent.get("id")?.as_str()?)
}
/// Whether the command names a lane, by its place among the others.
fn on_lane(intent: &Value) -> bool {
    intent.get("tracks").is_some()
        || track_row(intent).is_some()
        || linked_row(intent).is_some()
}
fn linked_row(intent: &Value) -> Option<usize> {
    crate::tracks::parse_linked_row(intent.get("id")?.as_str()?)
}
fn layer_row(intent: &Value) -> Result<String, Error> {
    match parse_row(string(intent, "id")?)? {
        RowId::Layer(id) => Ok(id),
        _ => Err(Error::InvalidIntent("layer row")),
    }
}
fn key_name(key: &str) -> String {
    match key {
        " " => "space".into(),
        "ArrowLeft" => "left".into(),
        "ArrowRight" => "right".into(),
        "ArrowUp" => "up".into(),
        "ArrowDown" => "down".into(),
        other => other.to_lowercase(),
    }
}

/// Native control actions, invoked only on the worker. Returned HostEffects
/// require real host execution/acknowledgement before resolving the JS act call.
/// Missing host work is an error, never a success-shaped placeholder.
pub async fn dispatch(
    client: &mut TimelineClient,
    intent: &Value,
    context: &Context<'_>,
) -> Result<Vec<HostEffect>, Error> {
    if !context.time.is_finite() {
        return Err(Error::InvalidIntent("time"));
    }
    client.sync()?;
    if client.model.index.doc_id != context.expected_document {
        return Err(Error::InvalidIntent("stale native surface"));
    }
    if on_lane(intent) && client.model.index.revision != context.expected_revision {
        return Err(ClientError::DocumentChanged.into());
    }
    if let Some(effects) = crate::v4_actions::dispatch(client, intent, context).await? {
        return Ok(effects);
    }
    let action = string(intent, "type")?;
    let plan = match action {
        "play" => client.model.command(
            "play",
            context.time,
            None,
            false,
            context.millis,
            context.property_facts,
        )?,
        // The shell's word on whether the timeline holds the keyboard.
        "panelFocus" => {
            client.model.panel_blurred = !boolean(intent, "focused")?;
            Plan::default()
        }
        "columns" => {
            client.model.visible_columns = match intent.get("columns") {
                Some(Value::Null) => None,
                Some(Value::Array(ids)) => {
                    let mut columns = Vec::new();
                    for id in ids {
                        let id = id.as_str().ok_or(Error::InvalidIntent("column"))?;
                        if !matches!(id, "visibility" | "solo" | "lock" | "effects" | "motionBlur"
                            | "threeD" | "parent" | "label" | "blendMode" | "matte" | "audio"
                            | "shy" | "duration" | "inOut") {
                            return Err(Error::InvalidIntent("column"));
                        }
                        if !columns.iter().any(|name| name == id) {
                            columns.push(id.to_owned());
                        }
                    }
                    Some(columns)
                }
                _ => return Err(Error::InvalidIntent("columns")),
            };
            Plan::default()
        }
        "mode" => {
            client.model.mode = match string(intent, "mode")? {
                "Layers" => TimelineMode::Layers,
                "Tracks" => TimelineMode::Tracks,
                _ => return Err(Error::InvalidIntent("mode")),
            };
            client.model.rebuild_rows();
            Plan::default()
        }
        "view" => {
            client.model.graph_display = match string(intent, "view")? {
                "DopeSheet" => GraphDisplay::DopeSheet,
                "Combined" => GraphDisplay::Combined,
                "Graph" => GraphDisplay::Graph,
                _ => return Err(Error::InvalidIntent("view")),
            };
            Plan::default()
        }
        // v1–3's `timeline.graph = shown`: the graph shown or not, keeping a
        // combined view, whatever it was.
        "graph" => {
            if !boolean(intent, "shown")? {
                client.model.graph_display = GraphDisplay::DopeSheet;
            } else if client.model.graph_display == GraphDisplay::DopeSheet {
                client.model.graph_display = GraphDisplay::Graph;
            }
            Plan::default()
        }
        "snap" => {
            client.model.track_snap_disabled = !client.model.track_snap_disabled;
            Plan::default()
        }
        "hideShy" => {
            client.model.hide_shy = !client.model.hide_shy;
            client.model.rebuild_rows();
            Plan::default()
        }
        "selectRow" if linked_row(intent).is_some() => {
            let n = linked_row(intent).expect("checked");
            let m = modifiers(
                intent
                    .get("modifiers")
                    .ok_or(Error::InvalidIntent("modifiers"))?,
            )?;
            client.model.linked_select(n, m)
        }
        "disclosure" if linked_row(intent).is_some() => Plan::default(),
        "switch" if linked_row(intent).is_some() => {
            let n = linked_row(intent).expect("checked");
            client.model.linked_switch(n, string(intent, "name")?, context.time)?
        }
        "selectRow" if track_row(intent).is_some() => {
            let (area, lane) = track_row(intent).expect("checked");
            let m = modifiers(
                intent
                    .get("modifiers")
                    .ok_or(Error::InvalidIntent("modifiers"))?,
            )?;
            client.model.track_select(area, lane, m)
        }
        "selectRow" => {
            let row = parse_row(string(intent, "id")?)?;
            if client.model.row_position(&row).is_none() {
                return Err(ModelError::HiddenRow.into());
            }
            let m = modifiers(
                intent
                    .get("modifiers")
                    .ok_or(Error::InvalidIntent("modifiers"))?,
            )?;
            let calls = match row {
                RowId::Animator { .. } | RowId::Text(_) | RowId::Transform(_) | RowId::Section { .. } | RowId::Effect { .. } | RowId::Path { .. } => {
                    return Err(Error::InvalidIntent("section row"));
                }
                RowId::Layer(id) => {
                    if client.model.mode == TimelineMode::Tracks {
                        client.model.select_track_layer(&id, m)?.0
                    } else {
                        client.model.select_layer(&id, m)?
                    }
                }
                RowId::Property { layer_id, channel } => {
                    client.model.key_selection_active = false;
                    client.model.graph_focus = Some((layer_id.clone(), channel.clone()));
                    vec![
                        pm_kernel::SelectionCall::Batch(vec![
                            pm_kernel::SelectionCall::Layers {
                                ids: vec![
                                    client
                                        .model
                                        .control_row(&layer_id, &channel)
                                        .map_or(layer_id, |(group, _)| group.clone()),
                                ],
                                add: m.command() || m.shift,
                            },
                            pm_kernel::SelectionCall::Channel(Some(channel)),
                        ])
                        .user()
                        .into(),
                    ]
                }
            };
            Plan {
                calls,
                ..Plan::default()
            }
        }

        // A track header's chevron is the layer rows' disclosure on a lane.
        "disclosure" if track_row(intent).is_some() => {
            let (area, lane) = track_row(intent).expect("checked");
            let open = boolean(intent, "open")?;
            if intent.get("all").and_then(Value::as_bool) == Some(true) {
                client.model.disclose_all_tracks(open);
            } else {
                client.model.disclose_track(area, lane, open);
            }
            Plan::default()
        }
        "animatorDisclosure" => {
            client.model.set_animator_open(string(intent, "layer")?, string(intent, "animator")?, boolean(intent, "open")?)?;
            Plan::default()
        }
        "textDisclosure" => {
            client.model.set_text_open(string(intent, "layer")?, boolean(intent, "open")?)?;
            Plan::default()
        }
        "resetTransform" => {
            let id = string(intent, "layer")?;
            if client.model.row_position(&RowId::Transform(id.into())).is_none() {
                return Err(ModelError::HiddenRow.into());
            }
            let layer = client.model.index.layer(id).ok_or(ModelError::UnknownId(id.into()))?;
            if layer.effectively_locked {
                return Err(ModelError::Locked(id.into()).into());
            }
            let commands = layer.channels().iter()
                .filter(|c| crate::TimelineModel::basic_transform(&c.path) && layer.channel_available(&c.path))
                .map(|c| pm_kernel::PropertyCommand::Reset {
                    layer_id: id.into(), channel: c.path.clone(), default: None, time: context.time,
                }.into()).collect();
            Plan::edit(commands, client.model.index.revision)
        }
        "sectionDisclosure" => {
            client.model.set_section_open(string(intent, "layer")?, string(intent, "section")?, boolean(intent, "open")?)?;
            Plan::default()
        }
        "transformDisclosure" => {
            client.model.set_transform_open(string(intent, "layer")?, boolean(intent, "open")?)?;
            Plan::default()
        }
        "disclosure" => {
            let id = layer_row(intent)?;
            let open = boolean(intent, "open")?;
            if intent.get("all").and_then(Value::as_bool) == Some(true) {
                let ids: Vec<_> = client
                    .model
                    .index
                    .layers
                    .iter()
                    .filter(|layer| client.model.layer_disclosable(&layer.id))
                    .map(|layer| layer.id.clone())
                    .collect();
                for id in ids {
                    client.model.set_disclosure(&id, open)?;
                }
                client.model.rebuild_rows();
            } else if open != client.model.layer_expanded(&id)
                && client.model.layer_disclosable(&id)
            {
                client.model.toggle_disclosure(&id)?;
            }
            Plan::default()
        }
        // A track row's switches (Tracks mode) act on every clip on its lane.
        "switch" if track_row(intent).is_some() => {
            let (area, lane) = track_row(intent).expect("checked");
            client
                .model
                .track_switch(area, lane, string(intent, "name")?, context.time)?
        }
        "switch" => {
            let id = layer_row(intent)?;
            match string(intent, "name")? {
                "visibility" => client.model.switch(&id, LayerSwitch::Visible)?,
                "lock" => client.model.switch(&id, LayerSwitch::Locked)?,
                "solo" => client.model.switch(&id, LayerSwitch::Solo)?,
                "shy" => client.model.switch(&id, LayerSwitch::Shy)?,
                "threeD" => client.model.switch_at(&id, LayerSwitch::ThreeD, context.time)?,
                "mute" | "audio" => client.model.mute(&id, context.time)?,
                "effects" => client.model.toggle_effects(&id, context.time)?,
                "matte" => {
                    let source = match intent.get("source") {
                        Some(Value::Null) => None,
                        _ => Some(string(intent, "source")?.to_owned()),
                    };
                    client.model.set_matte_source(&id, source, context.time)?
                }
                "motionBlur" => client.model.toggle_motion_blur(&id, context.time)?,
                "blendMode" => client.model.cycle_blend_mode(&id, context.time)?,
                "labelColor" => client.model.cycle_label_color(&id)?,
                _ => return Err(Error::InvalidIntent("switch")),
            }
        }
        "setName" => {
            let draft = crate::Draft::Name {
                layer_id: layer_row(intent)?,
                text: string(intent, "name")?.to_owned(),
            };
            draft.finish(true, client.model.index.revision)
        }
        "seek" => {
            let time = intent
                .get("time")
                .and_then(Value::as_f64)
                .filter(|t| t.is_finite())
                .ok_or(Error::InvalidIntent("time"))?;
            return Ok(vec![HostEffect::Seek(
                time.clamp(0., client.model.index.duration),
            )]);
        }
        "graphMenu" => {
            // The curves shown decide what the menu offers (Merge wants two).
            let series = client.model.graph_series().0.len();
            client.model.menu_action(
                &crate::Context::Graph { series },
                string(intent, "action")?,
                context.time,
            )?
        }
        "openLayer" => {
            let id = layer_row(intent)?;
            let layer = client
                .model
                .index
                .layer(&id)
                .ok_or_else(|| ModelError::UnknownId(id.clone()))?;
            if layer.kind == "precomp" {
                if let Some(comp) = layer.comp.clone() {
                    Plan {
                        effects: vec![HostEffect::OpenComposition(comp)],
                        ..Plan::default()
                    }
                } else {
                    Plan::default()
                }
            } else if layer.kind == "group" {
                client.model.set_focused_group(Some(id))?;
                Plan {
                    calls: vec![
                        pm_kernel::SelectionCall::Layers {
                            ids: Vec::new(),
                            add: false,
                        }
                        .user()
                        .into(),
                    ],
                    ..Plan::default()
                }
            } else {
                Plan::default()
            }
        }
        "tab" if !boolean(intent, "close")? => {
            let id = string(intent, "id")?;
            if let Some(group_id) = id.strip_prefix("group:") {
                client.model.set_focused_group(Some(group_id.to_owned()))?;
                Plan {
                    calls: vec![
                        pm_kernel::SelectionCall::Layers {
                            ids: Vec::new(),
                            add: false,
                        }
                        .user()
                        .into(),
                    ],
                    ..Plan::default()
                }
            } else {
                let mut calls = Vec::new();
                if client.model.active_focused_group().is_some() {
                    client.model.set_focused_group(None)?;
                    calls.push(
                        pm_kernel::SelectionCall::Layers {
                            ids: Vec::new(),
                            add: false,
                        }
                        .user()
                        .into(),
                    );
                }
                let active = client
                    .model
                    .index
                    .comp_id
                    .as_deref()
                    .unwrap_or("root");
                let effects = if id != active {
                    vec![HostEffect::OpenComposition(id.to_owned())]
                } else {
                    Vec::new()
                };
                Plan {
                    calls,
                    effects,
                    ..Plan::default()
                }
            }
        }
        "tab" if boolean(intent, "close")? && string(intent, "id")?.starts_with("group:") => {
            let id = string(intent, "id")?;
            let group_id = id.strip_prefix("group:").unwrap();
            let parent = client
                .model
                .index
                .layer(group_id)
                .and_then(|l| l.group.clone());
            client.model.set_focused_group(parent)?;
            Plan {
                calls: vec![
                    pm_kernel::SelectionCall::Layers {
                        ids: Vec::new(),
                        add: false,
                    }
                    .user()
                    .into(),
                ],
                ..Plan::default()
            }
        }
        "propertyValue" => {
            let layer = string(intent, "layer")?;
            let path = string(intent, "path")?;
            let value = intent["value"]
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or(Error::InvalidIntent("value"))?;
            let targets = client.model.property_targets(layer, &[path.to_owned()])?;
            let published = client
                .kernel
                .published(&client.project)
                .ok_or(Error::MissingHost("project"))?;
            let mut mirror = pm_kernel::QueryMirror::new(&published);
            let mut commands = Vec::new();
            for (layer, path) in targets {
                let evaluated =
                    |mirror: &mut pm_kernel::QueryMirror, path: &str| -> Result<f64, Error> {
                        mirror
                            .queries()
                            .evaluate(
                                client.model.index.comp_id.as_deref(),
                                &layer,
                                path,
                                context.time,
                            )
                            .map_err(|_| Error::MissingHost("evaluated property"))?
                            .as_f64()
                            .ok_or(Error::InvalidIntent("numeric property"))
                    };
                let baseline = evaluated(&mut mirror, &path)?;
                if matches!(path.as_str(), "scale.x" | "scale.y" | "scale.z") {
                    let three_d = client
                        .model
                        .index
                        .layer(&layer)
                        .is_some_and(|l| l.three_d);
                    let mut peers = Vec::new();
                    for paired in ["scale.x", "scale.y", "scale.z"] {
                        if paired == path || (paired == "scale.z" && !three_d) {
                            continue;
                        }
                        if client.model.index.channel(&layer, paired).is_none() {
                            continue;
                        }
                        peers.push((paired, evaluated(&mut mirror, paired)?));
                    }
                    for call in client
                        .model
                        .scale_values(&layer, &path, value, context.time, baseline, &peers)?
                        .calls
                    {
                        if let pm_kernel::Call::Transact {
                            body: pm_kernel::WriteBody::Commands(c),
                            ..
                        } = call
                        {
                            commands.extend(c);
                        }
                    }
                } else {
                    let mut set = pm_kernel::commands::properties::SetProperty::new(
                        &layer,
                        &path,
                        pm_model::Value::Number(value),
                        context.time,
                    );
                    set.preserve_hand_edits = false;
                    commands.push(pm_kernel::PropertyCommand::Set(set).into());
                }
            }
            Plan::edit(commands, client.model.index.revision)
        }
        "stopwatch" | "keyToggle" => {
            let layer = string(intent, "layer")?;
            let path = string(intent, "path")?;
            let paths = client
                .model
                .track_channels(layer, path)
                .iter()
                .map(|c| c.path.clone())
                .collect::<Vec<_>>();
            if paths.is_empty() {
                return Err(ModelError::UnknownId(path.into()).into());
            }
            let targets = client.model.property_targets(layer, &paths)?;
            if targets.is_empty() {
                return Err(ModelError::Locked(layer.into()).into());
            }
            let mut plan = if action == "stopwatch" {
                client.model.property_stopwatch(&targets, context.time)?
            } else {
                client.model.property_diamond(&targets, context.time)?
            };
            let focus = focus_property(client, layer, path);
            plan.calls.splice(0..0, focus);
            plan
        }
        "adjacentKey" => {
            let layer = string(intent, "layer")?;
            let path = string(intent, "path")?;
            if client.model.track_channels(layer, path).is_empty() {
                return Err(ModelError::UnknownId(path.into()).into());
            }
            let direction = match string(intent, "direction")? {
                "previous" => -1,
                "next" => 1,
                _ => return Err(Error::InvalidIntent("direction")),
            };
            let effects = client
                .model
                .adjacent_key(direction, context.time, Some((layer, path)))
                .map(HostEffect::Seek)
                .into_iter()
                .collect();
            Plan {
                calls: focus_property(client, layer, path),
                effects,
                ..Plan::default()
            }
        }
        "scaleLink" => {
            let id = string(intent, "layer")?;
            let layer = client
                .model
                .index
                .layer(id)
                .ok_or_else(|| ModelError::UnknownId(id.into()))?;
            client.model.scale_link(id, !layer.scale_linked)
        }
        "keyDown" => {
            if !context.keys_admitted {
                return Err(Error::MissingHost("shell shortcut arbitration"));
            }
            let event = intent.get("event").ok_or(Error::InvalidIntent("event"))?;
            let key = key_name(string(event, "key")?);
            let m = modifiers(event)?;
            let repeat = match event.get("repeat") {
                None => false,
                Some(Value::Bool(v)) => *v,
                _ => return Err(Error::InvalidIntent("repeat")),
            };
            if key == "escape" && client.active_drag().is_some() {
                client.finish_drag(false).await?;
                return Ok(Vec::new());
            }
            let shortcut = resolve_key(&KeyInput {
                key: &key,
                modifiers: m,
                repeat,
                in_field: context.in_field,
            })
            .ok_or(Error::MissingHost(
                "local focus/field or unclaimed key routing",
            ))?;
            // View/reveal commands are UI state; authored edits stay in the kernel.
            client.model.command(
                shortcut.command,
                context.time,
                shortcut.frames,
                shortcut.shift_reveal,
                context.millis,
                context.property_facts,
            )?
        }
        "import" => Plan {
            effects: vec![client.model.import_drop(context.time, None, false)?],
            ..Plan::default()
        },
        // The empty composition's buttons run the app's own commands, as
        // v1's did; only these.
        "run" => {
            let command = string(intent, "command")?;
            if !RUN_COMMANDS.contains(&command) {
                return Err(Error::InvalidIntent("command"));
            }
            Plan {
                effects: vec![HostEffect::Run(command.into())],
                ..Plan::default()
            }
        }
        "tab" => return Err(Error::MissingHost("composition tab closing")),
        // Pointer gestures on tracks run in the native surface, never through V8.
        _ => return Err(Error::InvalidIntent("action")),
    };
    let effects = client.dispatch(plan).await?;
    // Whatever changed the view (a key toggling the mode too) publishes it.
    if let Err(error) = client.publish_view().await {
        if let Some(published) = client.kernel.published(&client.project) {
            client.model.restore_ui(&published.ui_state);
        }
        return Err(error.into());
    }
    Ok(effects)
}

/// Rows and authored labels for a native presentation/kit adapter.
/// A native presenter supplies units, readouts, timecode and media readiness.
/// Ordinal windows use exactly one viewport of overscan on each side.
pub fn window(client: &mut TimelineClient, first: usize, visible: usize) -> Result<Value, Error> {
    if visible == 0 {
        return Err(Error::InvalidIntent("visible rows"));
    }
    client.sync()?;
    project_window(&client.model, first, visible)
}

/// Project a model already synchronized to one immutable publication. Native
/// presenters use this with evaluator/readout facts from that same publication;
/// another actor publication cannot mix two document revisions in one frame.
pub fn project_window(
    model: &crate::TimelineModel,
    first: usize,
    visible: usize,
) -> Result<Value, Error> {
    if visible == 0 {
        return Err(Error::InvalidIntent("visible rows"));
    }
    if model.mode == TimelineMode::Tracks {
        return track_window(model, first, visible);
    }
    let window = model.window(first, visible, visible);
    let selected = model
        .selection
        .layers()
        .iter()
        .collect::<std::collections::HashSet<_>>();
    let rows = window
        .rows
        .iter()
        .map(|row| {
            let mut value;
            match &row.id {
                RowId::Path { layer_id, path } => return path_heading(model, row, layer_id, path),
                RowId::Animator { layer_id, animator } => {
                    let layer = model.index.layer(layer_id).ok_or(ModelError::HiddenRow)?;
                    let a = layer.text_animators().iter().find(|a|
                        crate::snapshot::string(a.get("id")).as_ref() == Some(animator)).ok_or(ModelError::HiddenRow)?;
                    let key = (layer_id.clone(), animator.clone());
                    let duration = crate::snapshot::number(a.get("p").and_then(|p| p.get("duration")).and_then(|p| p.get("v")));
                    value = json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "heading",
                        "layer": layer_id, "label": crate::snapshot::string(a.get("name")).unwrap_or_else(|| "Animator".into()),
                        "selected": false, "locked": layer.effectively_locked, "animator": animator,
                        "animatorOpen": model.reveal.open_animators.contains(&key),
                        "activeAnimator": model.reveal.active_animator.as_ref() == Some(&key),
                        "duration": duration, "mode": crate::snapshot::string(a.get("mode")),
                    });
                }
                RowId::Text(layer) => {
                    value = json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "heading",
                        "layer": layer, "label": "Text", "selected": false,
                        "locked": model.index.layer(layer).is_some_and(|l| l.effectively_locked),
                        "textOpen": model.reveal.open_text.contains(layer),
                    });
                }
                RowId::Transform(layer) => {
                    value = json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "heading",
                        "layer": layer, "label": "Transform", "selected": false,
                        "locked": model.index.layer(layer).is_some_and(|l| l.effectively_locked),
                        "transformOpen": !model.reveal.folded_transforms.contains(layer),
                    });
                }
                RowId::Section { layer_id, section } => {
                    let layer = model.index.layer(layer_id).ok_or(ModelError::HiddenRow)?;
                    let label = match section.split_once(':') {
                        Some(("mask", id)) => layer.mask_name(id),
                        Some((_, id)) => layer.effect_name(id),
                        None => pm_surface::humanize(section),
                    };
                    value = json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "heading",
                        "layer": layer_id, "label": label, "selected": false,
                        "locked": layer.effectively_locked, "section": section,
                        "sectionOpen": model.section_open(layer_id, section),
                    });
                }
                RowId::Effect { layer_id, effect } => {
                    value = json!({ "id": row_id(&row.id), "depth": row.depth });
                    let layer = model
                        .index
                        .layer(layer_id)
                        .ok_or_else(|| ModelError::UnknownId(layer_id.clone()))?;
                    value["kind"] = json!("heading");
                    value["locked"] = json!(layer.effectively_locked);
                    value["layer"] = json!(layer_id);
                    value["label"] = json!(
                        layer
                            .effects
                            .iter()
                            .find(|(id, _)| id == effect)
                            .map(|(_, label)| label.as_str())
                            .unwrap_or(effect)
                    );
                    value["selected"] = json!(false);
                }
                RowId::Layer(id) => {
                    let layer = model
                        .index
                        .layer(id)
                        .ok_or_else(|| ModelError::UnknownId(id.clone()))?;
                    let definition = layer.definition.as_deref();
                    value = json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "layer",
                        "canOpen": model.layer_disclosable(id),
                        "layer": id,
                        "layerKind": crate::render::display_kind(&layer.kind, definition),
                        "smartGroup": layer.smart_group,
                        "labelColor": crate::render::Label::for_layer(&layer.kind, definition).name(),
                        "storedLabelColor": layer.label_color,
                        "labelColorMode": model.chrome.label_color_mode,
                        "index": model.index.layer_ordinal(id).map(|n| n + 1),
                        "label": layer.name.to_string_lossy(),
                        "selected": selected.contains(id),
                        "locked": layer.effectively_locked,
                        "visible": layer.visible,
                        "solo": layer.solo,
                        "shy": layer.shy,
                        "threeD": layer.three_d,
                        "canBe3D": layer.can_be_3d(),
                        "motionBlur": layer.motion_blur,
                        "blendMode": layer.blend_mode,
                        "audioMuted": layer.audio_muted,
                        "hasAudio": matches!(layer.kind.as_str(), "audio" | "video" | "precomp"),
                        "expanded": model.layer_expanded(id),
                        "from": layer.from,
                        "duration": layer.duration,
                        "fps": model.index.fps,
                    });
                    if !model.chrome.label_color_mode
                        && let Some(rgb) = model.chrome.clip_colors.get(&layer.kind)
                    {
                        value["kindColor"] = json!(format!("#{rgb:06x}"));
                    }
                    if layer.effectively_locked {
                        value["lockRow"] = json!(
                            model
                                .index
                                .locking_layer(id)
                                .map(|owner| row_id(&RowId::Layer(owner.id.clone())))
                        );
                    } else if layer.kind == "group"
                        && value["expanded"] == false
                        && model.index.has_locked_descendant(id)
                    {
                        value["containsLockedLayers"] = json!(true);
                    }
                }
                RowId::Property { layer_id, channel } => {
                    if model.index.channel(layer_id, channel).is_some_and(|c| c.vector_live()) {
                        return Ok(live_heading(model, row, layer_id, channel));
                    }
                    value = json!({ "id": row_id(&row.id), "depth": row.depth });
                    value["kind"] = json!("property");
                    value["layer"] = json!(layer_id);
                    value["path"] = json!(channel);
                    value["label"] = json!(model.channel_label(layer_id, channel));
                    value["locked"] = json!(
                        model
                            .index
                            .layer(layer_id)
                            .ok_or_else(|| ModelError::UnknownId(layer_id.clone()))?
                            .effectively_locked
                    );
                    value["selected"] = json!(false);
                    if channel == "scale" {
                        value["scaleLinked"] =
                            json!(model.index.layer(layer_id).unwrap().scale_linked);
                    }
                    value["channels"] = json!(
                        model
                            .track_channels(layer_id, channel)
                            .iter()
                            .map(|c| c.path.as_str())
                            .collect::<Vec<_>>()
                    );
                }
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(frame_facts(model, window.first, window.total, rows))
}

fn path_heading(
    model: &crate::TimelineModel,
    row: &crate::Row,
    layer_id: &str,
    path: &str,
) -> Result<Value, Error> {
    let layer = model
        .index
        .layer(layer_id)
        .ok_or_else(|| ModelError::UnknownId(layer_id.to_owned()))?;
    Ok(json!({
        "id": row_id(&row.id), "depth": row.depth, "kind": "heading",
        "layer": layer_id, "locked": layer.effectively_locked, "selected": false,
        "label": layer.path_name(path),
    }))
}

fn live_heading(
    model: &crate::TimelineModel,
    row: &crate::Row,
    layer_id: &str,
    channel: &str,
) -> Value {
    json!({
        "id": row_id(&row.id), "depth": row.depth, "kind": "heading", "layer": layer_id,
        "locked": model.index.layer(layer_id).is_none_or(|layer| layer.effectively_locked),
        "selected": false, "label": model.channel_label(layer_id, channel),
    })
}
#[derive(Debug)]
enum TrackRow {
    Lane {
        area: Area,
        lane: usize,
        clip_ids: Vec<String>,
        summary: String,
        enabled: bool,
        solo: bool,
        locked: bool,
        empty: bool,
        section_start: bool,
        can_open: bool,
        collapsed: bool,
    },
    Property(usize),
    /// A linked audio lane (`linkedAudio`): the sound of the video clips on
    /// one video lane, numbered first among the audio tracks.
    Linked {
        n: usize,
        clip_ids: Vec<String>,
        summary: String,
        muted: bool,
        solo: bool,
        locked: bool,
        section_start: bool,
    },
}

#[derive(Debug)]
pub(crate) struct TrackOutline {
    index: Arc<crate::TimelineIndex>,
    rows: Arc<Vec<crate::Row>>,
    layout: Arc<Layout>,
    disclosure: Option<HashMap<(Area, usize), bool>>,
    outline: Vec<TrackRow>,
    /// Whether linked audio lanes were shown, and how many: the audio
    /// tracks number after them.
    linked: bool,
    linked_lanes: usize,
}

impl TrackOutline {
    fn new(
        model: &crate::TimelineModel,
        layout: Arc<Layout>,
        disclosure: Option<HashMap<(Area, usize), bool>>,
    ) -> Self {
        let mut clips_by_lane = HashMap::<_, Vec<_>>::new();
        for item in &layout.items {
            if let Some(clip) = model.index.layer(&item.id) {
                clips_by_lane
                    .entry((item.area, item.lane))
                    .or_default()
                    .push(clip);
            }
        }
        let mut properties_by_lane = HashMap::<_, Vec<_>>::new();
        for (i, row) in model.rows().iter().enumerate() {
            if let RowId::Path { layer_id, .. } | RowId::Property { layer_id, .. } = &row.id
                && let Some(item) = layout.item(layer_id)
            {
                properties_by_lane
                    .entry((item.area, item.lane))
                    .or_default()
                    .push(i);
            }
        }
        let has_above_audio = layout.video > 0 || layout.captions > 0;
        let linked = if model.chrome.linked_audio {
            crate::tracks::linked_audio(&model.index, &layout)
        } else {
            vec![]
        };
        let linked_lanes = linked.len();
        let mut linked_pending: Option<Vec<TrackRow>> = Some(
            linked
                .into_iter()
                .enumerate()
                .map(|(n, (_, ids))| {
                    let clips: Vec<_> = ids.iter().filter_map(|id| model.index.layer(id)).collect();
                    TrackRow::Linked {
                        n,
                        summary: match clips.as_slice() {
                            [] => String::new(),
                            [one] => one.name.to_string_lossy(),
                            many => format!("{} clips", many.len()),
                        },
                        muted: !clips.is_empty() && clips.iter().all(|l| l.audio_muted),
                        solo: !clips.is_empty() && clips.iter().all(|l| l.solo),
                        locked: !clips.is_empty() && clips.iter().all(|l| l.effectively_locked),
                        section_start: n == 0 && has_above_audio,
                        clip_ids: ids,
                    }
                })
                .collect(),
        );
        let mut outline = vec![];
        for (area, lane) in layout.display_order() {
            if area == Area::Audio
                && let Some(rows) = linked_pending.take()
            {
                outline.extend(rows);
            }
            let clips = clips_by_lane.remove(&(area, lane)).unwrap_or_default();
            let properties = properties_by_lane.remove(&(area, lane)).unwrap_or_default();
            let collapsed = model.track_collapsed(area, lane);
            let empty = clips.is_empty();
            outline.push(TrackRow::Lane {
                area,
                lane,
                clip_ids: clips.iter().map(|l| l.id.clone()).collect(),
                summary: match clips.as_slice() {
                    [] => String::new(),
                    [one] => one.name.to_string_lossy(),
                    many => format!("{} clips", many.len()),
                },
                enabled: clips.iter().all(|l| l.visible),
                solo: !empty && clips.iter().all(|l| l.solo),
                locked: !empty && clips.iter().all(|l| l.effectively_locked),
                empty,
                section_start: area == Area::Audio && lane == 0 && has_above_audio && linked_lanes == 0,
                can_open: !properties.is_empty(),
                collapsed,
            });
            if !collapsed {
                outline.extend(properties.into_iter().map(TrackRow::Property));
            }
        }
        if let Some(rows) = linked_pending.take() {
            outline.extend(rows);
        }
        Self {
            index: model.index.clone(),
            rows: model.rows.clone(),
            layout,
            disclosure,
            outline,
            linked: model.chrome.linked_audio,
            linked_lanes,
        }
    }
}

/// Lanes share the renderer's row order. Only serialize the requested window.
fn track_window(
    model: &crate::TimelineModel,
    first: usize,
    visible: usize,
) -> Result<Value, Error> {
    let layout = model.track_layout();
    let disclosure = model
        .reveal
        .tracks
        .get(model.index.comp_id.as_deref().unwrap_or_default());
    let outline = {
        let mut cached = model.track_outline.lock().unwrap();
        if let Some(entry) = &*cached
            && Arc::ptr_eq(&entry.index, &model.index)
            && Arc::ptr_eq(&entry.rows, &model.rows)
            && Arc::ptr_eq(&entry.layout, &layout)
            && entry.disclosure.as_ref() == disclosure
            && entry.linked == model.chrome.linked_audio
        {
            entry.clone()
        } else {
            let outline = Arc::new(TrackOutline::new(model, layout, disclosure.cloned()));
            *cached = Some(outline.clone());
            outline
        }
    };
    let selected: std::collections::HashSet<&str> = model
        .selection
        .layers()
        .iter()
        .map(String::as_str)
        .collect();
    let total = outline.outline.len();
    let start = first.min(total).saturating_sub(visible);
    let end = first.saturating_add(visible.saturating_mul(2)).min(total);
    let rows = outline.outline[start..end].iter().map(|track_row| {
        Ok(match track_row {
            TrackRow::Lane {
                area,
                lane,
                clip_ids,
                summary,
                enabled,
                solo,
                locked,
                empty,
                section_start,
                can_open,
                collapsed,
            } => {
                let short = match area {
                    Area::Video => "V",
                    Area::Audio => "A",
                    Area::Captions => "C",
                };
                // Linked audio lanes come first among the audio tracks.
                let number = lane + 1 + if *area == Area::Audio { outline.linked_lanes } else { 0 };
                let label = format!("{short}{number}");
                let track_selected =
                    !clip_ids.is_empty() && clip_ids.iter().all(|id| selected.contains(id.as_str()));
                json!({
                    "id": json!(["track", format!("{area:?}"), lane]).to_string(),
                    "kind": "track", "depth": 0, "track": label, "label": label, "audio": *area == Area::Audio,
                    "summary": summary, "enabled": enabled, "solo": solo, "empty": empty,
                    "sectionStart": section_start, "selected": track_selected,
                    "canOpen": can_open, "expanded": !collapsed, "locked": locked,
                })
            }
            TrackRow::Linked { n, clip_ids, summary, muted, solo, locked, section_start } => {
                let label = format!("A{}", n + 1);
                let track_selected =
                    !clip_ids.is_empty() && clip_ids.iter().all(|id| selected.contains(id.as_str()));
                json!({
                    "id": crate::tracks::linked_row_id(*n),
                    "kind": "track", "depth": 0, "track": label, "label": label, "audio": true,
                    "summary": summary, "enabled": !muted, "solo": solo, "empty": clip_ids.is_empty(),
                    "sectionStart": section_start, "selected": track_selected,
                    "canOpen": false, "expanded": false, "locked": locked,
                })
            }
            TrackRow::Property(i) => {
                let row = &model.rows()[*i];
                match &row.id {
                    RowId::Path { layer_id, path } => path_heading(model, row, layer_id, path)?,
                    RowId::Property { layer_id, channel }
                        if model.index.channel(layer_id, channel).is_some_and(|c| c.vector_live()) =>
                        live_heading(model, row, layer_id, channel),
                    RowId::Property { layer_id, channel } => json!({
                        "id": row_id(&row.id), "depth": row.depth, "kind": "property",
                        "layer": layer_id, "path": channel, "selected": false,
                        "label": model.channel_label(layer_id, channel),
                        "locked": model.index.layer(layer_id).is_none_or(|l| l.effectively_locked),
                        "channels": model.track_channels(layer_id, channel).iter()
                            .map(|c| c.path.as_str()).collect::<Vec<_>>(),
                    }),
                    _ => unreachable!(),
                }
            }
        })
    }).collect::<Result<Vec<_>, Error>>()?;
    Ok(frame_facts(model, start, total, rows))
}
fn frame_facts(
    model: &crate::TimelineModel,
    first: usize,
    total: usize,
    rows: Vec<Value>,
) -> Value {
    let mut frame = json!({
        "document": model.index.doc_id.to_string(), "revision": model.index.revision.to_string(),
        "hasComposition": model.index.has_composition(),
        "focused": !model.panel_blurred,
        "mode": if model.mode == TimelineMode::Layers { "Layers" } else { "Tracks" },
        "view": match model.graph_display { GraphDisplay::DopeSheet => "DopeSheet", GraphDisplay::Combined => "Combined", GraphDisplay::Graph => "Graph" },
        "snapping": !model.track_snap_disabled,
        "hideShy": model.hide_shy,
        "shyLayers": model.index.shy_layers,
        "window": { "first": first, "total": total },
        "indexDigits": model.index.layers.len().max(1).to_string().len(),
        "selection": if !model.selection.keys().is_empty() { json!({"kind":"keys","count":model.selection.keys().len()}) }
            else if !model.selection.layers().is_empty() { json!({"kind":"layers","count":model.selection.layers().len()}) } else { Value::Null },
    });
    if model.chrome.hide_type_badges {
        frame["showTypeBadges"] = json!(false);
    }
    if let Some(columns) = model.visible_columns.as_ref().or(model.chrome.columns.as_ref()) {
        frame["columns"] = json!(columns);
    }
    if model.chrome.show_column_headers {
        frame["showColumnHeaders"] = json!(true);
    }
    if model.chrome.detailed_track_headers {
        frame["trackHeaders"] = json!("detailed");
    }
    match model.chrome.toolbar_density {
        crate::ToolbarDensity::Normal => {}
        crate::ToolbarDensity::Compact => frame["toolbarDensity"] = json!("compact"),
        crate::ToolbarDensity::Comfortable => frame["toolbarDensity"] = json!("comfortable"),
    }
    frame["window"]["rows"] = Value::Array(rows);
    frame
}
/// A press on a property row's diamond or key arrows works on that property
/// as a press on the row does (v1's gutterDown): the graph plots its track,
/// it becomes the selected channel and its layer is selected. The buttons
/// keep the click from the row, so they do it themselves.
fn focus_property(client: &mut TimelineClient, layer: &str, path: &str) -> Vec<pm_kernel::Call> {
    client.model.graph_focus = Some((layer.into(), path.into()));
    let mut calls: Vec<pm_kernel::Call> = vec![];
    let layer = client
        .model
        .control_row(layer, path)
        .map_or(layer, |(group, _)| group.as_str());
    if !client.model.selection.contains(layer) {
        calls.push(
            pm_kernel::SelectionCall::Layers {
                ids: vec![layer.into()],
                add: false,
            }
            .into(),
        );
    }
    calls.push(pm_kernel::SelectionCall::Channel(Some(path.into())).into());
    calls
}
