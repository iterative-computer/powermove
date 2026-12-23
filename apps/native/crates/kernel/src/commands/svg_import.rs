//! Applying an already-parsed SVG to the document. File I/O is worker-owned.
use super::{BlockLayer, Cx, Hierarchy, build_layer, normalize_group_stack, values, write_layers};
use crate::error::CommandError;
use pm_model::{Map, Value};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
pub struct SvgLayer {
    pub layer: BlockLayer,
    pub masks: Vec<Value>,
    pub shadow: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgBlock {
    pub layers: Vec<SvgLayer>,
    pub comp: Option<String>,
    pub index: Option<usize>,
    pub update: Option<String>,
}

pub(super) fn apply(cx: &mut Cx<'_>, block: &SvgBlock) -> Result<(), CommandError> {
    let invalid = |msg: &str| CommandError::Invalid(msg.to_owned());
    let Some(top) = block.layers.first() else {
        return Err(invalid("The SVG has no group"));
    };
    let comp = cx.comp_id(block.comp.as_deref());
    let mut stack = cx.layers(comp.as_deref());
    let mut ids = HashSet::new();
    let mut group_ids = HashSet::new();
    let mut incoming = Vec::with_capacity(block.layers.len());
    for layer in &block.layers {
        let add = &layer.layer.add;
        if !ids.insert(add.id.as_str())
            || layer
                .layer
                .group
                .as_ref()
                .is_some_and(|id| !group_ids.contains(id.as_str()))
        {
            return Err(invalid("The SVG layer hierarchy is invalid"));
        }
        if add.layer_type == "group" {
            group_ids.insert(add.id.as_str());
        }
        let mut add = add.clone();
        add.comp = comp.clone();
        let mut record = build_layer(cx, &add)?;
        let fields = values::obj(&mut record);
        if let Some(group) = &layer.layer.group {
            fields.insert("group", values::s(group));
        }
        if let Some(track) = add.track {
            fields.insert("track", Value::from(track as f64));
        }
        fields.insert("masks", Value::Array(layer.masks.clone()));
        if let Some(shadow) = &layer.shadow {
            fields.insert("fx", Value::Array(vec![shadow.clone()]));
        }
        incoming.push(record);
    }

    if let Some(update) = &block.update {
        let (_, current) = cx.layer_mut_checked(update)?;
        let index = stack
            .iter()
            .position(|layer| values::text(layer, "id") == Some(update))
            .ok_or_else(|| invalid("The linked SVG is in another composition"))?;
        if current.get("d").and_then(|d| d.get("svgSource")).is_none() {
            return Err(invalid("The group has no linked SVG"));
        }
        let members = Hierarchy::of_values(&stack).expand_groups(&HashSet::from([update.as_str()]));
        for id in members {
            if stack
                .iter()
                .any(|layer| values::text(layer, "id") == Some(&id) && svg_id(layer).is_some())
            {
                cx.layer_mut_checked(&id)?;
            }
        }
        refresh(&mut stack, index, &top.layer.add.id, incoming)?;
    } else {
        let index = block.index.unwrap_or_default().min(stack.len());
        stack.splice(index..index, incoming);
    }
    write_layers(cx, comp.as_deref(), normalize_group_stack(stack))
}

fn field(layer: &Value, name: &str) -> Option<String> {
    values::text(layer, name).map(str::to_owned)
}

fn svg_id(layer: &Value) -> Option<String> {
    field(layer.get("d")?, "svgId")
}

fn refresh(
    stack: &mut Vec<Value>,
    index: usize,
    new_root: &str,
    incoming: Vec<Value>,
) -> Result<(), CommandError> {
    let mut root = stack[index].clone();
    let root_id = field(&root, "id").unwrap_or_default();
    let member_ids = Hierarchy::of_values(stack)
        .expand_groups(&HashSet::from([root_id.as_str()]))
        .into_iter()
        .collect::<HashSet<_>>();
    let mut by_svg_id = HashMap::new();
    for layer in stack.iter().filter(|layer| {
        field(layer, "id").is_some_and(|id| id != root_id && member_ids.contains(&id))
    }) {
        if let Some(id) = svg_id(layer) {
            by_svg_id.insert(id, layer.clone());
        }
    }
    let mut remap = HashMap::from([(new_root.to_owned(), root_id.clone())]);
    for layer in incoming.iter().skip(1) {
        if let Some(old) = svg_id(layer).and_then(|svg_id| by_svg_id.get(&svg_id))
            && let (Some(fresh), Some(keep)) = (field(layer, "id"), field(old, "id"))
        {
            remap.insert(fresh, keep);
        }
    }
    let mut new_layers = Vec::with_capacity(incoming.len());
    let mut imported = incoming.into_iter();
    let new_group = imported.next().expect("SVG group already validated");
    let new_data = new_group
        .get("d")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut root_data = root
        .get("d")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in [
        "svgSource",
        "svgSourceAsset",
        "svgWidth",
        "svgHeight",
        "importNotes",
    ] {
        if let Some(value) = new_data.get(key) {
            root_data.insert(key, value.clone());
        }
    }
    for mut layer in imported {
        if let Some(group) = field(&layer, "group").and_then(|id| remap.get(&id)) {
            values::obj(&mut layer).insert("group", values::s(group));
        }
        if let Some(old) = svg_id(&layer).and_then(|id| by_svg_id.remove(&id)) {
            layer = refresh_layer(old, layer);
        }
        new_layers.push(layer);
    }

    let mut notes = root_data
        .get("importNotes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for layer in stack.iter_mut() {
        if field(layer, "id").is_some_and(|id| member_ids.contains(&id))
            && let Some(id) = svg_id(layer)
            && by_svg_id.contains_key(&id)
        {
            values::obj(layer).insert("on", Value::Bool(false));
            notes.push(values::s(&format!(
                "{} was removed from the SVG and hidden.",
                field(layer, "name").unwrap_or(id)
            )));
        }
    }
    root_data.insert("importNotes", Value::Array(notes));
    values::obj(&mut root).insert("d", Value::Object(root_data));
    stack[index] = root;
    let refreshed: HashSet<_> = new_layers
        .iter()
        .filter_map(|layer| field(layer, "id"))
        .collect();
    stack.retain(|layer| field(layer, "id").is_none_or(|id| !refreshed.contains(&id)));
    let index = stack
        .iter()
        .position(|layer| values::text(layer, "id") == Some(&root_id))
        .unwrap();
    stack.splice(index + 1..index + 1, new_layers);
    Ok(())
}

fn refresh_layer(mut old: Value, new: Value) -> Value {
    let mut data = old
        .get("d")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let incoming = new
        .get("d")
        .and_then(Value::as_object)
        .expect("built layer content");
    if let Some(paths) = incoming.get("paths") {
        data.insert("paths", refresh_paths(data.get("paths"), paths));
    }
    for key in ["w", "h", "compound"] {
        if let Some(value) = incoming.get(key) {
            data.insert(key, value.clone());
        }
    }
    let fields = values::obj(&mut old);
    fields.insert("d", Value::Object(data));
    refresh_decorations(fields, &new, "masks", "mSvg");
    refresh_decorations(fields, &new, "fx", "fSvg");
    for key in ["type", "group", "on"] {
        if let Some(value) = new.get(key) {
            fields.insert(key, value.clone());
        }
    }
    // Apply the new authored transform, keeping any transform keys/expressions.
    if let (Some(Value::Object(previous)), Some(replacement)) =
        (fields.get_mut("p"), new.get("p").and_then(Value::as_object))
    {
        refresh_channels(previous, replacement);
    }
    old
}

// Replace effects and clip paths that came from this import. User-added
// masks/effects and animation on the previous imported records survive.
fn refresh_decorations(fields: &mut Map, incoming: &Value, key: &str, prefix: &str) {
    let existing = fields
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let is_imported =
        |record: &Value| values::text(record, "id").is_some_and(|id| id.starts_with(prefix));
    let mut old = existing.iter().filter(|record| is_imported(record));
    let replacements = incoming
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut result: Vec<_> = existing
        .iter()
        .filter(|record| !is_imported(record))
        .cloned()
        .collect();
    for fresh in replacements {
        let Some(previous) = old.next() else {
            result.push(fresh.clone());
            continue;
        };
        let mut replacement = previous.clone();
        let fields = values::obj(&mut replacement);
        if let (Some(Value::Object(p)), Some(next)) = (
            fields.get_mut("p"),
            fresh.get("p").and_then(Value::as_object),
        ) {
            refresh_channels(p, next);
        }
        if let Some(path) = fresh.get("path") {
            let paths = Value::Array(vec![path.clone()]);
            let previous_paths = fields.get("path").map(|p| Value::Array(vec![p.clone()]));
            let merged = refresh_paths(previous_paths.as_ref(), &paths);
            if let Some(path) = merged.as_array().and_then(|paths| paths.first()) {
                fields.insert("path", path.clone());
            }
        }
        for key in ["name", "shape", "mode"] {
            if let Some(value) = fresh.get(key)
                && !fields.get(key).is_some_and(is_animated)
            {
                fields.insert(key, value.clone());
            }
        }
        result.push(replacement);
    }
    result.extend(old.filter(|record| has_animation(record)).cloned());
    fields.insert(key, Value::Array(result));
}

fn refresh_paths(old: Option<&Value>, new: &Value) -> Value {
    let old = old
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut paths = Vec::new();
    if let Some(new) = new.as_array() {
        for (index, fresh) in new.iter().enumerate() {
            let Some(previous) = old.get(index) else {
                paths.push(fresh.clone());
                continue;
            };
            let mut path = previous.clone();
            let records = values::obj(&mut path);
            if let (Some(Value::Object(p)), Some(fresh_p)) = (
                records.get_mut("p"),
                fresh.get("p").and_then(Value::as_object),
            ) {
                let previous_geometry = p.get("path").and_then(|channel| channel.get("v")).cloned();
                refresh_channels(p, fresh_p);
                if let Some(old) = previous_geometry
                    && let Some(Value::Object(path)) = p.get_mut("path")
                    && let Some(Value::Object(geometry)) = path.get_mut("v")
                {
                    keep_point_ids(&old, geometry);
                }
                for key in ["fillGroup", "fillRule"] {
                    match fresh_p.get(key) {
                        Some(value) => {
                            p.insert(key, value.clone());
                        }
                        None => {
                            p.remove(key);
                        }
                    }
                }
            }
            for key in ["fillPaint", "strokePaint", "strokeStyle"] {
                match fresh.get(key) {
                    Some(value) => {
                        let mut value = value.clone();
                        if let (Some(previous), Some(next)) = (
                            records.get(key).and_then(Value::as_object),
                            value.as_object_mut(),
                        ) {
                            for (name, channel) in previous.iter() {
                                let name = name.to_string_lossy();
                                if is_animated(channel) {
                                    let mut channel = channel.clone();
                                    if let Some(base) =
                                        next.get(name.as_str()).and_then(|value| value.get("v"))
                                    {
                                        values::obj(&mut channel).insert("v", base.clone());
                                    }
                                    next.insert(name.as_str(), channel);
                                }
                            }
                        }
                        records.insert(key, value);
                    }
                    None if !records.get(key).is_some_and(has_animation) => {
                        records.remove(key);
                    }
                    None => {}
                }
            }
            if let Some(vertices) = fresh.get("vertices").and_then(Value::as_array) {
                let old_vertices = records.get("vertices").and_then(Value::as_array);
                let mut vertices = vertices.clone();
                for (index, vertex) in vertices.iter_mut().enumerate() {
                    if let Some(old) = old_vertices.and_then(|vertices| vertices.get(index)) {
                        let fields = values::obj(vertex);
                        if let Some(id) = old.get("id") {
                            fields.insert("id", id.clone());
                        }
                        if let (Some(Value::Object(new)), Some(old)) =
                            (fields.get_mut("p"), old.get("p").and_then(Value::as_object))
                        {
                            for (name, channel) in old.iter() {
                                if is_animated(channel) {
                                    let mut channel = channel.clone();
                                    let name = name.to_string_lossy();
                                    if let Some(base) =
                                        new.get(name.as_str()).and_then(|value| value.get("v"))
                                    {
                                        values::obj(&mut channel).insert("v", base.clone());
                                    }
                                    new.insert(name.as_str(), channel);
                                }
                            }
                        }
                    }
                }
                if let Some(old) = old_vertices {
                    let added = vertices.len();
                    vertices.extend(old.iter().skip(added).filter(|v| has_animation(v)).cloned());
                }
                records.insert("vertices", Value::Array(vertices));
            }
            paths.push(path);
        }
    }
    let added = paths.len();
    paths.extend(
        old.iter()
            .skip(added)
            .filter(|path| has_animation(path))
            .cloned(),
    );
    Value::Array(paths)
}

fn keep_point_ids(previous: &Value, replacement: &mut Map) {
    let Some(old) = previous.get("contours").and_then(Value::as_array) else {
        return;
    };
    let Some(Value::Array(contours)) = replacement.get_mut("contours") else {
        return;
    };
    for (previous, replacement) in old.iter().zip(contours) {
        let Some(old) = previous.get("points").and_then(Value::as_array) else {
            continue;
        };
        let Some(Value::Array(points)) = values::obj(replacement).get_mut("points") else {
            continue;
        };
        for (old, point) in old.iter().zip(points) {
            if let Some(id) = old.get("id") {
                values::obj(point).insert("id", id.clone());
            }
        }
    }
}

fn refresh_channels(previous: &mut Map, replacement: &Map) {
    for (key, fresh) in replacement.iter() {
        let key = key.to_string_lossy();
        if let Some(Value::Object(channel)) = previous.get_mut(key.as_str())
            && let Some(value) = fresh.get("v")
        {
            channel.insert("v", value.clone());
        } else {
            previous.insert(key.as_str(), fresh.clone());
        }
    }
}

fn is_animated(value: &Value) -> bool {
    value
        .get("kf")
        .and_then(Value::as_array)
        .is_some_and(|keys| !keys.is_empty())
        || values::text(value, "expr").is_some_and(|expr| !expr.is_empty())
}

fn has_animation(value: &Value) -> bool {
    is_animated(value)
        || value
            .as_object()
            .is_some_and(|object| object.iter().any(|(_, field)| has_animation(field)))
        || value
            .as_array()
            .is_some_and(|array| array.iter().any(has_animation))
}

pub(super) fn flatten(
    cx: &mut Cx<'_>,
    group: &str,
    image: &str,
    time: f64,
) -> Result<(), CommandError> {
    let (loc, layer) = cx.layer_mut_checked(group)?;
    let bad_source =
        || CommandError::Invalid("The group's SVG asset is no longer available".into());
    let d = layer.get("d").ok_or_else(bad_source)?;
    let asset = values::text(d, "svgSourceAsset").ok_or_else(bad_source)?;
    if values::text(&layer, "type") != Some("group") {
        return Err(bad_source());
    }
    let root = cx.root();
    if root
        .get("assets")
        .and_then(|assets| assets.get(asset))
        .is_none()
    {
        return Err(bad_source());
    }
    let size = |name| {
        d.get(name)
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.)
            .ok_or_else(bad_source)
    };
    let (w, h) = (size("svgWidth")?, size("svgHeight")?);
    let mut content = Map::new();
    content.insert("asset", values::s(asset));
    content.insert("w", Value::Number(w));
    content.insert("h", Value::Number(h));
    let add = super::AddLayer {
        id: image.into(),
        layer_type: "image".into(),
        comp: loc.comp_id.clone(),
        name: field(&layer, "name"),
        from: layer.get("from").and_then(Value::as_f64),
        duration: layer.get("dur").and_then(Value::as_f64),
        content,
        properties: Map::new(),
        color: field(&layer, "color"),
        index: None,
        parent: None,
        blend: field(&layer, "blend"),
        motion_blur: layer.get("mblur").and_then(Value::as_bool),
        visible: layer.get("on").and_then(Value::as_bool),
        shy: layer.get("shy").and_then(Value::as_bool),
        collapsed: None,
        track: None,
        time,
    };
    let mut replacement = build_layer(cx, &add)?;
    let fields = values::obj(&mut replacement);
    for key in ["group", "parent", "track"] {
        if let Some(value) = layer.get(key) {
            fields.insert(key, value.clone());
        }
    }
    if let Some(mut properties) = layer.get("p").and_then(Value::as_object).cloned() {
        for (key, delta) in [("anchor.x", w / 2.), ("anchor.y", h / 2.)] {
            if let Some(Value::Object(channel)) = properties.get_mut(key) {
                shift(channel, delta);
                if let Some(Value::Array(keys)) = channel.get_mut("kf") {
                    for key in keys {
                        shift(values::obj(key), delta);
                    }
                }
            }
        }
        fields.insert("p", Value::Object(properties));
    }
    // Use normal group deletion for lock checks, mattes and parent cleanup.
    super::delete_layers(cx, &[group.into()], time)?;
    let mut layers = cx.layers(loc.comp_id.as_deref());
    layers.insert(loc.index.min(layers.len()), replacement);
    write_layers(cx, loc.comp_id.as_deref(), normalize_group_stack(layers))
}

fn shift(record: &mut Map, delta: f64) {
    if let Some(value) = record.get("v").and_then(Value::as_f64) {
        record.insert("v", Value::Number(value - delta));
    }
}
