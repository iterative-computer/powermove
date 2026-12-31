//! Layer groups.
//!
//! Ports `PM.groupLayers`, `PM.ungroupLayers`, `PM.moveToGroup` and
//! `PM.normalizeGroupStack` of `legacy/core/layer-groups.ts`, with the
//! geometry from the engine's `pm-edit` kernels (`groups::group_placement`,
//! `groups::move_to_group`, `groups::ungroup`), and the group lock policy of
//! `policyCommand`.

use std::collections::{HashMap, HashSet};

use pm_eval::bounds::LayerHost;
use pm_eval::parenting::ParentSpace;
use pm_eval::query3d::ModelBoxes;
use pm_model::{Map, Node, Value};

use super::{Cx, channels, layers, values};
use crate::error::CommandError;

/// Measure Studio objects directly from the scratch document. Mixed groups
/// and legacy scenes also need the evaluator's projected geometry queries.
pub(super) struct GroupHost(pub(super) ModelBoxes);

impl LayerHost for GroupHost {
    fn geometry(&mut self) -> Option<&mut dyn pm_eval::query3d::Geometry3d> {
        Some(&mut self.0)
    }

    fn group_object_bounds(
        &self,
        object: &Node,
        assets: Option<&Node>,
        local_time: f64,
    ) -> Option<([f64; 3], [f64; 3])> {
        use pm_scene3d::geometry::{AssetGeometry, RetainedAssets, object_bounds};

        let source = object.get("source")?;
        let bounds = if let Some(id) = source.get("assetId").and_then(crate::model::str_of) {
            let record = assets?.get(id)?;
            let fields = pm_scene3d::node_fields(record, &["kind", "native3dBounds"]);
            let record = pm_scene3d::from_model(&Value::Object(fields)).ok()?;
            RetainedAssets.bounds(id, &record, local_time).ok()?
        } else {
            // Procedural nature sources have no mesh in the document.
            if source.get("nature").is_some() {
                return Some(([0.; 3], [0.; 3]));
            }
            // A model written as code is as large as its controls make it.
            let fields = pm_scene3d::node_fields(object, &["source", "code"]);
            let object = pm_scene3d::from_model(&Value::Object(fields)).ok()?;
            object_bounds(
                &object,
                &RetainedAssets,
                &serde_json::Value::Null,
                local_time,
            )
            .ok()?
        };
        Some((bounds.min, bounds.max))
    }
}

/// Group commands. A locked target refuses the whole command.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum GroupCommand {
    /// `group_layers` (Cmd+G): a new group layer `group_id` named `name`
    /// (default "Group") above the topmost selected layer, its pivot at the
    /// members' bounds center; the layers keep their world poses. Layers in
    /// different groups refuse (`Select layers in the same group`). Label
    /// "Group Layers".
    Group {
        layer_ids: Vec<String>,
        group_id: String,
        name: Option<String>,
        time: f64,
    },
    /// Create an Agent Group, or publish controls on an existing group (no new members).
    Smart {
        group_id: String,
        members: Option<Vec<String>>,
        name: Option<String>,
        controls: Value,
    },
    /// Store a legacy control's starting value in the same transaction as its first edit.
    RememberControlDefault {
        group_id: String,
        layer_id: String,
        path: String,
    },
    /// Scale member offsets, spans and layer-local animation about the group in point.
    Stretch { group_id: String, factor: f64 },
    /// `ungroup_layers` (Cmd+Shift+G): dissolves the groups, moving members
    /// to the group's own parent group with world pose, aim, opacity and
    /// visibility preserved (animated groups are baked to keys). Label
    /// "Ungroup".
    Ungroup { group_ids: Vec<String>, time: f64 },
    /// `move_to_group`: moves layers into `group` (or out of every group
    /// with `None`) keeping their world poses. Label "Move to Group".
    MoveToGroup {
        layer_ids: Vec<String>,
        group: Option<String>,
        time: f64,
    },
}

