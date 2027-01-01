//! Comment threads as agents read them (`pm.comments`): the project's
//! `comments` with the names of what each is pinned to.
use crate::json_value;
use pm_model::Node;
use serde_json::{Map, Value, json};

fn threads(root: &Node) -> Vec<Value> {
    match root.get("comments").map(|n| json_value(&n.to_value())) {
        Some(Value::Array(all)) => all,
        _ => vec![],
    }
}

fn resolved(thread: &Value) -> bool {
    thread["status"] == "resolved"
}

/// `{open, resolved}`, or `None` for a project without comments.
pub fn counts(root: &Node) -> Option<Value> {
    let all = threads(root);
    let done = all.iter().filter(|t| resolved(t)).count();
    (!all.is_empty()).then(|| json!({"open": all.len() - done, "resolved": done}))
}

/// Every thread, in the order written, with its composition and layer named.
/// A thread whose composition was deleted is left out: there is nothing left
/// to act on. A deleted layer says so.
pub fn list(root: &Node) -> Vec<Value> {
    threads(root)
        .into_iter()
        .enumerate()
        .filter_map(|(index, t)| {
            let comp_id = t["comp"].as_str();
            let comp = pm_kernel::model::comp_node(root, comp_id)?;
            let name = |node: Option<&Node>| node.map_or(Value::Null, |n| json_value(&n.to_value()));
            let layer = t["layer"].as_str().map(|id| {
                let node = pm_kernel::model::layers_of(comp).find(|l| {
                    l.get("id").is_some_and(|v| json_value(&v.to_value()) == json!(id))
                });
                json!({"id": id, "name": name(node.and_then(|n| n.get("name"))), "deleted": node.is_none()})
            });
            let area = t["box"].as_array().filter(|b| b.len() == 4).cloned().unwrap_or_default();
            let mut out = Map::new();
            out.insert("id".into(), t["id"].clone());
            // Match the pin and sidebar before filtering or sorting by time.
            out.insert("number".into(), json!(index + 1));
            out.insert("status".into(), json!(if resolved(&t) { "resolved" } else { "open" }));
            out.insert(
                "composition".into(),
                json!({"id": comp_id, "name": name(comp.get("name").or_else(|| root.get("name")))}),
            );
            out.insert("time".into(), t["t"].clone());
            let boxed = |b: &[Value]| {
                let at = |i: usize| b.get(i).cloned().unwrap_or(json!(0));
                json!({"x": at(0), "y": at(1), "width": at(2), "height": at(3)})
            };
            let on = &t["interface"];
            out.insert("area".into(), if on.is_object() { Value::Null } else { boxed(&area) });
            out.insert(
                "interface".into(),
                if on.is_object() {
                    let size = |i: usize| on["size"].get(i).cloned().unwrap_or(json!(0));
                    json!({
                        "panel": on["panel"], "panelName": on["name"],
                        "control": on["control"], "controlName": on["label"],
                        "area": boxed(on["box"].as_array().map_or(&[], Vec::as_slice)),
                        "panelSize": {"width": size(0), "height": size(1)},
                    })
                } else {
                    Value::Null
                },
            );
            out.insert("layer".into(), layer.unwrap_or(Value::Null));
            out.insert("createdAt".into(), t["createdAt"].clone());
            out.insert("updatedAt".into(), t["updatedAt"].clone());
            out.insert("resolvedBy".into(), t["resolvedBy"].clone());
            out.insert("messages".into(), t["messages"].clone());
            out.insert("drawing".into(), json!(t["ink"].as_array().is_some_and(|ink| !ink.is_empty())));
            let mut files = t["files"].as_array().cloned().unwrap_or_default();
            for file in &mut files {
                // One of someone else's may not be here yet.
                let here = file["path"].as_str().is_some_and(|path| std::path::Path::new(path).is_file());
                if let Some(file) = file.as_object_mut().filter(|_| !here) {
                    file.remove("path");
                }
            }
            out.insert("files".into(), json!(files));
            Some(Value::Object(out))
        })
        .collect()
}
