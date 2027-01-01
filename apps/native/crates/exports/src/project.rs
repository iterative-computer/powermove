//! The project an export reads: a private copy of what was published, narrowed
//! to one composition, a part of its time or some of its layers.
use crate::{Error, Result};
use pm_kernel::Snapshot;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct FrozenProject {
    pub project_id: String,
    pub document_id: u64,
    pub revision: u64,
    pub project: Arc<Value>,
}
pub fn model(value: &Value) -> pm_model::Value {
    pm_model::json::parse(&value.to_string()).expect("valid JSON")
}
/// A lone UTF-16 surrogate (valid in a saved project, as in JavaScript) has no
/// serde form; such a string reads as U+FFFD instead of stopping the worker.
pub fn json_value(value: &pm_model::Value) -> Value {
    match value {
        pm_model::Value::Null => Value::Null,
        pm_model::Value::Bool(b) => Value::Bool(*b),
        pm_model::Value::Number(n) if n.is_finite() => {
            if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                Value::from(*n as i64)
            } else {
                serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number)
            }
        }
        pm_model::Value::String(s) => match s.as_str() {
            Some(text) => Value::String(text.to_owned()),
            None => Value::String(s.to_string_lossy()),
        },
        pm_model::Value::Array(items) => Value::Array(items.iter().map(json_value).collect()),
        pm_model::Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.to_string_lossy(), json_value(value)))
                .collect(),
        ),
        _ => Value::Null,
    }
}

pub fn document_json(snapshot: &pm_kernel::Snapshot) -> Result<Value> {
    let mut project = json_value(&pm_model::canonical::realize_project(working_document(
        snapshot,
    )?));
    project["revision"] = json!(snapshot.revision);
    Ok(project)
}

// Also exclude the retired field from snapshots supplied in memory, before
// converting any nodes to owned values (file ingress already skips it).
pub fn working_document(snapshot: &pm_kernel::Snapshot) -> Result<pm_model::Value> {
    let root = snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    let pm_model::NodeKind::Object(members) = root.kind() else {
        return Err(Error::invalid("Invalid project"));
    };
    let mut project = pm_model::Map::new();
    for (key, node) in members.iter() {
        if key.as_str() != Some("native3dHistoryArchive") {
            project.insert(key.clone(), node.to_value());
        }
    }
    Ok(pm_model::Value::Object(project))
}

/// Change only a private snapshot's projection; never publish navigation.
pub fn composition_snapshot(snapshot: &Snapshot, comp: &str) -> Result<Snapshot> {
    let root = snapshot
        .root()
        .ok_or_else(|| Error::invalid("Missing document"))?;
    if snapshot.open_comp().is_none() && snapshot.render_comp() == comp {
        return Ok(snapshot.clone());
    }
    if pm_kernel::model::comp_node(root, Some(comp)).is_none() {
        return Err(Error::invalid(format!("Unknown compositionId: {comp}")));
    }
    let mut document = (*snapshot.document).clone();
    document
        .apply_ops(&[pm_model::Op::Leaf(pm_model::patch::Patch::set(
            vec!["compId".into()],
            pm_model::Value::from(comp),
        ))])
        .map_err(Error::kernel)?;
    Ok(Snapshot {
        // A projection retains the publication's revision; navigation is not
        // an authored edit and must not look like a newer engine document.
        document: Arc::new(pm_model::Document::from_root(
            document.root().cloned(),
            snapshot.revision,
        )),
        ..snapshot.clone()
    })
}