impl GroupCommand {
    pub fn label(&self) -> String {
        match self {
            GroupCommand::Group { .. } => "Group Layers",
            GroupCommand::Smart { .. } => "Set Agent Group",
            GroupCommand::RememberControlDefault { .. } => "Change Property",
            GroupCommand::Stretch { .. } => "Stretch Agent Group",
            GroupCommand::Ungroup { .. } => "Ungroup",
            GroupCommand::MoveToGroup { .. } => "Move to Group",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        match self {
            GroupCommand::Group {
                layer_ids,
                group_id,
                name,
                time,
            } => group(cx, layer_ids, group_id, name.as_deref(), Some(*time)),
            GroupCommand::Smart {
                group_id,
                members,
                name,
                controls,
            } => {
                if let Some(ids) = members {
                    group(
                        cx,
                        ids,
                        group_id,
                        Some(name.as_deref().unwrap_or("Agent Group")),
                        None,
                    )?;
                }
                publish_controls(cx, group_id, controls)
            }
            GroupCommand::RememberControlDefault {
                group_id,
                layer_id,
                path,
            } => remember_control_default(cx, group_id, layer_id, path),
            GroupCommand::Stretch { group_id, factor } => stretch(cx, group_id, *factor),
            GroupCommand::Ungroup { group_ids, time } => ungroup(cx, group_ids, *time),
            GroupCommand::MoveToGroup {
                layer_ids,
                group,
                time,
            } => move_to_group(cx, layer_ids, group.as_deref(), *time),
        }
    }
}

/// `policyCommand`: a locked target (or one in a locked group) refuses.
fn check_targets(cx: &Cx<'_>, ids: &[String]) -> Result<Option<String>, CommandError> {
    let mut comp = None;
    for id in ids {
        if let Ok(loc) = cx.find(id) {
            cx.check_lock(&loc, id)?;
            comp.get_or_insert(loc.comp_id);
        }
    }
    Ok(comp.flatten().or_else(|| cx.comp_id(None)))
}

fn index_of(layers: &[Value], id: &str) -> Option<usize> {
    layers
        .iter()
        .position(|l| values::text(l, "id") == Some(id))
}

/// `PM.groupLayers(ids, name)`. The pivot is the members' centre at `time`;
/// without one, or at a time none of them plays, in the middle of the group.
pub(super) fn group(
    cx: &mut Cx<'_>,
    ids: &[String],
    group_id: &str,
    name: Option<&str>,
    time: Option<f64>,
) -> Result<(), CommandError> {
    let comp = check_targets(cx, ids)?;
    // Grouping reads ids, types and groups: the layers' heads.
    let layers = cx.layer_stack(comp.as_deref());
    let tree = cx.hierarchy(comp.as_deref());
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let selected: Vec<usize> = (0..layers.len())
        .filter(|&l| tree.id(l).is_some_and(|i| wanted.contains(i)))
        .collect();
    if selected.is_empty() {
        return Err(CommandError::Invalid("Select layers to group".into()));
    }
    if wanted.len() != selected.len() {
        return Err(CommandError::Invalid("Layer not found".into()));
    }
    let roots: Vec<String> = selected
        .iter()
        .filter(|&&l| !tree.inside(l, &wanted))
        .filter_map(|&l| tree.id(l).map(str::to_owned))
        .collect();
    let group_of = |id: &str| {
        tree.index_of(id)
            .and_then(|l| values::text(&layers[l], "group"))
            .filter(|g| !g.is_empty())
            .map(str::to_owned)
    };
    let parent = group_of(&roots[0]);
    if roots.iter().any(|r| group_of(r) != parent) {
        return Err(CommandError::Invalid(
            "Select layers in the same group".into(),
        ));
    }
    if cx.find(group_id).is_ok() {
        return Err(CommandError::Invalid(format!(
            "Layer id already exists: {group_id}"
        )));
    }
    let comp_node = cx.comp_node(comp.as_deref())?;
    let dim = |k: &str, d: f64| {
        comp_node
            .get(k)
            .and_then(crate::model::number_of)
            .unwrap_or(d)
    };
    let dims = (dim("w", 1920.0), dim("h", 1080.0), dim("dur", 5.0));
    let label = name
        .map(values::js_trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("Group");
    let mut g = layers::make_layer(
        "group",
        group_id,
        Some(label),
        dims,
        &Map::new(),
        &Map::new(),
    )?;
    // If every selected non-audio layer is already 3D, start the new group in 3D
    // so its pivot centers in X, Y, and Z over its 3D children.
    let mut has_transformable = false;
    let mut all_three_d = true;
    for r in &roots {
        if let Ok(loc) = cx.find(r)
            && let Ok(node) = cx.layer_node(&loc)
            && node.get("type").and_then(crate::model::str_of) != Some("audio")
        {
            has_transformable = true;
            let is_3d = matches!(
                node.get("threeD").map(pm_model::Node::kind),
                Some(pm_model::NodeKind::Bool(true))
            );
            if !is_3d {
                all_three_d = false;
                break;
            }
        }
    }
    let group_three_d = has_transformable && all_three_d;
    let root_set: HashSet<&str> = roots.iter().map(String::as_str).collect();
    let member_ids = tree.expand_groups(&root_set);
    let mut min_from = f64::INFINITY;
    let mut max_end = f64::NEG_INFINITY;
    for id in &member_ids {
        if let Ok(loc) = cx.find(id)
            && let Ok(node) = cx.layer_node(&loc)
            && node.get("type").and_then(crate::model::str_of) != Some("group")
            && let (Some(from), Some(dur)) = (
                node.get("from").and_then(crate::model::number_of),
                node.get("dur").and_then(crate::model::number_of),
            )
            && from.is_finite()
            && dur.is_finite()
            && dur >= 0.0
        {
            min_from = min_from.min(from);
            max_end = max_end.max(from + dur);
        }
    }
    let (group_from, group_dur) = if min_from.is_finite() && max_end.is_finite() {
        let min_dur = 1.0 / cx.fps(comp.as_deref()).max(1.0);
        (min_from, (max_end - min_from).max(min_dur))
    } else {
        (0.0, cx.duration(comp.as_deref()))
    };
    {
        let m = values::obj(&mut g);
        m.insert(
            "group",
            parent.as_deref().map(values::s).unwrap_or(Value::Null),
        );
        m.insert("collapsed", Value::Bool(false));
        m.insert("from", Value::Number(group_from));
        m.insert("dur", Value::Number(group_dur));
        if group_three_d {
            m.insert("threeD", Value::Bool(true));
        }
    }
    let at = index_of(&layers, &roots[0]).unwrap_or(0);
    let mut next = layers.clone();
    next.insert(at, g.clone());
    // The new group is placed in pixels. Its own group may not be.
    let time = time
        .filter(|t| (group_from..group_from + group_dur).contains(t))
        .unwrap_or(group_from + group_dur / 2.0);
    let outer = parent.as_deref().and_then(|p| index_of(&next, p));
    let indices: Vec<usize> = next
        .iter()
        .enumerate()
        .filter(|(_, l)| values::text(l, "id").is_some_and(|i| root_set.contains(i)))
        .map(|(index, _)| index)
        .collect();
    cx.insert_layer(comp.as_deref(), at, g)?;
    cx.kernel(comp.as_deref(), |edit| {
        let units = pm_edit::groups::group_units(edit, outer)?;
        // 3D objects whose group was made before its units were recorded move
        // by pose: the units they read it in change.
        let mut moved = Vec::new();
        if units == Some(ParentSpace::Pixels) {
            moved = edit.read(|s| {
                let layers = s.layers();
                let unrecorded = |i: &usize| {
                    ParentSpace::of_group(&layers[*i]).is_none()
                        && ParentSpace::placing(layers, &layers[*i]) == ParentSpace::Scene
                };
                Ok(indices.iter().copied().filter(unrecorded).collect())
            })?;
        }
        pm_edit::groups::record_units(edit, &[at], units)?;
        let rest: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|i| !moved.contains(i))
            .collect();
        pm_edit::groups::enclose(edit, &rest, at)?;
        pm_edit::groups::move_to_group(edit, &moved, Some(at), time)
    })?;
    for &index in &indices {
        values::obj(&mut next[index]).insert("group", values::s(group_id));
    }
    let next = layers::normalize_group_stack(next);
    layers::write_order(cx, comp.as_deref(), &next)?;
    // The pivot at the members' bounds center (an identity transform).
    let has_text = holds_text(cx, comp.as_deref(), group_id);
    // Without fonts a text group keeps its default placement; nothing moves.
    if (!has_text || cx.text.is_some())
        && let Some(index) = cx.hierarchy(comp.as_deref()).index_of(group_id)
    {
        let mut measure = cx.measure(false)?;
        let mut host = cx.group_host();
        cx.kernel(comp.as_deref(), |edit| {
            pm_edit::groups::group_placement(edit, index, time, &mut *measure, &mut host)
                .map(|_| ())
        })?;
        cx.check_fonts()?;
    }
    Ok(())
}

/// Whether a group holds a text layer, at any depth.
pub(super) fn holds_text(cx: &Cx<'_>, comp: Option<&str>, group_id: &str) -> bool {
    let tree = cx.hierarchy(comp);
    let layers = cx.layer_nodes(comp);
    tree.expand_groups(&HashSet::from([group_id]))
        .iter()
        .filter_map(|id| tree.index_of(id))
        .any(|l| layers[l].get("type").and_then(crate::model::str_of) == Some("text"))
}

/// `PM.ungroupLayers(ids)`: the checks here, the rebasing and baking in the
/// engine's `groups::ungroup` kernel.
fn ungroup(cx: &mut Cx<'_>, ids: &[String], time: f64) -> Result<(), CommandError> {
    let comp = check_targets(cx, ids)?;
    let heads = cx.layer_stack(comp.as_deref());
    let tree = cx.hierarchy(comp.as_deref());
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    // The groups whole (their effects, masks and visibility are checked);
    // every other layer by its head.
    let layers: Vec<Value> = heads
        .into_iter()
        .map(|head| match values::text(&head, "id") {
            Some(id) if wanted.contains(id) && values::text(&head, "type") == Some("group") => cx
                .find(id)
                .and_then(|loc| cx.layer_node(&loc).map(pm_model::Node::to_value))
                .unwrap_or(head),
            _ => head,
        })
        .collect();
    let groups: Vec<usize> = layers
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            values::text(l, "id").is_some_and(|i| wanted.contains(i))
                && values::text(l, "type") == Some("group")
        })
        .map(|(i, _)| i)
        .collect();
    if groups.is_empty() {
        return Err(CommandError::Invalid("Select a group to ungroup".into()));
    }
    if (0..layers.len()).any(|l| values::flag(&layers[l], "lock") && tree.inside(l, &wanted)) {
        return Err(CommandError::Invalid(
            "Unlock the group contents before ungrouping".into(),
        ));
    }
    if groups.iter().any(|&g| values::flag(&layers[g], "solo")) {
        return Err(CommandError::Invalid(
            "Turn off Solo before ungrouping this group.".into(),
        ));
    }
    if let Some(&styled) = groups.iter().find(|&&g| has_visual_style(&layers[g])) {
        return Err(CommandError::Invalid(format!(
            "Remove visual compositing from “{}” before ungrouping",
            values::layer_name(&layers[styled], "")
        )));
    }
    if groups.iter().any(|&g| {
        let on = layers[g].get("on");
        !constant(on, &Value::Bool(true)) && !constant(on, &Value::Bool(false))
    }) {
        return Err(CommandError::Invalid(
            "Pre-compose this group to keep its animated visibility before ungrouping.".into(),
        ));
    }
    let time = values::finite(time, "time")?;
    cx.kernel(comp.as_deref(), |edit| {
        pm_edit::groups::ungroup(edit, &groups, time).map(|_| ())
    })?;
    // The kernel moves the members; the group itself goes (or becomes a null
    // when outside layers use it as a transform parent).
    let now = cx.layer_stack(comp.as_deref());
    let parents: HashSet<&str> = now
        .iter()
        .filter_map(|o| values::text(o, "parent"))
        .collect();
    let mut next = Vec::with_capacity(now.len());
    let mut gone = Vec::new();
    for (index, l) in now.iter().enumerate() {
        let id = values::text(l, "id").unwrap_or_default().to_owned();
        if wanted.contains(id.as_str()) && values::text(l, "type") == Some("group") {
            if parents.contains(id.as_str()) {
                let mut l = l.clone();
                let m = values::obj(&mut l);
                m.insert("type", values::s("null"));
                m.insert("solo", Value::Bool(false));
                for (field, value) in [("type", values::s("null")), ("solo", Value::Bool(false))] {
                    let path = layers::layer_field(cx, comp.as_deref(), index, field);
                    cx.set(path, value)?;
                }
                next.push(l);
            } else {
                gone.push(id);
            }
            continue;
        }
        next.push(l.clone());
    }
    for id in &gone {
        cx.delete_layer(comp.as_deref(), id)?;
    }
    let next = layers::normalize_group_stack(next);
    layers::write_order(cx, comp.as_deref(), &next)?;
    prune_controls(cx, comp.as_deref())
}

