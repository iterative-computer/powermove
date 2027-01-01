//! An Agent Group projects native child bindings into its own Inspector.
//! Handles use stable addresses so reordering published controls cannot redirect an edit.
use super::*;

fn owner(model: &Inspector, id: &str) -> Option<String> {
    let mut current = id;
    let mut visited = std::collections::HashSet::new();
    while visited.insert(current) {
        current = model
            .layer_node(current)
            .ok()?
            .get("group")
            .and_then(node_string)?;
        if model
            .layer_node(current)
            .ok()?
            .get("smartControls")
            .is_some()
        {
            return Some(current.to_owned());
        }
    }
    None
}

fn address(layer: &str, path: &str) -> String {
    format!("smart:{}:{layer}:{path}", layer.len())
}

fn direct_paths(row: &str) -> Vec<String> {
    match row {
        "position" | "scale" | "anchor" => vec![format!("{row}.x"), format!("{row}.y")],
        "opacity" | "rotation" | "skew" => vec![row.into()],
        "content.text"
        | "content.font"
        | "content.size"
        | "content.tracking"
        | "content.leading"
        | "content.color"
        | "content.w"
        | "content.h"
        | "content.radius"
        | "content.stroke"
        | "content.strokeColor"
        | "content.points"
        | "content.gain"
        | "content.audioGain"
        | "content.fadeIn"
        | "content.fadeOut"
        | "content.speed" => vec![row.replacen("content.", "c.", 1)],
        _ => vec![],
    }
}

fn controls(model: &Inspector, group: &str) -> Vec<Value> {
    model
        .layer_node(group)
        .ok()
        .and_then(|g| member(g, "smartControls").as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| {
            c["layer"]
                .as_str()
                .is_some_and(|id| model.inside_group(id, group))
        })
        .collect()
}

impl Properties {
    pub(super) fn smart_groups(
        &mut self,
        model: &mut Inspector,
        time: f64,
        target: &mut Value,
        sections: &mut Vec<Value>,
    ) -> Result<(), String> {
        let [selected] = model.selected_layers() else {
            return Ok(());
        };
        let selected = selected.clone();
        if let Some(group) = owner(model, &selected) {
            let published = controls(model, &group);
            for section in sections.iter_mut() {
                for row in section["rows"].as_array_mut().into_iter().flatten() {
                    let paths = direct_paths(row["id"].as_str().unwrap_or(""));
                    if paths.is_empty() {
                        continue;
                    }
                    let exists = paths.iter().all(|p| {
                        published
                            .iter()
                            .any(|c| c["layer"] == selected && c["path"] == *p)
                    });
                    row["smartControl"] = json!(if exists { "remove" } else { "add" });
                }
            }
        }
        if model
            .layer_node(&selected)
            .ok()
            .and_then(|l| l.get("smartControls"))
            .is_none()
        {
            return Ok(());
        }
        target["first"]["typeLabel"] = json!("Agent Group");
        let mut rows = vec![];
        for item in controls(model, &selected) {
            let (Some(layer), Some(path), Some(label)) = (
                item["layer"].as_str(),
                item["path"].as_str(),
                item["label"].as_str(),
            ) else {
                continue;
            };
            let id = address(layer, path);
            let binding = match path.strip_prefix("c.") {
                Some(field) => Binding::Content {
                    layer: layer.into(),
                    field: field.into(),
                },
                None => Binding::Property(PropertyId::new(layer, path)),
            };
            let Ok(state) = model.binding_state(&binding, time) else {
                continue;
            };
            let value = super::super::data::wire(&state.value);
            let lease = self.lease(model, &id, binding.clone())?;
            let control = match &value {
                Value::Number(_) => {
                    let mut axis = json!({"binding":lease,"value":value,"step":1.0,"unit":"","precision":2,"mixed":false});
                    if let Some(FieldType::Number(spec)) =
                        model.fields_for_layer(layer).ok().and_then(|fields| {
                            fields
                                .into_iter()
                                .find(|f| f.binding == binding)
                                .map(|f| f.kind)
                        })
                    {
                        axis["step"] = json!(spec.step);
                        if let Some(min) = spec.min {
                            axis["min"] = json!(min)
                        }
                        if let Some(max) = spec.max {
                            axis["max"] = json!(max)
                        }
                    }
                    json!({"kind":"number","axes":[axis]})
                }
                Value::Bool(_) => {
                    json!({"kind":"toggle","binding":lease,"value":value,"mixed":false})
                }
                Value::String(_) if path == "c.text" => {
                    json!({"kind":"text","multiline":true,"binding":lease,"value":value,"mixed":false})
                }
                Value::String(_) if path == "c.font" => {
                    json!({"kind":"font","binding":lease,"value":value,"options":[],"mixed":false})
                }
                Value::String(s) if s.starts_with('#') => {
                    let hex = self.lease(model, &format!("{id}#hex"), binding)?;
                    json!({"kind":"colour","binding":lease,"value":value,"hexBinding":hex,"hex":value,"mixed":false})
                }
                _ => continue,
            };
            let animation = if state.key_at_playhead {
                "key-at-playhead"
            } else if state.animated {
                "animated"
            } else {
                "static"
            };
            rows.push(json!({"id":id,"label":label,"locked":!model.editable(layer),"animation":animation,"smartControl":"remove","control":control}));
        }
        sections.insert(
            0,
            json!({
                "id": "smart-controls", "title": "Group Controls",
                "collapsed": self.collapsed.get("smart-controls").copied().unwrap_or(false),
                "rows": rows
            }),
        );
        Ok(())
    }

