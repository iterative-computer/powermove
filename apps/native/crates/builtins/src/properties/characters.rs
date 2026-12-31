//! The canvas owns the transient selection. Keep it out of project history
//! and retire its controls as soon as a different range is published.
use super::*;
use std::ops::Range;

#[derive(Clone, PartialEq)]
pub(super) struct Characters {
    layer: String,
    range: Range<usize>,
}

pub(super) fn field(row: &str) -> Option<&str> {
    if row.starts_with("fontAxis.") {
        return Some(row);
    }
    let field = row.strip_prefix("content.")?;
    match field {
        "font" | "size" | "weight" | "italic" | "tracking" | "color" => Some(field),
        "color#hex" => Some("color"),
        _ => None,
    }
}

impl Properties {
    pub(crate) fn text_selection(&mut self, fact: &Value) {
        let next = (|| {
            let layer = fact["layer"].as_str()?.to_owned();
            let range = fact["start"].as_u64()? as usize..fact["end"].as_u64()? as usize;
            (!range.is_empty()).then_some(Characters { layer, range })
        })();
        if next != self.characters {
            self.handles.retain(|row, handle| {
                if field(row).is_some() || row == "content.color#opacity" {
                    self.adapter.dispose(handle);
                    false
                } else {
                    true
                }
            });
            // A delayed font menu answer belongs to the range that opened it.
            self.key.clear();
            self.characters = next;
        }
    }

    pub(super) fn selected_characters(&self, model: &Inspector) -> Option<&Characters> {
        let [layer] = model.selected_layers() else {
            return None;
        };
        self.characters.as_ref().filter(|c| &c.layer == layer)
    }

    pub(super) fn character_write(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        value: &pm_model::Value,
        time: f64,
    ) -> Result<Option<Request>, String> {
        let Some(selected) = self.selected_characters(model) else {
            return Ok(None);
        };
        let Some((row, field)) = self
            .handles
            .iter()
            .find(|(_, h)| *h == handle)
            .and_then(|(row, _)| field(row).map(|field| (row, field)))
        else {
            return Ok(None);
        };
        if self.document != Some(model.document_id())
            || self.selection != model.selected_layers()
            || model.published().selection.layers() != model.selected_layers()
            || !model.editable(&selected.layer)
        {
            return Err("Select one unlocked text layer".into());
        }
        let value = if row == "content.color#hex" {
            let typed = value
                .as_str()
                .and_then(colour::typed)
                .ok_or("Invalid hex color")?;
            let base = model
                .binding_state(
                    &Binding::Content {
                        layer: selected.layer.clone(),
                        field: field.into(),
                    },
                    time,
                )
                .map_err(|e| e.to_string())?
                .value;
            let (current, mixed) = selected.readout(model).read(model, field, base, time);
            let color = if mixed {
                typed
            } else {
                colour::keeping_opacity(&typed, current.as_str().unwrap_or_default())
            };
            color.as_str().into()
        } else {
            value.clone()
        };
        let command = pm_kernel::TextCommand::StyleSelection {
            layer_id: selected.layer.clone(),
            range: selected.range.clone(),
            field: field.into(),
            value,
        };
        Ok(Some(Request::new(
            caller,
            pm_kernel::Call::Transact {
                label: Some(command.label()),
                expected_revision: Some(model.revision()),
                body: pm_kernel::WriteBody::Commands(vec![command.into()]),
            },
        )))
    }
}

pub(super) struct Readout {
    selection: Characters,
    styles: Vec<pm_model::Value>,
}

impl Characters {
    pub(super) fn readout(&self, model: &Inspector) -> Readout {
        let styles = match model
            .layer_node(&self.layer)
            .ok()
            .and_then(|l| l.get("d")?.get("styles"))
            .map(Node::to_value)
        {
            Some(pm_model::Value::Array(styles)) => styles,
            _ => Vec::new(),
        };
        Readout {
            selection: self.clone(),
            styles,
        }
    }
}