/// `hasVisualStyle(layer)`.
fn has_visual_style(l: &Value) -> bool {
    let non_empty = |k: &str| {
        l.get(k)
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
    };
    non_empty("fx")
        || non_empty("masks")
        || l.get("matteSource").is_some_and(Value::is_truthy)
        || l.get("transitionIn").is_some_and(Value::is_truthy)
        || l.get("transitionOut").is_some_and(Value::is_truthy)
        || l.get("blend").is_some_and(|b| {
            b.as_object().is_some() || (b.is_truthy() && b.as_str() != Some("normal"))
        })
        || l.get("mblur")
            .is_some_and(|b| b.as_object().is_some() || b.as_bool() == Some(true))
}

/// `constantProperty(prop, value)` for switches.
fn constant(prop: Option<&Value>, value: &Value) -> bool {
    match prop {
        Some(p) if p.as_object().is_some() => {
            if p.get("expr").is_some_and(Value::is_truthy) {
                return false;
            }
            let keys = p.get("kf").and_then(Value::as_array);
            match keys {
                Some(k) if !k.is_empty() => k.iter().all(|key| key.get("v") == Some(value)),
                _ => p.get("v") == Some(value),
            }
        }
        Some(p) => p == value,
        // `undefined === true` is false.
        None => false,
    }
}

