use crate::{Automation, Error, Result, json_value, model};
use pm_kernel::DocumentStore;
use serde_json::{Value, json};
fn count(a: &Value, k: &str, default: usize) -> usize {
    a[k].as_u64().map(|n| n as usize).unwrap_or(default)
}
fn round(n: f64) -> f64 {
    (n * 1000.).round() / 1000.
}
pub fn properties(layer: &Value) -> Vec<(String, Value)> {
    fn collect(v: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
        if let Some(o) = v.as_object() {
            for (k, v) in o {
                if v.get("kf").is_some() {
                    out.push((format!("{prefix}{k}"), v.clone()));
                }
            }
        }
    }
    let mut out = vec![];
    collect(&layer["p"], "", &mut out);
    collect(&layer["d"], "c.", &mut out);
    for k in ["blend", "mblur", "matteMode"] {
        if layer[k].get("kf").is_some() {
            out.push((format!("l.{k}"), layer[k].clone()));
        }
    }
    if let Some(a) = layer["fx"].as_array() {
        for fx in a {
            if fx["on"].get("kf").is_some() {
                out.push((
                    format!("{}.$enabled", fx["id"].as_str().unwrap_or("")),
                    fx["on"].clone(),
                ));
            }
            collect(
                &fx["p"],
                &format!("{}.", fx["id"].as_str().unwrap_or("")),
                &mut out,
            );
        }
    }
    out
}
fn at_path<'a>(root: &'a Value, path: &Value) -> Option<&'a Value> {
    let mut v = root;
    for p in path.as_array()? {
        v = if let Some(k) = p.as_str() {
            v.get(k)?
        } else {
            v.get(p.as_u64()? as usize)?
        };
    }
    Some(v)
}

pub(crate) fn session_summary(view: &crate::automation::ProjectView) -> Result<Value> {
    use pm_kernel::model::layers_of;
    use pm_model::{Node, NodeKind};

    // Budget for JSON embedded in MCP text, where quotes and escapes cost twice.
    fn fits(budget: &mut usize, value: &Value) -> bool {
        let cost = json!(value.to_string()).to_string().len() + 4;
        if cost > *budget {
            return false;
        }
        *budget -= cost;
        true
    }
    fn name(node: Option<&Node>) -> String {
        node.and_then(str_of).unwrap_or("").chars().take(100).collect()
    }
    fn str_of(node: &Node) -> Option<&str> {
        match node.kind() {
            NodeKind::String(text) => text.as_str(),
            _ => None,
        }
    }
    fn ids(ids: &[String], budget: &mut usize) -> Vec<Value> {
        ids.iter().take(100).map(|id| json!(id))
            .take_while(|id| fits(budget, id)).collect()
    }
    let root = view.snapshot.root().ok_or_else(|| Error::invalid("Missing document"))?;
    let open = view.snapshot.render_comp();
    let comps = match root.get("comps").map(Node::kind) {
        Some(NodeKind::Object(comps)) if !comps.is_empty() => Some(comps),
        _ => None,
    };
    let composition_count = comps.map_or(1, |c| c.len());
    let rows: Box<dyn Iterator<Item = (&str, &Node)>> = match comps {
        Some(comps) => Box::new(comps.get(open.as_bytes()).map(|c| (open.as_str(), c))
            .into_iter().chain(comps.iter().filter_map(|(id, c)| {
                id.as_str().filter(|id| *id != open).map(|id| (id, c))
            }))),
        None => Box::new(std::iter::once((open.as_str(), root))),
    };
    let mut selection_budget = 3_000;
    let selection_layers = ids(view.selection.layers(), &mut selection_budget);
    let selection_keys = ids(view.selection.keys(), &mut selection_budget);
    let mut budget = 11_000;
    let mut compositions = Vec::new();
    for (id, comp) in rows.take(64) {
        let count = layers_of(comp).count();
        let number = |key| match comp.get(key).map(Node::kind) {
            Some(NodeKind::Number(number)) => Some(*number),
            _ => None,
        };
        let mut row = json!({
            "id":id,"name":name(if comps.is_none() { comp.get("compName").or_else(|| comp.get("name")) } else { comp.get("name") }),
            "width":number("w"),"height":number("h"),"fps":number("fps"),"duration":number("dur"),
            "open":id==open,"layerCount":count,"layers":[]
        });
        if !fits(&mut budget, &row) {
            break;
        }
        // Leave room for other compositions, even if this one's names are long.
        let mut layer_budget = budget.min(10_000 / composition_count.min(64));
        let mut layers = Vec::new();
        for layer in layers_of(comp).take(24) {
            let layer = json!({"id":layer.get("id").and_then(str_of),
                "name":name(layer.get("name")),"type":layer.get("type").and_then(str_of)});
            if !fits(&mut layer_budget, &layer) || !fits(&mut budget, &layer) {
                break;
            }
            layers.push(layer);
        }
        row["layers"] = json!(layers);
        compositions.push(row);
    }
    let channel = view.selection.channel().map(|c| json!(c)).filter(|c| fits(&mut selection_budget, c));
    let media_count = match root.get("assets").map(Node::kind) {
        Some(NodeKind::Object(assets)) => assets.len(),
        _ => 0,
    };
    Ok(json!({
        "compositions":compositions,"compositionCount":composition_count,
        "selection":{"layers":selection_layers,"keys":selection_keys,"chan":channel,
            "layerCount":view.selection.layers().len(),"keyCount":view.selection.keys().len()},
        "mediaCount":media_count
    }))
}