impl Readout {
    pub(super) fn read(
        &self,
        model: &mut Inspector,
        field: &str,
        base: pm_model::Value,
        time: f64,
    ) -> (pm_model::Value, bool) {
        pm_kernel::commands::text::selection_value(
            &self.styles,
            self.selection.range.clone(),
            field,
            base,
            |path| {
                model
                    .binding_state(
                        &Binding::Property(PropertyId::new(&self.selection.layer, path)),
                        time,
                    )
                    .ok()
                    .map(|s| s.value)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{HistoryCall, KernelActor, KernelConfig, OpenSource, SelectionCall};

    fn control<'a>(s: &'a Value, id: &str) -> &'a Value {
        let row = s["sections"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["rows"].as_array().unwrap())
            .find(|r| r["id"] == id)
            .unwrap();
        let c = &row["control"];
        if c["kind"] == "number" {
            &c["axes"][0]
        } else {
            c
        }
    }

    #[test]
    fn character_controls_style_only_the_selected_utf16_range_and_expire() {
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = pm_model::json::parse(r##"{"id":"test","name":"Test","w":640,"h":360,"fps":30,"dur":5,"assets":{},"comps":{},"layers":[
            {"id":"title","type":"text","name":"Title","from":0,"dur":5,"on":true,"p":{},"fx":[],
             "d":{"text":"A😀BC","font":"Helvetica","weight":400,"size":72,"italic":false,
                  "tracking":0,"leading":1.2,"align":"left","color":"#ffffff","fontAxis.wdth":{"v":100,"kf":[]}}}
        ]}"##).unwrap();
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
        let mut model = Inspector::new(
            run(Request::new(
                caller,
                SelectionCall::Layers {
                    ids: vec!["title".into()],
                    add: false,
                },
            )),
            Default::default(),
        );
        let mut props = Properties::default();
        props.text_selection(&json!({"layer":"title","start":1,"end":3}));
        let first = props.snapshot(&mut model, 0., false).unwrap();
        assert!(
            control(&first, "content.color")
                .get("opacityBinding")
                .is_none()
        );
        let hex = control(&first, "content.color")["hexBinding"]["handle"]
            .as_str()
            .unwrap();
        assert!(
            props
                .write(&mut model, caller, hex, "oops".into(), 0.)
                .is_err()
        );
        for (input, expected) in [
            ("#f80", "#FF8800"),
            ("#f808", "#FF880088"),
            ("34c759", "#34C75988"),
            ("#fffF", "#FFFFFFFF"),
        ] {
            let request = props
                .write(&mut model, caller, hex, input.into(), 0.)
                .unwrap();
            model.sync(run(request));
            let snapshot = props.snapshot(&mut model, 0., false).unwrap();
            assert_eq!(control(&snapshot, "content.color")["value"], expected);
            assert!(model.layer("title").unwrap().get("compat").is_none());
        }
        let stale = control(&first, "content.size")["binding"]["handle"]
            .as_str()
            .unwrap();
        for (id, value) in [
            ("content.size", json!(90)),
            ("content.italic", json!(true)),
            ("content.weight", json!(700)),
            ("content.tracking", json!(4)),
            ("content.color", json!("#F05232FF")),
            ("fontAxis.wdth", json!(125)),
            ("content.font", json!("Courier")),
        ] {
            let snapshot = props.snapshot(&mut model, 0., false).unwrap();
            let c = control(&snapshot, id);
            let handle = if id == "content.color" {
                &c["hexBinding"]
            } else {
                &c["binding"]
            };
            let request = props
                .write(
                    &mut model,
                    caller,
                    handle["handle"].as_str().unwrap(),
                    crate::data::model(&value).unwrap(),
                    0.,
                )
                .unwrap();
            model.sync(run(request));
            let snapshot = props.snapshot(&mut model, 0., false).unwrap();
            assert_eq!(control(&snapshot, id)["value"], value, "{id}");
        }
        let layer = model.layer("title").unwrap();
        assert_eq!(layer.get("compat").unwrap().as_f64(), Some(2.));
        let d = layer.get("d").unwrap();
        assert_eq!(d.get("size").unwrap().as_f64(), Some(72.));
        assert_eq!(d.get("font").unwrap().as_str(), Some("Helvetica"));
        let styles = d.get("styles").unwrap().as_array().unwrap();
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].get("start").unwrap().as_f64(), Some(1.));
        assert_eq!(styles[0].get("end").unwrap().as_f64(), Some(3.));
        model.sync(run(Request::new(caller, HistoryCall::Undo)));
        assert_eq!(
            control(
                &props.snapshot(&mut model, 0., false).unwrap(),
                "content.font"
            )["value"],
            "Helvetica"
        );
        props.text_selection(&json!({"layer":"title","start":0,"end":4}));
        let mixed = props.snapshot(&mut model, 0., false).unwrap();
        assert_eq!(control(&mixed, "content.size")["mixed"], true);
        assert_eq!(control(&mixed, "content.font")["mixed"], false);
        assert!(
            props
                .write(&mut model, caller, stale, 10.0.into(), 0.)
                .is_err()
        );
        props.text_selection(&Value::Null);
        let whole = props.snapshot(&mut model, 0., false).unwrap();
        assert_eq!(control(&whole, "content.size")["value"], 72);
        assert_eq!(control(&whole, "content.size")["mixed"], false);

        // Direct property writes materialize a string as a channel. Later
        // viewer edits through ContentCommand must still move it exactly once.
        let mut patch = pm_model::Map::new();
        patch.insert("text", "xyZA😀BC".into());
        let edits: [(pm_kernel::Command, f64); 2] = [
            (
                pm_kernel::PropertyCommand::Set(pm_kernel::commands::properties::SetProperty::new(
                    "title", "c.text", "ZA😀BC", 0.,
                ))
                .into(),
                2.,
            ),
            (
                pm_kernel::ContentCommand::Set {
                    layer_id: "title".into(),
                    patch,
                    time: 0.,
                }
                .into(),
                4.,
            ),
        ];
        for (edit, start) in edits {
            model.sync(run(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: None,
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![edit]),
                },
            )));
            let layer = model.layer("title").unwrap();
            let d = layer.get("d").unwrap();
            let span = &d.get("styles").unwrap().as_array().unwrap()[0];
            assert_eq!(span.get("start").unwrap().as_f64(), Some(start));
            assert_eq!(span.get("end").unwrap().as_f64(), Some(start + 2.));
        }
    }
}
