//! The Outliner: everything in the open composition's 3D scene as one tree,
//! with a model's parts under it. It reads and selects; the selected thing's
//! values are Properties'.
use super::*;
use pm_kernel::{Call, LayerCommand, SelectionCall, WriteBody, commands::layers::LayerPatch};
use pm_panel_studio3d::properties::{active_part, select_part};

/// One row before it has its place: a layer of the scene, or a group or null
/// that carries some.
struct Entry {
    info: pm_kernel::model::LayerInfo,
    kind: &'static str,
}

/// What the row's mark shows, or `None` for a layer outside the scene.
fn scene_kind(layer: &pm_model::Node, kind: &str) -> Option<&'static str> {
    use pm_scene3d::schema::Role;
    if let Some(role) = pm_scene3d::layer_role(layer) {
        return Some(match role {
            Role::Object => "model3d",
            Role::Light => "light3d",
            Role::Camera => "camera3d",
        });
    }
    let deep = layer.get("threeD").is_some_and(|node| matches!(node.kind(), pm_model::NodeKind::Bool(true)));
    deep.then(|| match kind {
        "text" => "text",
        "shape" => "shape",
        "solid" => "solid",
        "image" => "image",
        "video" => "video",
        "precomp" => "precomp",
        "group" => "group",
        "null" => "null",
        _ => "extension",
    })
}

impl Properties {
    /// `{open, rows, part}`: rows in the timeline's order, each layer after
    /// what carries it (its parent, else its group), with its `depth`.
    pub(crate) fn scene_tree(&mut self, model: &mut Inspector, time: f64) -> Result<Value, String> {
        let p = model.published().clone();
        let empty = json!({"open":true,"rows":[],"part":null});
        let Some(root) = p.snapshot.root() else { return Ok(empty) };
        let comp = p.snapshot.open_comp();
        let Some(node) = pm_kernel::model::comp_node(root, comp.as_deref()) else { return Ok(empty) };
        let nodes: Vec<_> = pm_kernel::model::layers_of(node).collect();
        let infos = pm_kernel::model::list_layers(root, comp.as_deref());
        let mut kinds: BTreeMap<String, &'static str> = infos
            .iter()
            .filter_map(|info| Some((info.id.clone(), scene_kind(nodes.get(info.index)?, &info.kind)?)))
            .collect();
        if kinds.is_empty() {
            return Ok(empty);
        }
        // What carries a scene layer belongs to the tree too, up to the top.
        let by_id: BTreeMap<&str, &pm_kernel::model::LayerInfo> =
            infos.iter().map(|info| (info.id.as_str(), info)).collect();
        for id in kinds.keys().cloned().collect::<Vec<_>>() {
            let mut at = by_id[id.as_str()];
            while let Some(up) = at.group.as_deref().and_then(|id| by_id.get(id))
                && !kinds.contains_key(&up.id)
            {
                kinds.insert(up.id.clone(), "group");
                at = up;
            }
        }
        let entries: Vec<Entry> = infos
            .iter()
            .filter_map(|info| Some(Entry { kind: kinds.get(&info.id)?, info: info.clone() }))
            .collect();
        let parent_of = |info: &pm_kernel::model::LayerInfo| {
            [&info.parent, &info.group]
                .into_iter()
                .flatten()
                .find(|id| **id != info.id && kinds.contains_key(*id))
                .cloned()
        };
        let mut order: Vec<(usize, usize, Option<String>)> = vec![];
        let mut seen = std::collections::BTreeSet::new();
        fn place(
            up: Option<&str>,
            depth: usize,
            parents: &[Option<String>],
            entries: &[Entry],
            seen: &mut std::collections::BTreeSet<usize>,
            order: &mut Vec<(usize, usize, Option<String>)>,
        ) {
            for (index, parent) in parents.iter().enumerate() {
                if parent.as_deref() == up && seen.insert(index) {
                    order.push((index, depth, parent.clone()));
                    place(Some(&entries[index].info.id), depth + 1, parents, entries, seen, order);
                }
            }
        }
        let parents: Vec<_> = entries.iter().map(|entry| parent_of(&entry.info)).collect();
        place(None, 0, &parents, &entries, &mut seen, &mut order);
        // A ring of parents has no top; its layers still have rows.
        for index in 0..entries.len() {
            if seen.insert(index) {
                order.push((index, 0, None));
            }
        }
        let active = active_part(&p.selection).map(|(layer, key)| (layer.to_owned(), key.to_owned()));
        let mut rows = Vec::with_capacity(order.len());
        for (index, depth, parent) in order {
            let Entry { info, kind } = &entries[index];
            let children = parents.iter().filter(|p| p.as_deref() == Some(&info.id)).count();
            let parts = if *kind == "model3d" {
                match nodes.get(info.index).map(|n| crate::data::wire(&n.to_value())) {
                    Some(record) => self.scene_parts(model, &info.id, &record, time)?,
                    None => vec![],
                }
            } else {
                vec![]
            };
            rows.push(json!({
                "id":info.id, "label":info.name, "kind":kind, "depth":depth, "parent":parent,
                "children":children, "visible":info.visible, "locked":info.effectively_locked,
                "selected":p.selection.layers().contains(&info.id), "parts":parts,
            }));
        }
        Ok(json!({
            "open":true, "rows":rows,
            "part":active.map(|(layer, key)| json!({"layer":layer,"key":key})),
        }))
    }