/// The open composition's id and name (a project without compositions is
/// its own).
pub fn open_composition(host: &Automation, id: &str) -> Result<(String, String)> {
    let view = host.original_view(id)?;
    open_composition_from_snapshot(&view.snapshot, id)
}
pub(crate) fn open_composition_from_snapshot(
    snapshot: &pm_kernel::Snapshot,
    id: &str,
) -> Result<(String, String)> {
    let root = snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let text = |node: Option<&pm_model::Node>| {
        node.and_then(|n| match n.kind() {
            pm_model::NodeKind::String(text) => text.as_str().map(str::to_owned),
            _ => None,
        })
    };
    let open = text(root.get("compId"));
    let name = open
        .as_deref()
        .and_then(|comp| root.get("comps").and_then(|comps| comps.get(comp)))
        .and_then(|comp| text(comp.get("name")))
        .or_else(|| text(root.get("compName")))
        .or_else(|| text(root.get("name")))
        .unwrap_or_default();
    Ok((open.unwrap_or_else(|| id.to_owned()), name))
}
/// What a read says when the open composition is not the one at the last
/// read: the person opened another (or a command did). Reads and edits
/// without a compositionId follow the open composition, except an app run's,
/// which stay in the composition it works in (`own`).
pub fn composition_change(
    seen: Option<&(String, String)>,
    now: &(String, String),
    own: Option<&str>,
) -> Option<Value> {
    let (was, was_name) = seen.filter(|seen| seen.0 != now.0)?;
    let (id, name) = now;
    let message = match own {
        Some(own) if own == id => return None,
        Some(own) => format!(
            "The person opened “{name}” ({id}). You are still working in {own}: reads and edits without a compositionId stay there. pm.compositions.with(\"{id}\", …) works in theirs."
        ),
        None => format!(
            "The open composition is now “{name}” ({id}); at your last read it was “{was_name}” ({was}). The person opened it (or a command did): nothing was lost, and “{was_name}” is unchanged. Reads and edits without a compositionId now target “{name}”; pass compositionId \"{was}\" (pm.compositions.with in a script) to keep working in “{was_name}”."
        ),
    };
    Some(
        json!({"from":{"id":was,"name":was_name},"to":{"id":id,"name":name},"message":message}),
    )
}

/// The other composition a layer is in, as an error's hint.
pub(crate) fn layer_elsewhere(root: &pm_model::Node, layer: &str) -> Option<String> {
    let comps = match root.get("comps").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Object(comps)) => comps,
        _ => return None,
    };
    comps.iter().find_map(|(id, comp)| {
        pm_kernel::model::layers_of(comp)
            .any(|l| node_str(l.get("id")) == Some(layer))
            .then(|| {
                let name = node_str(comp.get("name")).unwrap_or_default();
                format!(
                    "It is in the composition “{name}” ({id}): pm.compositions.with(\"{id}\", async (pm) => …) edits it there."
                )
            })
    })
}