    pub(super) fn toggle_control(
        &self,
        model: &Inspector,
        caller: Caller,
        intent: &Value,
    ) -> Result<Request, String> {
        let [selected] = model.selected_layers() else {
            return Err("Select one layer".into());
        };
        let row = intent["row"].as_str().ok_or("Missing property")?;
        let label = self.labels.get(row).ok_or("Property no longer available")?;
        let group_id = if row.starts_with("smart:") {
            selected.clone()
        } else {
            owner(model, selected).ok_or("Choose a layer in an Agent Group")?
        };
        let mut items = controls(model, &group_id);
        if row.starts_with("smart:") {
            items.retain(|c| {
                address(
                    c["layer"].as_str().unwrap_or(""),
                    c["path"].as_str().unwrap_or(""),
                ) != row
            });
        } else {
            let paths = direct_paths(row);
            if paths.is_empty() {
                return Err("Unsupported property".into());
            }
            let remove = paths.iter().all(|p| {
                items
                    .iter()
                    .any(|c| c["layer"] == *selected && c["path"] == *p)
            });
            for path in paths {
                let matches = |c: &Value| c["layer"] == *selected && c["path"] == path;
                if remove {
                    items.retain(|c| !matches(c))
                } else if !items.iter().any(matches) {
                    let name = match path.rsplit_once('.') {
                        Some((_, axis @ ("x" | "y"))) => format!("{label} {}", axis.to_uppercase()),
                        _ => label.clone(),
                    };
                    items.push(json!({"layer":selected,"path":path,"label":name}));
                }
            }
        }
        let controls = super::super::data::model(&json!(items))?;
        let cmd = pm_kernel::GroupCommand::Smart {
            group_id,
            members: None,
            name: None,
            controls,
        };
        Ok(Request::new(
            caller,
            pm_kernel::Call::Transact {
                label: Some("Edit Agent Group Controls".into()),
                expected_revision: Some(model.revision()),
                body: pm_kernel::WriteBody::Commands(vec![cmd.into()]),
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource, SelectionCall};

    #[test]
    fn smart_group_edit_targets_child_and_removed_control_expires() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(r#"{"id":"test","name":"Test","w":640,"h":360,"fps":30,"dur":5,"assets":{},"comps":{},"layers":[
            {"id":"g","type":"group","name":"Headline","from":0,"dur":5,"on":true,"p":{},"d":{},"fx":[],
             "smartControls":[{"layer":"t","path":"c.text","label":"Headline"}]},
            {"id":"t","group":"g","type":"text","name":"Title","from":0,"dur":5,"on":true,"p":{},"fx":[],
             "d":{"text":"Before","font":"Helvetica","weight":400,"size":72}}
        ]}"#).unwrap();
        kernel
            .open("test", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        let run = |request| {
            let ack = kernel.call("test", request).wait().unwrap().unwrap();
            assert!(
                !matches!(ack.reply, pm_kernel::Reply::Throw(_)),
                "{:?}",
                ack.reply
            );
            kernel.published("test").unwrap()
        };
        let caller = Caller::native();
        let select = |id: &str| {
            run(Request::new(
                caller,
                SelectionCall::Layers {
                    ids: vec![id.into()],
                    add: false,
                },
            ))
        };
        let mut model = Inspector::new(select("g"), Default::default());
        let mut props = Properties::default();
        let snapshot = props.snapshot(&mut model, 0., false).unwrap();
        let row = &snapshot["sections"][0]["rows"][0];
        assert_eq!(row["label"], "Headline");
        let handle = row["control"]["binding"]["handle"].as_str().unwrap();
        let edit = props
            .write(&mut model, caller, handle, "After".into(), 0.)
            .unwrap();
        model.sync(run(edit));
        let updated = props.snapshot(&mut model, 0., false).unwrap();
        assert_eq!(
            updated["sections"][0]["rows"][0]["control"]["value"],
            "After"
        );
        assert_eq!(model.primary(), Some("g"));
        let keyed = props
            .intent(
                &mut model,
                caller,
                &json!({"type":"key","row":row["id"]}),
                1.,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            props.commands.last(),
            Some(&(
                "timeline.focusGraph".into(),
                vec![json!("t"), json!("c.text")]
            ))
        );
        model.sync(run(keyed));
        assert_eq!(
            props.snapshot(&mut model, 1., false).unwrap()["sections"][0]["rows"][0]["animation"],
            "key-at-playhead"
        );
        // The older file had no stored default. Its first edit captured
        // the original text, and Reset is one undoable action on the child.
        let reset = props
            .intent(
                &mut model,
                caller,
                &json!({"type":"row-action","action":"reset","row":row["id"]}),
                1.,
            )
            .unwrap()
            .unwrap();
        model.sync(run(reset));
        let reset = props.snapshot(&mut model, 1., false).unwrap();
        let control = &reset["sections"][0]["rows"][0];
        assert_eq!(control["control"]["value"], "Before");
        assert_eq!(control["animation"], "static");
        assert_eq!(model.primary(), Some("g"));
        model.sync(run(Request::new(caller, pm_kernel::HistoryCall::Undo)));
        let undone = props.snapshot(&mut model, 1., false).unwrap();
        assert_eq!(
            undone["sections"][0]["rows"][0]["control"]["value"],
            "After"
        );
        assert_eq!(
            undone["sections"][0]["rows"][0]["animation"],
            "key-at-playhead"
        );

        let toggle =
            |row: &Value| json!({"type":"row-action","action":"toggle-smart-control","row":row});
        let remove = props
            .intent(&mut model, caller, &toggle(&row["id"]), 0.)
            .unwrap()
            .unwrap();
        model.sync(run(remove));
        let empty = props.snapshot(&mut model, 1., false).unwrap();
        assert_eq!(empty["sections"][0]["title"], "Group Controls");
        assert_eq!(empty["sections"][0]["rows"], json!([]));
        assert!(
            props
                .write(&mut model, caller, handle, "Stale".into(), 0.)
                .is_err()
        );
        model.sync(select("t"));
        props.snapshot(&mut model, 0., false).unwrap();
        let add = props
            .intent(&mut model, caller, &toggle(&json!("content.text")), 0.)
            .unwrap()
            .unwrap();
        model.sync(run(add));
        assert_eq!(controls(&model, "g")[0]["path"], "c.text");
    }
}