    /// A model's parts as rows, none for a primitive (its one part is itself).
    fn scene_parts(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        record: &Value,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let object = &record["d"]["data"]["object"];
        let Some(asset) = object["source"]["assetId"].as_str() else { return Ok(vec![]) };
        let parts = self.listed_parts(asset, object);
        if parts.len() < 2 {
            return Ok(vec![]);
        }
        self.part_items(model, layer, asset, object, &parts, time)
    }

    /// An Outliner action as a kernel request: `{type:"select", layers, part?}`,
    /// `{type:"visible", layer, part?, value}` or `{type:"rename", layer, name}`.
    pub(crate) fn scene_intent(
        &self,
        model: &Inspector,
        caller: Caller,
        args: &Value,
        time: f64,
    ) -> Result<Request, String> {
        let p = model.published();
        let root = p.snapshot.root().ok_or("No open project")?;
        let known = |id: &str| {
            pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref()).is_some_and(|comp| {
                pm_kernel::model::layers_of(comp)
                    .any(|layer| layer.get("id").is_some_and(|node| pm_eval::node::is_str(Some(node), id)))
            })
        };
        let layer = || args["layer"].as_str().filter(|id| known(id)).ok_or("That layer is gone");
        let edit = |label: Option<String>, commands: Vec<pm_kernel::Command>| {
            Request::new(caller, Call::Transact {
                label,
                expected_revision: Some(p.revision()),
                body: WriteBody::Commands(commands),
            })
        };
        match args["type"].as_str().unwrap_or("") {
            "select" => {
                let ids: Vec<String> = args["layers"].as_array().into_iter().flatten()
                    .filter_map(Value::as_str).filter(|id| known(id)).map(str::to_owned).collect();
                let part = match (args["part"].as_str(), ids.as_slice()) {
                    (Some(key), [layer]) => select_part(layer, Some(key)).map_err(|e| e.to_string())?,
                    (Some(_), _) => return Err("Choose one model part".into()),
                    (None, _) => SelectionCall::Channel(None),
                };
                let layers = SelectionCall::Layers { ids, add: false };
                Ok(Request::new(caller, SelectionCall::Batch(vec![layers, part]).user()))
            }
            "visible" => {
                let layer = layer()?;
                let value = args["value"].as_bool().ok_or("Expected on or off")?;
                if let Some(key) = args["part"].as_str() {
                    if !model.editable(layer) {
                        return Err("This model is locked".into());
                    }
                    // Names are per model: two may use the same part keys.
                    let name = pm_kernel::model::find_layer(root, layer)
                        .and_then(|at| pm_kernel::model::layer_at(root, &at))
                        .and_then(|node| node.get("d")?.get("data")?.get("object")?.get("source")?.get("assetId"))
                        .and_then(|node| node.to_value().as_str().map(str::to_owned))
                        .and_then(|asset| self.model_parts.get(&asset)?.iter().find(|part| part.key == key))
                        .map(|part| part.name.clone())
                        .unwrap_or_default();
                    let (label, commands) = pm_panel_studio3d::properties::layer_part_control(
                        p, layer, time, key, "visible", &name, json!(value),
                    ).map_err(|e| e.to_string())?;
                    return Ok(edit(Some(label), commands));
                }
                let patch = LayerPatch { visible: Some(value), ..Default::default() };
                Ok(edit(None, vec![LayerCommand::Set { layer_id: layer.into(), patch }.into()]))
            }
            "rename" => {
                let name = args["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).ok_or("Type a name")?;
                let patch = LayerPatch { name: Some(name.into()), ..Default::default() };
                Ok(edit(None, vec![LayerCommand::Set { layer_id: layer()?.into(), patch }.into()]))
            }
            _ => Err("Unknown Outliner action".into()),
        }
    }
}