fn node_str(n: Option<&pm_model::Node>) -> Option<&str> {
    match n?.kind() {
        pm_model::NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}
fn node_num(n: Option<&pm_model::Node>) -> Option<f64> {
    match n?.kind() {
        pm_model::NodeKind::Number(v) => Some(*v),
        _ => None,
    }
}
fn node_json(n: Option<&pm_model::Node>) -> Value {
    n.map_or(Value::Null, |node| json_value(&node.to_value()))
}
fn comp_summary(id: &str, c: &pm_model::Node, open: Option<&str>) -> Value {
    let layer_count = pm_kernel::model::layers_of(c).count();
    json!({
        "id": id,
        "name": node_json(c.get("name")),
        "width": node_json(c.get("w")),
        "height": node_json(c.get("h")),
        "fps": node_json(c.get("fps")),
        "duration": node_json(c.get("dur")),
        "layerCount": layer_count,
        "open": Some(id) == open,
    })
}
fn assets_from_root(root: &pm_model::Node) -> Vec<&pm_model::Node> {
    use pm_kernel::asset_order::{FIELD, arrange};
    let Some(pm_model::NodeKind::Object(assets)) = root.get("assets").map(pm_model::Node::kind)
    else {
        return Vec::new();
    };
    let order = root.get(FIELD);
    let keys: Vec<pm_model::JsString> = assets
        .keys()
        .filter_map(|k| k.as_str().map(pm_model::JsString::from))
        .collect();
    arrange(keys, &|id| {
        node_num(order.and_then(|o| o.get(id.as_str()?)))
    })
    .into_iter()
    .filter_map(|id| assets.get(id.as_str()?.as_bytes()))
    .collect()
}

pub fn project_state(host: &Automation, id: &str, a: &Value) -> Result<Value> {
    project_state_at(host, id, a, host.selection(id)?, host.playhead(id))
}
pub(crate) fn compositions_summary(root: &pm_model::Node) -> Vec<Value> {
    let open = node_str(root.get("compId"));
    let mut compositions = match root.get("comps").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Object(comps)) if !comps.is_empty() => comps
            .iter()
            .filter_map(|(cid, c)| cid.as_str().map(|cid| comp_summary(cid, c, open)))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    if compositions.is_empty() {
        let cid = node_str(root.get("id")).unwrap_or("");
        compositions.push(comp_summary(cid, root, Some(cid)));
    }
    compositions
}
pub(crate) fn project_state_from_snapshot(
    snapshot: &pm_kernel::Snapshot,
    compositions: Vec<Value>,
    media_registry: Option<&dyn crate::media::MediaRegistry>,
    id: &str,
    a: &Value,
    selection: Value,
    time: f64,
    revision: u64,
) -> Result<Value> {
    let target = snapshot.render_comp();
    let mut result = project_state_from_document(
        &snapshot.document,
        selection,
        time,
        revision,
        a,
    )?;
    if a.get("compositionId").is_some() {
        result["composition"]["id"] = json!(target);
        if let Some(comp) = compositions.iter().find(|c| c["id"] == target) {
            result["composition"]["name"] = comp["name"].clone();
        }
    }
    result["compositions"] = json!(compositions);
    if let Some(registry) = media_registry
        && let Some(assets) = result["mediaAssets"].as_array_mut()
    {
        for asset in assets {
            let state = registry.state(id, asset["id"].as_str().unwrap_or(""));
            asset["available"] = json!(state.available);
            asset["hasAudio"] = json!(state.has_audio);
            if let Some(duration) = state.duration {
                asset["duration"] = json!(duration);
            }
        }
    }
    Ok(result)
}
pub fn project_state_at(
    host: &Automation,
    id: &str,
    a: &Value,
    selection: Value,
    time: f64,
) -> Result<Value> {
    let original = host.original_view(id)?;
    let orig_root = original
        .snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let compositions = compositions_summary(orig_root);
    let view = if host.composition.is_some() {
        host.view(id)?
    } else {
        original
    };
    project_state_from_snapshot(
        &view.snapshot,
        compositions,
        host.media_registry.as_deref(),
        id,
        a,
        selection,
        time,
        view.revision,
    )
}
/// Shared frozen digest for an immutable actor publication.
pub fn project_state_data(
    p: Value,
    selection: Value,
    time: f64,
    revision: u64,
    a: &Value,
) -> Result<Value> {
    let document = pm_model::Document::new(
        Some(pm_model::canonical::canonical_project(model(&p))),
        revision,
    );
    project_state_from_document(&document, selection, time, revision, a)
}
fn project_state_from_document(
    document: &pm_model::Document,
    selection: Value,
    time: f64,
    revision: u64,
    a: &Value,
) -> Result<Value> {
    let root = document
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let comp_id = pm_kernel::model::open_comp_id(root);
    let comp = comp_id
        .clone()
        .unwrap_or_else(|| format!("@root:{}", node_str(root.get("id")).unwrap_or("")));
    let comp_node = pm_kernel::model::comp_node(root, comp_id.as_deref())
        .ok_or_else(|| Error::invalid("Missing layers"))?;
    let total_layers = pm_kernel::model::layers_of(comp_node).count();
    let index_only = a["indexOnly"] == true;
    let offset = count(a, "layerOffset", 0);
    let layer_ids: Option<Vec<&str>> = a["layerIds"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect());
    let limit = count(
        a,
        "layerLimit",
        if let Some(ids) = &layer_ids {
            ids.len().max(1)
        } else if index_only {
            100
        } else {
            12
        },
    )
    .clamp(1, if index_only || layer_ids.is_some() { 200 } else { 50 });
    let search = a["layerSearch"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let single_id = a.get("layerId").and_then(Value::as_str);
    let has_layer_id_filter = a.get("layerId").is_some();
    let matching = pm_kernel::model::layers_of(comp_node)
        .enumerate()
        .filter(|(_, l)| {
            let lid = node_str(l.get("id"));
            (!has_layer_id_filter || (single_id.is_some() && lid == single_id))
                && layer_ids
                    .as_ref()
                    .is_none_or(|ids| lid.is_some_and(|id| ids.contains(&id)))
                && (search.is_empty()
                    || node_str(l.get("name"))
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&search)
                    || lid.unwrap_or("").to_lowercase().contains(&search))
        })
        .collect::<Vec<_>>();
    let prop_offset = count(a, "propertyOffset", 0);
    let prop_limit = count(a, "propertyLimit", 100).max(1);
    let key_offset = count(a, "keyframeOffset", 0);
    let key_limit = count(a, "keyframeLimit", 8);
    let mut queries =
        (!index_only).then(|| pm_kernel::queries::QueryContext::new(document));
    let mut page = vec![];
    for (index, layer_node) in matching.iter().skip(offset).take(limit) {
        let l = node_json(Some(layer_node));
        let mut item = json!({"index":index,"id":l["id"],"name":l["name"],"type":l["type"],"from":l["from"],"duration":l["dur"],"visible":l["on"],"locked":l["lock"],"parent":l["parent"],"group":l["group"].as_str(),"blend":l["blend"],"motionBlur":l["mblur"],"color":l["color"]});
        if let Some(label) = l.get("labelColor") { item["labelColor"] = label.clone(); }
        if let Some(controls) = l.get("smartControls") { item["smartControls"] = controls.clone(); }
        // Its transitions, so an agent can see what set_transition made
        // (type, dur, pairing); they were nowhere in the state (w188).
        for (edge, key) in [("in", "transitionIn"), ("out", "transitionOut")] {
            if l[key].is_object() {
                item["transitions"][edge] = l[key].clone();
            }
        }
        if !index_only {
            let entries = json_value(
                &queries
                    .as_mut()
                    .expect("property queries")
                    .query(&model(
                        &json!({"op":"allProps","comp":comp,"open":comp,"layer":index,"t":time}),
                    ))
                    .map_err(Error::kernel)?,
            );
            let entries = entries
                .as_array()
                .ok_or_else(|| Error::invalid("Invalid property query result"))?;
            let mut props = vec![];
            for entry in entries.iter().skip(prop_offset).take(prop_limit) {
                let key = entry["key"].as_str().unwrap_or("");
                let prop = entry["path"]
                    .get("value")
                    .or_else(|| at_path(&l, &entry["path"]))
                    .cloned()
                    .unwrap_or(Value::Null);
                let keys = prop["kf"].as_array().cloned().unwrap_or_default();
                let static_prop = prop.is_object()
                    && keys.is_empty()
                    && prop.get("expr").is_none_or(|e| e.is_null() || e == false || e == "")
                    && prop
                        .get("legacyVertices")
                        .is_none_or(|v| v.is_null() || v == false)
                    && prop
                        .get("legacyShape")
                        .is_none_or(|v| v.is_null() || v == false);
                let value = if static_prop {
                    prop.get("v").cloned().unwrap_or(Value::Null)
                } else if prop.is_number() || prop.is_boolean() || prop.is_string() {
                    // A shape animator's parameter nobody has keyed yet.
                    prop.clone()
                } else {
                    json_value(&queries.as_mut().expect("property queries").query(&model(&json!({"op":"evP","comp":comp,"open":comp,"layer":index,"t":time,"key":key,"prop":prop}))).map_err(Error::kernel)?)
                };
                // Why a failing expression leaves its property as it was, read
                // while the layer is on screen.
                let expression = prop["expr"].as_str().filter(|s| !s.is_empty());
                let problem = if expression.is_some() {
                    let from = l["from"].as_f64().unwrap_or(0.);
                    let last = (from + l["dur"].as_f64().unwrap_or(0.) - 1e-3).max(from);
                    json_value(&queries.as_mut().expect("property queries").query(&model(&json!({"op":"expressionRuntimeDiagnostic","comp":comp,"open":comp,"layer":index,"t":time.clamp(from, last),"key":key,"prop":prop}))).map_err(Error::kernel)?)
                } else {
                    Value::Null
                };
                let frames=keys.iter().skip(key_offset).take(key_limit).map(|k|json!({"time":round(k["t"].as_f64().unwrap_or(0.)),"compositionTime":round(l["from"].as_f64().unwrap_or(0.)+k["t"].as_f64().unwrap_or(0.)),"value":k["v"],"hold":k["hold"]==true})).collect::<Vec<_>>();
                props.push(json!({"path":key,"value":value,"keyframeCount":keys.len(),"nextKeyframeOffset":if key_limit>0&&key_offset.saturating_add(key_limit)<keys.len(){Some(key_offset+key_limit)}else{None},"keyframes":frames,"expression":expression,"handEdited":l["locked_intent"].get(key).is_some_and(|v|!v.is_null()&&v!=&json!(false))||l["locked_intent"].get(key.split('.').next().unwrap_or("")).is_some_and(|v|!v.is_null()&&v!=&json!(false))}));
                if problem.is_string() {
                    props.last_mut().expect("just pushed")["error"] = problem;
                }
            }
            item["content"] = if l["type"] == "captions" {
                caption_digest(&l, a)
            } else {
                l.get("d").cloned().unwrap_or(json!({}))
            };
            item["masks"]=json!(l["masks"].as_array().unwrap_or(&vec![]).iter().map(|m|json!({"id":m["id"],"name":m["name"],"shape":m["shape"],"mode":m["mode"],"on":m["on"],"inverted":m["inverted"]==true,"hasPath":!m["path"].is_null(),"vertices":m["path"]["vertices"].as_array().map_or(0,Vec::len)})).collect::<Vec<_>>());
            item["propertyCount"] = json!(entries.len());
            item["nextPropertyOffset"] =
                json!(if prop_offset.saturating_add(prop_limit) < entries.len() {
                    Some(prop_offset + prop_limit)
                } else {
                    None
                });
            item["properties"] = json!(props);
            item["effects"] = json!(
                l["fx"]
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .map(|fx| json!({"id":fx["id"],"type":fx["type"],"enabled":fx["on"]}))
                    .collect::<Vec<_>>()
            );
            // The audio chain, when there is one; its parameter values are
            // in `properties` (`<effect id>.<key>`).
            if let Some(role) = l["audioRole"].as_str() {
            item["audioRole"] = json!(role);
        }
        if let Some(chain) = l["audioFx"].as_array().filter(|c| !c.is_empty()) {
                item["audioEffects"] = json!(
                    chain
                        .iter()
                        .map(|fx| json!({"id":fx["id"],"type":fx["type"],"enabled":fx["on"],"inputs":fx.get("inputs").cloned().unwrap_or(json!({}))}))
                        .collect::<Vec<_>>()
                );
            }
            item["textLayout"] = Value::Null; // fonts/layout host is a pending engine integration.
        }
        page.push(item);
    }
    let ordered_assets = if index_only {
        Vec::new()
    } else {
        assets_from_root(root)
    };
    let media: Vec<Value> = ordered_assets
        .iter()
        .filter(|a| matches!(node_str(a.get("kind")), Some("video" | "audio")))
        .map(|a| {
            let mut v = json!({
                "id": node_json(a.get("id")),
                "name": node_json(a.get("name")),
                "kind": node_json(a.get("kind")),
                "duration": node_json(a.get("dur")),
                "available": false,
                "hasAudio": false
            });
            for k in ["w", "h"] {
                if let Some(n) = a.get(k) {
                    v[if k == "w" { "width" } else { "height" }] = node_json(Some(n));
                }
            }
            v
        })
        .collect();
    let models: Vec<Value> = ordered_assets
        .iter()
        .filter(|a| matches!(node_str(a.get("kind")), Some("model" | "image")))
        .map(|a| {
            let mut o = json!({
                "id": node_json(a.get("id")),
                "name": node_json(a.get("name")),
                "kind": node_json(a.get("kind")),
            });
            if let Some(f) = a.get("format") {
                o["format"] = node_json(Some(f));
            }
            o
        })
        .collect();
    let proj_id = node_json(root.get("id"));
    let proj_name = node_json(root.get("name"));
    let comp_name_val = comp_node
        .get("name")
        .or_else(|| root.get("compName"))
        .or_else(|| root.get("name"));
    let comp_out_id = comp_id
        .as_deref()
        .map(|s| json!(s))
        .unwrap_or_else(|| proj_id.clone());
    let mut state = json!({
        "projectId": proj_id,
        "projectName": proj_name,
        "composition": {
            "id": comp_out_id,
            "name": node_json(comp_name_val),
            "width": node_json(comp_node.get("w")),
            "height": node_json(comp_node.get("h")),
            "fps": node_json(comp_node.get("fps")),
            "duration": node_json(comp_node.get("dur")),
            "workArea": node_json(comp_node.get("work")),
            "background": node_json(comp_node.get("backgroundFill").or_else(|| comp_node.get("bg"))),
            "playhead": round(time),
            "revision": revision
        },
        "layerCount": total_layers,
        "mediaAssets": media,
        "videoEditingTool": "edit_video",
        "threeDEditingTool": "edit_3d",
        "modelAssets": models,
        "selection": selection,
        "layers": page,
        "parameters": if index_only { json!({}) } else { comp_node.get("params").map_or_else(|| json!({}), |n| node_json(Some(n))) },
        "availableOperations": crate::commands::OPERATIONS,
        "availableCapabilities": null,
        "pagination": {
            "layerOffset": offset,
            "layerLimit": limit,
            "matchingLayerCount": matching.len(),
            "nextLayerOffset": if offset.saturating_add(page.len()) < matching.len() { Some(offset + page.len()) } else { None },
            "indexOnly": index_only,
            "keyframeOffset": key_offset,
            "propertyOffset": prop_offset,
            "propertyLimit": prop_limit,
            "note": "This page is not the whole composition. Discover all targets with indexOnly=true and follow nextLayerOffset until null, or search with layerSearch. Then read layerId and nextPropertyOffset/keyframeOffset for complete target properties. Omitted layers and channels still exist. inputs/powermove-project.json is only the run-start snapshot."
        }
    });
    // Comments the person left, said only when there are some.
    if let Some(counts) = crate::comments::counts(root) {
        state["comments"] = counts;
    }
    if a["comments"] == true {
        state["commentThreads"] = json!(crate::comments::list(root));
    }
    // The master bus chain, when there is one.
    if let Some(chain_node) = comp_node.get("audioFx") {
        let chain = node_json(Some(chain_node));
        if chain.as_array().is_some_and(|c| !c.is_empty()) {
            state["composition"]["audioEffects"] = chain;
        }
    }
    Ok(state)
}
fn caption_digest(l: &Value, a: &Value) -> Value {
    let cues = l["d"]["cues"].as_array().cloned().unwrap_or_default();
    let offset = count(a, "cueOffset", 0);
    let limit = count(a, "cueLimit", 200);
    let from = l["from"].as_f64().unwrap_or(0.);
    json!({"style":l["d"].get("style").cloned().unwrap_or(json!({})),"language":l["d"]["language"],"cueCount":cues.len(),"cueOffset":offset,"cueTimes":"composition seconds","cues":cues.iter().skip(offset).take(limit).map(|c|{let mut v=json!({"id":c["id"],"start":round(c["start"].as_f64().unwrap_or(0.)+from),"end":round(c["end"].as_f64().unwrap_or(0.)+from),"text":c["text"]});if let Some(words)=c["words"].as_array().filter(|a|!a.is_empty()){v["words"]=json!(words.len());}v}).collect::<Vec<_>>()})
}
pub fn timeline(host: &Automation, id: &str, a: &Value) -> Result<Value> {
    let view = host.view(id)?;
    let selection = host.selection(id)?;
    let time = host.playhead(id);
    timeline_from_snapshot(
        &view.snapshot,
        view.revision,
        selection["layers"].clone(),
        time,
        a,
    )
}
/// The members of a layer its strip is made from. A layer's keyframes and
/// content stay unread: scripts read the timeline after almost every edit.
fn strip_fields(layer: &pm_model::Node) -> Value {
    const LAYER: [&str; 14] = [
        "id", "name", "type", "from", "dur", "on", "group", "parent", "lock", "solo", "shy",
        "color", "labelColor", "smartControls",
    ];
    const MEDIA: [&str; 6] = ["trim", "speed", "sourceTime", "timeRemap", "asset", "embeddedAudio"];
    let pick = |node: &pm_model::Node, keys: &[&str]| -> Value {
        let found = keys
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), node_json(Some(node.get(*key)?)))));
        Value::Object(found.collect())
    };
    let mut fields = pick(layer, &LAYER);
    if let Some(content) = layer.get("d") {
        fields["d"] = pick(content, &MEDIA);
    }
    fields
}
pub(crate) fn timeline_from_snapshot(
    snapshot: &pm_kernel::Snapshot,
    revision: u64,
    selection_layers: Value,
    time: f64,
    a: &Value,
) -> Result<Value> {
    let root = snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let comp_id = pm_kernel::model::open_comp_id(root);
    let comp_node = pm_kernel::model::comp_node(root, comp_id.as_deref())
        .ok_or_else(|| Error::invalid("Missing layers"))?;
    let offset = count(a, "offset", 0);
    let limit = count(a, "limit", 100);
    let fps = node_num(comp_node.get("fps")).unwrap_or(30.);
    let duration = node_json(comp_node.get("dur"));
    let work_area = node_json(comp_node.get("work"));
    let project_id = node_json(root.get("id"));
    let total = pm_kernel::model::layers_of(comp_node).count();
    let mut queries: Option<pm_kernel::queries::QueryContext> = None;
    let mut strips = vec![];
    for (i, layer_node) in pm_kernel::model::layers_of(comp_node)
        .enumerate()
        .skip(offset)
        .take(limit)
    {
        let l = strip_fields(layer_node);
        let from = l["from"].as_f64().unwrap_or(0.);
        let dur = l["dur"].as_f64().unwrap_or(0.);
        let visible = if l["on"].is_object() {
            let q = queries.get_or_insert_with(|| {
                pm_kernel::queries::QueryContext::new(&snapshot.document)
            });
            json_value(
                &q.evaluate(None, l["id"].as_str().unwrap(), "l.on", time)
                    .map_err(Error::kernel)?,
            )
        } else {
            l["on"].clone()
        };
        let mut v = json!({"id":l["id"],"index":i,"name":l["name"],"type":l["type"],"from":from,"end":from+dur,"duration":dur,"startFrame":(from*fps).round(),"endFrame":((from+dur)*fps).round(),"group":l["group"].as_str(),"parent":l["parent"].as_str(),"locked":l["lock"]==true,"protected":[],"visible":visible,"solo":l["solo"]==true,"shy":l["shy"]==true,"color":l["color"]});
        if let Some(label) = l.get("labelColor") { v["labelColor"] = label.clone(); }
        if let Some(controls) = l.get("smartControls") { v["smartControls"] = controls.clone(); }
        if l["type"] == "video" || l["type"] == "audio" {
            let eval = |key: &str, default: f64, queries: &mut Option<pm_kernel::queries::QueryContext>| -> Result<f64> {
                let channel = &l["d"][key];
                let animated = channel["kf"].as_array().is_some_and(|k| !k.is_empty())
                    || channel["expr"].as_str().is_some_and(|e| !e.is_empty());
                if channel.is_object() && !animated {
                    return Ok(channel["v"].as_f64().unwrap_or(default));
                }
                if channel.is_object() {
                    let q = queries.get_or_insert_with(|| {
                        pm_kernel::queries::QueryContext::new(&snapshot.document)
                    });
                    let value = json_value(
                        &q.evaluate(None, l["id"].as_str().unwrap(), &format!("c.{key}"), from)
                            .map_err(Error::kernel)?,
                    );
                    Ok(value.as_f64().unwrap_or(default))
                } else {
                    Ok(l["d"][key].as_f64().unwrap_or(default))
                }
            };
            let trim = eval("trim", 0., &mut queries)?;
            let speed = eval("speed", 1., &mut queries)?;
            let animated = ["trim", "speed", "sourceTime", "timeRemap"]
                .iter()
                .any(|k| {
                    l["d"][k]["kf"].as_array().is_some_and(|a| !a.is_empty())
                        || l["d"][k]["expr"].as_str().is_some_and(|s| !s.is_empty())
                        || *k == "timeRemap" && l["d"][k] == true
                });
            if let Some(asset) = l["d"].get("asset") {
                v["assetId"] = asset.clone();
            }
            v["sourceIn"] = json!(trim);
            v["speed"] = json!(speed);
            v["animatedTiming"] = json!(animated);
            v["sourceOut"] = if animated {
                Value::Null
            } else {
                json!(trim + dur * speed)
            };
            v["embeddedAudio"] = json!(l["d"]["embeddedAudio"] == true);
        }
        strips.push(v);
    }
    let mut out = json!({"projectId":project_id,"revision":revision,"fps":fps,"duration":duration,"playhead":time,"workArea":work_area,"selection":selection_layers,"total":total,"offset":offset,"nextOffset":if offset.saturating_add(limit)<total{Some(offset+limit)}else{None},"stackOrder":"Topmost first. Each layer has its own strip; overlaps are composited in stack order.","strips":strips});
    if a["cuts"] == true {
        let p = json_value(&pm_model::canonical::realize_project(
            snapshot
                .document
                .to_value()
                .ok_or_else(|| Error::invalid("Missing document"))?,
        ));
        out["cuts"] = json!(crate::cut_review::list(&p));
        out["held"] = json!(crate::cut_review::list_held(&p));
    }
    Ok(out)
}
/// Shared frozen timeline digest for an immutable actor publication.
pub fn timeline_data(
    p: Value,
    selection: Value,
    time: f64,
    revision: u64,
    a: &Value,
) -> Result<Value> {
    let layers = p["layers"].as_array().unwrap();
    let offset = count(a, "offset", 0);
    let limit = count(a, "limit", 100);
    let fps = p["fps"].as_f64().unwrap_or(30.);
    let mut mirror = DocumentStore::new_untitled(model(&p));
    let mut strips = vec![];
    for (i, l) in layers.iter().enumerate().skip(offset).take(limit) {
        let from = l["from"].as_f64().unwrap_or(0.);
        let dur = l["dur"].as_f64().unwrap_or(0.);
        let visible = if l["on"].is_object() {
            json_value(
                &mirror
                    .queries()
                    .evaluate(None, l["id"].as_str().unwrap(), "l.on", time)
                    .map_err(Error::kernel)?,
            )
        } else {
            l["on"].clone()
        };
        let mut v = json!({"id":l["id"],"index":i,"name":l["name"],"type":l["type"],"from":from,"end":from+dur,"duration":dur,"startFrame":(from*fps).round(),"endFrame":((from+dur)*fps).round(),"group":l["group"].as_str(),"parent":l["parent"].as_str(),"locked":l["lock"]==true,"protected":[],"visible":visible,"solo":l["solo"]==true,"shy":l["shy"]==true,"color":l["color"]});
        if let Some(label) = l.get("labelColor") { v["labelColor"] = label.clone(); }
        if let Some(controls) = l.get("smartControls") { v["smartControls"] = controls.clone(); }
        if l["type"] == "video" || l["type"] == "audio" {
            let eval = |key: &str, default: f64, mirror: &mut DocumentStore| -> Result<f64> {
                let channel = &l["d"][key];
                let animated = channel["kf"].as_array().is_some_and(|k| !k.is_empty())
                    || channel["expr"].as_str().is_some_and(|e| !e.is_empty());
                // A still channel is its value (cut pieces keep their source
                // offset there); only an animated one is evaluated.
                if channel.is_object() && !animated {
                    return Ok(channel["v"].as_f64().unwrap_or(default));
                }
                if channel.is_object() {
                    let value = json_value(
                        &mirror
                            .queries()
                            .evaluate(None, l["id"].as_str().unwrap(), &format!("c.{key}"), from)
                            .map_err(Error::kernel)?,
                    );
                    Ok(value.as_f64().unwrap_or(default))
                } else {
                    Ok(l["d"][key].as_f64().unwrap_or(default))
                }
            };
            let trim = eval("trim", 0., &mut mirror)?;
            let speed = eval("speed", 1., &mut mirror)?;
            let animated = ["trim", "speed", "sourceTime", "timeRemap"]
                .iter()
                .any(|k| {
                    l["d"][k]["kf"].as_array().is_some_and(|a| !a.is_empty())
                        || l["d"][k]["expr"].as_str().is_some_and(|s| !s.is_empty())
                        || *k == "timeRemap" && l["d"][k] == true
                });
            if let Some(asset) = l["d"].get("asset") {
                v["assetId"] = asset.clone();
            }
            v["sourceIn"] = json!(trim);
            v["speed"] = json!(speed);
            v["animatedTiming"] = json!(animated);
            v["sourceOut"] = if animated {
                Value::Null
            } else {
                json!(trim + dur * speed)
            };
            v["embeddedAudio"] = json!(l["d"]["embeddedAudio"] == true);
            // Whether it plays sound in the mix (w261: a muted cutaway's
            // words were counted as dialogue at joins).
            let gain = if l["type"] == "audio" { &l["d"]["gain"] } else { &l["d"]["audioGain"] };
            let silent = gain.as_f64().or_else(|| gain["v"].as_f64().filter(|_| gain["kf"].as_array().is_none_or(Vec::is_empty))).is_some_and(|g| g <= 1e-3);
            let muted = l["d"]["audioMuted"] == true || l["d"]["muted"] == true;
            v["audible"] = json!((l["type"] == "audio" || l["d"]["embeddedAudio"] == true) && !muted && !silent);
        }
        strips.push(v);
    }
    let mut out = json!({"projectId":p["id"],"revision":revision,"fps":p["fps"],"duration":p["dur"],"playhead":time,"workArea":p["work"],"selection":selection["layers"],"total":layers.len(),"offset":offset,"nextOffset":if offset.saturating_add(limit)<layers.len(){Some(offset+limit)}else{None},"stackOrder":"Topmost first. Each layer has its own strip; overlaps are composited in stack order.","strips":strips});
    // `cuts: true`: every recorded cut in the composition, in time order.
    if a["cuts"] == true {
        out["cuts"] = json!(crate::cut_review::list(&p));
        out["held"] = json!(crate::cut_review::list_held(&p));
    }
    Ok(out)
}
