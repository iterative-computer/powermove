//! The cuts still waiting for review, for the Agent panel's Review Cuts card:
//! the records cuts leave on the pieces of the open composition (see
//! pm-mcp `cut_review`), read straight off the published tree so a snapshot
//! never realizes the project.
use pm_kernel::Published;
use serde_json::{Value, json};
use std::collections::HashSet;

fn value(node: Option<&pm_model::Node>) -> Value {
    node.map(|n| pm_model::json::to_canonical_string(&n.to_value()))
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null)
}
fn number(node: Option<&pm_model::Node>) -> f64 {
    node.and_then(|n| n.to_value().as_f64()).unwrap_or(0.)
}

/// `{ cuts: [...], kept: n }`: every cut not yet kept, in time order (where
/// its join sits now), and how many were kept. A linked pair holds each
/// record twice; the video's copy is listed.
pub(crate) fn review(p: &Published) -> Value {
    let Some(root) = p.snapshot.root() else {
        return Value::Null;
    };
    let Some(layers) = pm_kernel::model::comp_node(root, Some(&p.snapshot.render_comp()))
        .and_then(|c| c.get("layers"))
    else {
        return Value::Null;
    };
    let mut found: Vec<(bool, Value)> = vec![];
    for i in 0.. {
        let Some(layer) = layers.at(i) else { break };
        let Some(cuts) = layer.get("cuts") else {
            continue;
        };
        let from = number(layer.get("from"));
        let end = from + number(layer.get("dur"));
        let video = value(layer.get("type")) == "video";
        for mut r in value(Some(cuts)).as_array().cloned().unwrap_or_default() {
            r["time"] = json!(if r["edge"] == "in" { from } else { end });
            r["layerId"] = value(layer.get("id"));
            found.push((video, r));
        }
    }
    found.sort_by_key(|(video, _)| !*video);
    let mut seen = HashSet::new();
    let mut cuts = vec![];
    let mut kept = 0;
    for (_, r) in found {
        if !seen.insert(r["id"].as_str().unwrap_or_default().to_owned()) {
            continue;
        }
        if r["state"] == "kept" {
            kept += 1;
            continue;
        }
        cuts.push(json!({
            "id": r["id"], "kind": r["kind"], "reason": r["reason"], "words": r["words"],
            "check": r["check"], "time": r["time"], "length": r["length"], "layerId": r["layerId"],
        }));
    }
    if cuts.is_empty() && kept == 0 {
        return Value::Null;
    }
    cuts.sort_by(|a, b| {
        a["time"]
            .as_f64()
            .unwrap_or(0.)
            .total_cmp(&b["time"].as_f64().unwrap_or(0.))
    });
    json!({ "cuts": cuts, "kept": kept })
}