/// `PM.moveToGroup(ids, target)`.
fn move_to_group(
    cx: &mut Cx<'_>,
    ids: &[String],
    target: Option<&str>,
    time: f64,
) -> Result<(), CommandError> {
    let comp = check_targets(cx, ids)?;
    let layers = cx.layer_stack(comp.as_deref());
    let tree = cx.hierarchy(comp.as_deref());
    let group = match target {
        Some(t) => Some(
            layers
                .iter()
                .position(|l| {
                    values::text(l, "id") == Some(t) && values::text(l, "type") == Some("group")
                })
                .ok_or_else(|| CommandError::Invalid("Group not found".into()))?,
        ),
        None => None,
    };
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let selected: Vec<usize> = (0..layers.len())
        .filter(|&l| tree.id(l).is_some_and(|i| wanted.contains(i)))
        .collect();
    if selected.is_empty() || wanted.len() != selected.len() {
        return Err(CommandError::Invalid("Layer not found".into()));
    }
    if group.is_some_and(|g| tree.locked(g)) || selected.iter().any(|&l| tree.locked(l)) {
        return Err(CommandError::Invalid("Unlock layers before moving".into()));
    }
    if let Some(g) = group
        && (wanted.contains(tree.id(g).unwrap_or_default()) || tree.inside(g, &wanted))
    {
        return Err(CommandError::Invalid(
            "Grouping would create a cycle".into(),
        ));
    }
    let roots: Vec<usize> = selected
        .iter()
        .copied()
        .filter(|&l| !tree.inside(l, &wanted))
        .collect();
    let target_index = target.and_then(|t| index_of(&layers, t));
    layers::move_into_group(
        cx,
        comp.as_deref(),
        &roots,
        target_index,
        target,
        values::finite(time, "time")?,
    )?;
    let next = layers::normalize_group_stack(cx.layer_stack(comp.as_deref()));
    layers::write_order(cx, comp.as_deref(), &next)
}