/// `snapshot` as a file of only part of it needs it: `span` its work area (the
/// range "work" then renders), and every layer but `layers` switched off. What
/// those layers need stays: the groups holding them, a named group's own
/// layers, and the 3D scene's cameras and lights. The project is not edited.
pub fn export_projection(
    snapshot: &Snapshot,
    span: Option<(f64, f64)>,
    layers: &[String],
) -> Result<Snapshot> {
    use pm_kernel::model::{comp_node, comp_path, layers_of};
    if span.is_none() && layers.is_empty() {
        return Ok(snapshot.clone());
    }
    let root = snapshot.root().ok_or_else(|| Error::invalid("Missing document"))?;
    let open = snapshot.open_comp();
    let comp = comp_node(root, open.as_deref()).ok_or_else(|| Error::invalid("Composition closed"))?;
    let base = comp_path(open.as_deref());
    let at = |rest: &[pm_model::patch::PathPart]| {
        base.iter().cloned().chain(rest.iter().cloned()).collect::<Vec<_>>()
    };
    let mut ops = vec![];
    let mut set = |path: Vec<pm_model::patch::PathPart>, value: pm_model::Value| {
        ops.push(pm_model::Op::Leaf(pm_model::patch::Patch::set(path, value)));
    };
    if let Some((start, end)) = span {
        let duration = comp.get("dur").and_then(|n| n.to_value().as_f64()).unwrap_or(0.);
        if start >= duration {
            return Err(Error::invalid(format!(
                "The composition is {duration} s long: start at {start} s is past its end."
            )));
        }
        let work = json!([start, end.min(duration)]);
        set(at(&["work".into()]), pm_model::json::parse(&work.to_string()).map_err(|e| Error::invalid(format!("{e:?}")))?);
    }
    if !layers.is_empty() {
        let text = |layer: &pm_model::Node, key: &str| match layer.get(key).map(pm_model::Node::kind) {
            Some(pm_model::NodeKind::String(s)) => s.as_str().map(str::to_owned),
            _ => None,
        };
        let rows: Vec<(String, Option<String>, bool, bool)> = layers_of(comp)
            .map(|layer| {
                let kind = text(layer, "type").unwrap_or_default();
                let role = layer.get("d").and_then(|d| text(d, "definition")).unwrap_or_default();
                let scene = matches!(kind.as_str(), "camera" | "light")
                    || [pm_scene3d::schema::CAMERA, pm_scene3d::schema::LIGHT].contains(&role.as_str());
                (text(layer, "id").unwrap_or_default(), text(layer, "group"), kind == "group", scene)
            })
            .collect();
        if let Some(missing) = layers.iter().find(|id| !rows.iter().any(|row| row.0 == **id)) {
            return Err(Error::invalid(format!("No layer {missing} in this composition.")));
        }
        // The groups a layer sits in, innermost first; a loop ends the walk.
        let groups = |id: &str| {
            let mut chain: Vec<&str> = vec![];
            let mut next = rows.iter().find(|r| r.0 == id).and_then(|r| r.1.as_deref());
            while let Some(group) = next.filter(|g| !chain.contains(g)) {
                let Some(row) = rows.iter().find(|r| r.0 == group && r.2) else { break };
                chain.push(&row.0);
                next = row.1.as_deref();
            }
            chain
        };
        let named = |id: &str| layers.iter().any(|l| l == id);
        let holds: Vec<&str> = layers.iter().flat_map(|id| groups(id)).collect();
        for (index, (id, _, _, scene)) in rows.iter().enumerate() {
            let layer = |key: &str| at(&["layers".into(), index.into(), key.into()]);
            if named(id) || holds.contains(&id.as_str()) {
                // A layer asked for by name shows, switched off or not.
                set(layer("on"), pm_model::Value::from(true));
            } else if !scene && !groups(id).iter().any(|g| named(g)) {
                set(layer("on"), pm_model::Value::from(false));
            }
            // Solo is a way to look at the edit; the list says what is in.
            set(layer("solo"), pm_model::Value::from(false));
        }
    }
    let mut document = (*snapshot.document).clone();
    document.apply_ops(&ops).map_err(Error::kernel)?;
    Ok(Snapshot {
        document: Arc::new(pm_model::Document::from_root(document.root().cloned(), snapshot.revision)),
        ..snapshot.clone()
    })
}


