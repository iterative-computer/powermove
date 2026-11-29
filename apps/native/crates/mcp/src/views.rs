use crate::{Automation, Error, Result, json_node, json_value, model};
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
        node.and_then(str_of)
            .unwrap_or("")
            .chars()
            .take(100)
            .collect()
    }
    fn str_of(node: &Node) -> Option<&str> {
        match node.kind() {
            NodeKind::String(text) => text.as_str(),
            _ => None,
        }
    }
    fn ids(ids: &[String], budget: &mut usize) -> Vec<Value> {
        ids.iter()
            .take(100)
            .map(|id| json!(id))
            .take_while(|id| fits(budget, id))
            .collect()
    }
    let root = view
        .snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let open = view.snapshot.render_comp();
    let comps = match root.get("comps").map(Node::kind) {
        Some(NodeKind::Object(comps)) if !comps.is_empty() => Some(comps),
        _ => None,
    };
    let composition_count = comps.map_or(1, |c| c.len());
    let rows: Box<dyn Iterator<Item = (&str, &Node)>> =
        match comps {
            Some(comps) => Box::new(
                comps
                    .get(open.as_bytes())
                    .map(|c| (open.as_str(), c))
                    .into_iter()
                    .chain(comps.iter().filter_map(|(id, c)| {
                        id.as_str().filter(|id| *id != open).map(|id| (id, c))
                    })),
            ),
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
    let channel = view
        .selection
        .channel()
        .map(|c| json!(c))
        .filter(|c| fits(&mut selection_budget, c));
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

fn node_json(node: Option<&pm_model::Node>) -> Value {
    node.map_or(Value::Null, json_node)
}

fn node_string_lossy(node: Option<&pm_model::Node>) -> Option<String> {
    match node?.kind() {
        pm_model::NodeKind::String(text) => Some(match text.as_str() {
            Some(text) => text.into(),
            None => text.to_string_lossy(),
        }),
        _ => None,
    }
}

/// The composition index of a canonical document. This walks only the handful
/// of top-level composition metadata nodes the response exposes instead of
/// cloning and Unicode-projecting every layer/property in the whole document.
fn composition_rows(document: &pm_model::Document) -> Result<Vec<Value>> {
    fn legacy(document: &pm_model::Document) -> Result<Vec<Value>> {
        let original = json_value(
            &document
                .to_value()
                .ok_or_else(|| Error::invalid("Missing document"))?,
        );
        let open = original["compId"].as_str();
        let mut compositions = original["comps"]
            .as_object()
            .map(|comps| {
                comps
                    .iter()
                    .map(|(id, c)| {
                        json!({"id":id,"name":c["name"],"width":c["w"],"height":c["h"],"fps":c["fps"],
                            "duration":c["dur"],"layerCount":c["layers"].as_array().map_or(0, Vec::len),"open":Some(id.as_str()) == open})
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if compositions.is_empty() {
            compositions.push(json!({"id":original["id"],"name":original["name"],"width":original["w"],"height":original["h"],"fps":original["fps"],"duration":original["dur"],"layerCount":original["layers"].as_array().map_or(0, Vec::len),"open":true}));
        }
        Ok(compositions)
    }

    let root = document
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let object = match root.get("comps").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Object(comps)) => Some(comps),
        _ => None,
    };
    // Distinct WTF-8 keys can collapse to the same lossy serde key. That is
    // vanishingly rare but structural, so only those documents pay for the old
    // whole-document compatibility projection.
    if object.is_some_and(|comps| comps.keys().any(|id| id.as_str().is_none())) {
        return legacy(document);
    }
    let open = node_string_lossy(root.get("compId"));
    let mut compositions = object
        .map(|comps| {
            comps
                .iter()
                .map(|(id, c)| {
                    let id = id.as_str().expect("checked lossless composition key");
                    json!({"id":id,"name":node_json(c.get("name")),"width":node_json(c.get("w")),"height":node_json(c.get("h")),"fps":node_json(c.get("fps")),
                        "duration":node_json(c.get("dur")),"layerCount":match c.get("layers").map(pm_model::Node::kind) {
                            Some(pm_model::NodeKind::Array(layers)) => layers.len(),
                            _ => 0,
                        },"open":Some(id) == open.as_deref()})
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if compositions.is_empty() {
        compositions.push(json!({"id":node_json(root.get("id")),"name":node_json(root.get("name")),"width":node_json(root.get("w")),"height":node_json(root.get("h")),"fps":node_json(root.get("fps")),"duration":node_json(root.get("dur")),"layerCount":match root.get("layers").map(pm_model::Node::kind) {
            Some(pm_model::NodeKind::Array(layers)) => layers.len(),
            _ => 0,
        },"open":true}));
    }
    Ok(compositions)
}

pub fn project_state(host: &Automation, id: &str, a: &Value) -> Result<Value> {
    project_state_at(host, id, a, host.selection(id)?, host.playhead(id))
}
pub fn project_state_at(
    host: &Automation,
    id: &str,
    a: &Value,
    selection: Value,
    time: f64,
) -> Result<Value> {
    let p = host.read_document(id)?;
    let original = host.original_view(id)?;
    let compositions = composition_rows(&original.snapshot.document)?;
    let view = host.view(id)?;
    let mut result = project_state_with_document(
        p,
        selection,
        time,
        host.revision(id)?,
        a,
        &view.snapshot.document,
    )?;

    let target = view.snapshot.render_comp();
    if a.get("compositionId").is_some() {
        result["composition"]["id"] = json!(target);
    }
    if a.get("compositionId").is_some()
        && let Some(comp) = compositions.iter().find(|c| c["id"] == target)
    {
        result["composition"]["name"] = comp["name"].clone();
    }
    result["compositions"] = json!(compositions);
    if let Some(registry) = host.media_registry.as_deref()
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
    project_state_with_document(p, selection, time, revision, a, &document)
}
fn project_state_with_document(
    p: Value,
    selection: Value,
    time: f64,
    revision: u64,
    a: &Value,
    document: &pm_model::Document,
) -> Result<Value> {
    let mut queries =
        (a["indexOnly"] != true).then(|| pm_kernel::queries::QueryContext::new(document));
    let comp = p["compId"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("@root:{}", p["id"].as_str().unwrap_or("")));
    let layers = p["layers"]
        .as_array()
        .ok_or_else(|| Error::invalid("Missing layers"))?;
    let index_only = a["indexOnly"] == true;
    let offset = count(a, "layerOffset", 0);
    let limit = count(a, "layerLimit", if index_only { 100 } else { 12 })
        .clamp(1, if index_only { 200 } else { 50 });
    let search = a["layerSearch"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let matching = layers
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            (a.get("layerId").is_none() || a["layerId"] == l["id"])
                && (search.is_empty()
                    || l["name"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&search)
                    || l["id"]
                        .as_str()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&search))
        })
        .collect::<Vec<_>>();
    let prop_offset = count(a, "propertyOffset", 0);
    let prop_limit = count(a, "propertyLimit", 100).max(1);
    let key_offset = count(a, "keyframeOffset", 0);
    let key_limit = count(a, "keyframeLimit", 8);
    let mut page = vec![];
    for (index, l) in matching.iter().skip(offset).take(limit) {
        let mut item = json!({"index":index,"id":l["id"],"name":l["name"],"type":l["type"],"from":l["from"],"duration":l["dur"],"visible":l["on"],"locked":l["lock"],"parent":l["parent"],"group":l["group"].as_str(),"blend":l["blend"],"motionBlur":l["mblur"],"color":l["color"]});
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
                    .or_else(|| at_path(l, &entry["path"]))
                    .cloned()
                    .unwrap_or(Value::Null);
                let keys = prop["kf"].as_array().cloned().unwrap_or_default();
                let value=json_value(&queries.as_mut().expect("property queries").query(&model(&json!({"op":"evP","comp":comp,"open":comp,"layer":index,"t":time,"key":key,"prop":prop}))).map_err(Error::kernel)?);
                let frames=keys.iter().skip(key_offset).take(key_limit).map(|k|json!({"time":round(k["t"].as_f64().unwrap_or(0.)),"compositionTime":round(l["from"].as_f64().unwrap_or(0.)+k["t"].as_f64().unwrap_or(0.)),"value":k["v"],"hold":k["hold"]==true})).collect::<Vec<_>>();
                props.push(json!({"path":key,"value":value,"keyframeCount":keys.len(),"nextKeyframeOffset":if key_limit>0&&key_offset.saturating_add(key_limit)<keys.len(){Some(key_offset+key_limit)}else{None},"keyframes":frames,"expression":prop["expr"].as_str().filter(|s|!s.is_empty()),"handEdited":l["locked_intent"].get(key).is_some_and(|v|!v.is_null()&&v!=&json!(false))||l["locked_intent"].get(key.split('.').next().unwrap_or("")).is_some_and(|v|!v.is_null()&&v!=&json!(false))}));
            }
            item["content"] = if l["type"] == "captions" {
                caption_digest(l, a)
            } else {
                l.get("d").cloned().unwrap_or(json!({}))
            };
            item["masks"]=json!(l["masks"].as_array().unwrap_or(&vec![]).iter().map(|m|json!({"id":m["id"],"shape":m["shape"],"mode":m["mode"],"hasPath":!m["path"].is_null(),"vertices":m["path"]["vertices"].as_array().map_or(0,Vec::len)})).collect::<Vec<_>>());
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
            item["textLayout"] = Value::Null; // fonts/layout host is a pending engine integration.
        }
        page.push(item);
    }
    let assets = crate::assets_in_order(&p);
    let media = if index_only {
        vec![]
    } else {
        assets.iter().filter(|a|a["kind"]=="video"||a["kind"]=="audio").map(|a|{let mut v=json!({"id":a["id"],"name":a["name"],"kind":a["kind"],"duration":a["dur"],"available":false,"hasAudio":false});for k in ["w","h"]{if let Some(n)=a.get(k){v[if k=="w"{"width"}else{"height"}]=n.clone();}}v}).collect()
    };
    Ok(
        json!({"composition":{"id":p["id"],"name":p["name"],"width":p["w"],"height":p["h"],"fps":p["fps"],"duration":p["dur"],"workArea":p["work"],"background":p.get("backgroundFill").unwrap_or(&p["bg"]),"playhead":round(time),"revision":revision},"layerCount":layers.len(),"mediaAssets":media,"videoEditingTool":"edit_video","threeDEditingTool":"edit_3d","modelAssets":if index_only{vec![]}else{assets.iter().filter(|a|a["kind"]=="model"||a["kind"]=="image").map(|a|{let mut o=json!({"id":a["id"],"name":a["name"],"kind":a["kind"]});if let Some(f)=a.get("format"){o["format"]=f.clone();}o}).collect::<Vec<_>>()},"selection":selection,"memory":if crate::memory::enabled(&p){crate::memory::index(&p["memory"])}else{json!({"enabled":false})},"layers":page,"parameters":if index_only{json!({})}else{p.get("params").cloned().unwrap_or(json!({}))},"markers":if index_only{json!([])}else{p.get("markers").cloned().unwrap_or(json!([]))},"availableOperations":crate::commands::OPERATIONS,"availableCapabilities":null,"pagination":{"layerOffset":offset,"layerLimit":limit,"matchingLayerCount":matching.len(),"nextLayerOffset":if offset.saturating_add(page.len())<matching.len(){Some(offset+page.len())}else{None},"indexOnly":index_only,"keyframeOffset":key_offset,"propertyOffset":prop_offset,"propertyLimit":prop_limit,"note":"This page is not the whole composition. Discover all targets with indexOnly=true and follow nextLayerOffset until null, or search with layerSearch. Then read layerId and nextPropertyOffset/keyframeOffset for complete target properties. Omitted layers and channels still exist. inputs/powermove-project.json is only the run-start snapshot."}}),
    )
}
fn caption_digest(l: &Value, a: &Value) -> Value {
    let cues = l["d"]["cues"].as_array().cloned().unwrap_or_default();
    let offset = count(a, "cueOffset", 0);
    let limit = count(a, "cueLimit", 200);
    let from = l["from"].as_f64().unwrap_or(0.);
    json!({"style":l["d"].get("style").cloned().unwrap_or(json!({})),"language":l["d"]["language"],"cueCount":cues.len(),"cueOffset":offset,"cueTimes":"composition seconds","cues":cues.iter().skip(offset).take(limit).map(|c|{let mut v=json!({"id":c["id"],"start":round(c["start"].as_f64().unwrap_or(0.)+from),"end":round(c["end"].as_f64().unwrap_or(0.)+from),"text":c["text"]});if let Some(words)=c["words"].as_array().filter(|a|!a.is_empty()){v["words"]=json!(words.len());}v}).collect::<Vec<_>>()})
}
pub fn timeline(host: &Automation, id: &str, a: &Value) -> Result<Value> {
    let p = host.read_document(id)?;
    timeline_data(
        p,
        host.selection(id)?,
        host.playhead(id),
        host.revision(id)?,
        a,
    )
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
        let mut v = json!({"id":l["id"],"index":i,"name":l["name"],"type":l["type"],"from":from,"end":from+dur,"duration":dur,"startFrame":(from*fps).round(),"endFrame":((from+dur)*fps).round(),"group":l["group"].as_str(),"parent":l["parent"].as_str(),"locked":l["lock"]==true,"protected":l["locked_intent"].as_object().map(|o|o.iter().filter(|(_,v)|!v.is_null()&&v!=&&json!(false)).map(|(k,_)|k.clone()).collect::<Vec<_>>()).unwrap_or_default(),"visible":visible,"solo":l["solo"]==true,"shy":l["shy"]==true,"color":l["color"]});
        if l["type"] == "video" || l["type"] == "audio" {
            let eval = |key: &str, default: f64, mirror: &mut DocumentStore| -> Result<f64> {
                if l["d"][key].is_object() {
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
        }
        strips.push(v);
    }
    Ok(
        json!({"projectId":p["id"],"revision":revision,"fps":p["fps"],"duration":p["dur"],"playhead":time,"workArea":p["work"],"selection":selection["layers"],"total":layers.len(),"offset":offset,"nextOffset":if offset.saturating_add(limit)<layers.len(){Some(offset+limit)}else{None},"stackOrder":"Topmost first. Each layer has its own strip; overlaps are composited in stack order.","strips":strips}),
    )
}

#[cfg(test)]
mod composition_rows_tests {
    fn document(text: &str) -> pm_model::Document {
        pm_model::Document::new(Some(pm_model::json::parse(text).unwrap()), 0)
    }

    #[test]
    fn composition_rows_expose_the_same_canonical_metadata() {
        let document = document(
            r#"{"id":"P","compId":"c1","comps":{"c1":{"name":"Main","w":1920,"h":1080,"fps":30,"dur":4,"layers":[{},{}]},"c2":{"name":"Other","w":640,"h":360,"fps":24,"dur":2,"layers":[{}]}}}"#,
        );
        assert_eq!(
            super::composition_rows(&document).unwrap(),
            serde_json::json!([
                {"id":"c1","name":"Main","width":1920,"height":1080,"fps":30,"duration":4,"layerCount":2,"open":true},
                {"id":"c2","name":"Other","width":640,"height":360,"fps":24,"duration":2,"layerCount":1,"open":false}
            ])
            .as_array()
            .unwrap()
            .clone()
        );
    }

    #[test]
    fn composition_rows_keep_the_legacy_document_fallback() {
        let document = document(
            r#"{"id":"P","name":"Project","w":1280,"h":720,"fps":25,"dur":3,"layers":[{},{}]}"#,
        );
        assert_eq!(
            super::composition_rows(&document).unwrap(),
            serde_json::json!([
                {"id":"P","name":"Project","width":1280,"height":720,"fps":25,"duration":3,"layerCount":2,"open":true}
            ])
            .as_array()
            .unwrap()
            .clone()
        );
    }

    #[test]
    fn composition_rows_tolerate_lossy_composition_keys() {
        let document = document(
            r#"{"id":"P","compId":"a\ud800","comps":{"a\ud800":{"name":"Main","w":1,"h":1,"fps":1,"dur":1,"layers":[]}}}"#,
        );
        let rows = super::composition_rows(&document).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "Main");
    }
}