/// Live values and animation stay on the child. Keep the original scalar as
/// the Reset destination, even if controls are later renamed or reordered.
fn publish_controls(cx: &mut Cx<'_>, id: &str, controls: &Value) -> Result<(), CommandError> {
    let (loc, mut group) = cx.layer_mut_checked(id)?;
    if values::text(&group, "type") != Some("group") {
        return Err(CommandError::Invalid("Select a group".into()));
    }
    let controls = controls
        .as_array()
        .ok_or_else(|| CommandError::Invalid("Expected a list of Agent Group controls".into()))?;
    let members: HashSet<_> = cx
        .hierarchy(loc.comp_id.as_deref())
        .expand_groups(&HashSet::from([id]))
        .into_iter()
        .collect();
    let mut seen = HashSet::new();
    let previous: std::collections::HashMap<_, _> = group
        .get("smartControls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let key = (values::text(item, "layer")?, values::text(item, "path")?);
            Some((key, item.get("default")?))
        })
        .collect();
    let mut clean = Vec::new();
    for control in controls {
        let target = values::text(control, "layer").unwrap_or("");
        let path = values::text(control, "path").unwrap_or("");
        let label = values::text(control, "label").unwrap_or("").trim();
        if target == id
            || !members.contains(target)
            || label.is_empty()
            || !seen.insert((target, path))
        {
            return Err(CommandError::Invalid(
                "Each Agent Group control needs a label and a unique descendant property".into(),
            ));
        }
        let (_, child) = cx.layer(target)?;
        let initial = control_default(&child, path);
        let supported = if let Some(field) = path.strip_prefix("c.") {
            channels::can_animate_content(&child, field)
                && matches!(
                    field,
                    "text"
                        | "font"
                        | "size"
                        | "tracking"
                        | "leading"
                        | "color"
                        | "w"
                        | "h"
                        | "radius"
                        | "stroke"
                        | "strokeColor"
                        | "points"
                        | "gain"
                        | "audioGain"
                        | "fadeIn"
                        | "fadeOut"
                        | "speed"
                )
        } else {
            initial.as_ref().is_some_and(|v| {
                v.as_f64().is_some()
                    || v.as_bool().is_some()
                    || v.as_str().is_some_and(|s| s.starts_with('#'))
            })
        };
        if !supported {
            return Err(CommandError::Invalid(format!(
                "Unsupported Agent Group property: {target}.{path}"
            )));
        }
        let mut item = Map::new();
        for (k, v) in [("layer", target), ("path", path), ("label", label)] {
            item.insert(k, values::s(v));
        }
        if let Some(value) = previous.get(&(target, path)).copied().cloned().or(initial) {
            item.insert("default", value);
        }
        clean.push(Value::Object(item));
    }
    if group.get("smartControls").is_none() {
        values::obj(&mut group).insert("collapsed", Value::Bool(true));
    }
    values::obj(&mut group).insert("smartControls", Value::Array(clean));
    cx.put_layer(&loc, group)
}