#[cfg(test)]
mod lone_surrogate_tests {
    #[test]
    fn a_lone_surrogate_reads_as_a_replacement_instead_of_stopping_the_worker() {
        let model = pm_model::json::parse(r#"{"name":"a\ud800b","n":2,"x":0.5}"#).unwrap();
        let json = super::json_value(&model);
        assert_eq!(json["name"], "a\u{fffd}b");
        assert_eq!(json["n"], 2);
        assert_eq!(json["x"], 0.5);
    }
}
#[cfg(test)]
mod retired_archive_projection_tests {
    #[test]
    fn an_in_memory_snapshot_does_not_expose_the_recovery_archive() {
        let value = pm_model::json::parse(r#"{"id":"P","w":640,"h":360,"layers":[],"native3dHistoryArchive":{"obsolete":true},"scene":{"keep":42}}"#).unwrap();
        let snapshot = pm_kernel::Snapshot {
            doc_id: 0,
            revision: 0,
            document: std::sync::Arc::new(pm_model::Document::new(Some(value), 0)),
        };
        let p = super::document_json(&snapshot).unwrap();
        assert!(p.get("native3dHistoryArchive").is_none());
        assert_eq!(p["scene"]["keep"], 42);
    }
}

#[cfg(test)]
mod export_projection_tests {
    use serde_json::{Value, json};
    fn part(span: Option<(f64, f64)>, layers: &[&str]) -> crate::Result<Value> {
        let project = json!({"id":"P","compId":"main","comps":{"main":{"id":"main","dur":10,"work":[0,10],"layers":[
            {"id":"title","type":"text","on":true},
            {"id":"off","type":"solid","on":false,"solo":true},
            {"id":"card","type":"group","on":true,"group":"outer"},
            {"id":"in-card","type":"solid","on":true,"group":"card"},
            {"id":"outer","type":"group","on":true},
            {"id":"cam","type":"camera","on":true},
            {"id":"clip","type":"video","on":true,"parent":"title"}
        ]}}});
        let snapshot = pm_kernel::Snapshot {
            doc_id: 0,
            revision: 7,
            document: std::sync::Arc::new(pm_model::Document::new(Some(pm_model::json::parse(&project.to_string()).unwrap()), 7)),
        };
        let layers: Vec<String> = layers.iter().map(|s| (*s).to_owned()).collect();
        let part = super::export_projection(&snapshot, span, &layers)?;
        assert_eq!(part.revision, 7);
        super::document_json(&part)
    }
    fn on(p: &Value) -> Vec<&str> {
        p["layers"].as_array().unwrap().iter().filter(|l| l["on"] == true).map(|l| l["id"].as_str().unwrap()).collect()
    }
    #[test]
    fn a_part_holds_the_layers_named_and_what_they_need() {
        // A layer in a group keeps its groups, not its neighbours; 3D keeps its
        // camera; one switched off shows when it is asked for by name.
        assert_eq!(on(&part(None, &["in-card"]).unwrap()), ["card", "in-card", "outer", "cam"]);
        // A group brings what it holds.
        assert_eq!(on(&part(None, &["outer"]).unwrap()), ["card", "in-card", "outer", "cam"]);
        let one = part(None, &["off"]).unwrap();
        assert_eq!(on(&one), ["off", "cam"]);
        // Another layer's solo would silence the ones asked for.
        assert!(on(&part(None, &["title"]).unwrap()).starts_with(&["title"]));
        assert_eq!(part(None, &["title"]).unwrap()["layers"][1]["solo"], false);
        assert!(part(None, &["gone"]).unwrap_err().message.contains("No layer gone"));
    }
    #[test]
    fn a_part_ends_with_the_composition() {
        assert_eq!(part(Some((2., 4.5)), &[]).unwrap()["work"].to_string(), "[2,4.5]");
        assert_eq!(part(Some((8., 20.)), &[]).unwrap()["work"].to_string(), "[8,10]");
        assert!(part(Some((12., 20.)), &[]).unwrap_err().message.contains("past its end"));
    }
}