/// The static scalar behind a published control, independent of playback time.
pub fn control_default(child: &Value, path: &str) -> Option<Value> {
    let channel = channels::find(child, path)
        .and_then(|p| channels::get(child, &p))
        .and_then(|p| p.get("v"));
    let value = channel.cloned().or_else(|| {
        // Content may still be a plain value until its first keyframe.
        let field = path.strip_prefix("c.")?;
        child
            .get("d")?
            .get(field)
            .cloned()
            .or_else(|| layers::content_default(field))
    })?;
    matches!(value, Value::Number(_) | Value::Bool(_) | Value::String(_)).then_some(value)
}

fn remember_control_default(
    cx: &mut Cx<'_>,
    group: &str,
    layer: &str,
    path: &str,
) -> Result<(), CommandError> {
    use crate::model::str_of;
    let loc = cx.find(group)?;
    let items = pm_eval::node::array(cx.layer_node(&loc)?.get("smartControls")).unwrap_or_default();
    let Some((index, item)) = items.iter().enumerate().find(|(_, item)| {
        item.get("layer").and_then(str_of) == Some(layer)
            && item.get("path").and_then(str_of) == Some(path)
    }) else {
        return Err(CommandError::Invalid(
            "Agent Group control no longer available".into(),
        ));
    };
    if item.get("default").is_some() {
        return Ok(());
    }
    cx.check_lock(&loc, group)?;
    let (child_loc, child) = cx.layer_mut_checked(layer)?;
    if child_loc.comp_id != loc.comp_id
        || !cx
            .hierarchy(loc.comp_id.as_deref())
            .inside(child_loc.index, &HashSet::from([group]))
    {
        return Err(CommandError::Invalid(
            "Agent Group control is outside its group".into(),
        ));
    }
    if let Some(value) = control_default(&child, path) {
        let mut field = loc.path();
        field.extend([
            "smartControls".into(),
            pm_model::patch::PathPart::Index(index as f64),
            "default".into(),
        ]);
        cx.set(field, value)?;
    }
    Ok(())
}

pub(crate) fn remap_controls(layer: &mut Value, mapped: impl Fn(&str) -> Option<String>) {
    if let Some(items) = values::obj(layer)
        .get_mut("smartControls")
        .and_then(Value::as_array_mut)
    {
        items.retain_mut(|item| {
            let Some(id) = values::text(item, "layer").and_then(&mapped) else {
                return false;
            };
            values::obj(item).insert("layer", values::s(&id));
            true
        });
    }
}

fn stretch(cx: &mut Cx<'_>, id: &str, factor: f64) -> Result<(), CommandError> {
    let (loc, group) = cx.layer_mut_checked(id)?;
    if group.get("smartControls").is_none() || !factor.is_finite() || factor <= 0.0 {
        return Err(CommandError::Invalid(
            "Select an Agent Group and use a positive stretch factor".into(),
        ));
    }
    let origin = values::num(&group, "from").unwrap_or(0.);
    let ids = cx
        .hierarchy(loc.comp_id.as_deref())
        .expand_groups(&HashSet::from([id]));
    for member in ids {
        let (loc, mut layer) = cx.layer_mut_checked(&member)?;
        let start = values::num(&layer, "from").unwrap_or(0.);
        let duration = values::num(&layer, "dur").unwrap_or(0.) * factor;
        if !duration.is_finite() || duration < 1. / cx.fps(loc.comp_id.as_deref()) - 1e-9 {
            return Err(CommandError::Invalid(
                "Stretch must leave each layer at least one frame".into(),
            ));
        }
        super::timing::stretch_source(&mut layer, factor)?;
        let from = values::finite(origin + (start - origin) * factor, "Start")?;
        values::obj(&mut layer).insert("from", Value::Number(from));
        values::obj(&mut layer).insert("dur", Value::Number(duration));
        for (_, path) in channels::keyed(&layer) {
            if let Some(keys) = channels::get_mut(&mut layer, &path)
                .and_then(Value::as_object_mut)
                .and_then(|p| p.get_mut("kf"))
                .and_then(Value::as_array_mut)
            {
                for key in keys {
                    if let Some(t) = values::num(key, "t") {
                        values::obj(key)
                            .insert("t", Value::Number(values::finite(t * factor, "Key time")?));
                        // Ease speeds are in value units per second.
                        for side in ["inEase", "outEase"] {
                            if let Some(ease) = values::obj(key)
                                .get_mut(side)
                                .and_then(Value::as_object_mut)
                                && let Some(speed) = ease.get("speed").and_then(Value::as_f64)
                            {
                                ease.insert(
                                    "speed",
                                    Value::Number(values::finite(speed / factor, "Ease speed")?),
                                );
                            }
                        }
                    }
                }
            }
        }
        cx.put_layer(&loc, layer)?;
    }
    Ok(())
}

/// Drops published controls of layers that aren't inside `owner`, by the
/// group each layer is in. Whether any went.
pub(crate) fn retain_members_controls(
    controls: &mut Vec<Value>,
    owner: &str,
    parents: &HashMap<&str, &str>,
) -> bool {
    let old = controls.len();
    controls.retain(|item| {
        let Some(mut id) = values::text(item, "layer") else {
            return false;
        };
        for _ in 0..parents.len() {
            let Some(&parent) = parents.get(id) else {
                break;
            };
            if parent == owner {
                return true;
            }
            id = parent;
        }
        false
    });
    controls.len() != old
}

/// Membership changes must retire displaced bindings in the same undo step.
/// Read only layer heads so a reparent does not copy media or geometry.
pub(super) fn prune_controls(cx: &mut Cx<'_>, comp: Option<&str>) -> Result<(), CommandError> {
    use crate::model::{layers_of, str_of};
    let root = cx.comp_node(comp)?;
    if !layers_of(root).any(|l| l.get("smartControls").is_some()) {
        return Ok(());
    }
    let parents: HashMap<&str, &str> = layers_of(root)
        .filter_map(|node| Some((str_of(node.get("id")?)?, str_of(node.get("group")?)?)))
        .collect();
    let mut changes = Vec::new();
    for (index, node) in layers_of(root).enumerate() {
        let Some(owner) = node.get("id").and_then(str_of) else {
            continue;
        };
        let Some(mut list) = node.get("smartControls").map(Node::to_value) else {
            continue;
        };
        let Some(items) = list.as_array_mut() else {
            continue;
        };
        if retain_members_controls(items, owner, &parents) {
            changes.push((index, list));
        }
    }
    for (index, list) in changes {
        cx.set(layers::layer_field(cx, comp, index, "smartControls"), list)?;
    }
    Ok(())
}
