//! Inspector clipboard. Store values at the playhead, never the source layer's
//! handles. Resolve every destination again before planning a single Undo step.
use super::*;
use pm_kernel::{Call, Command, WriteBody};
use pm_panel_studio3d::extrude;

pub(super) struct Clipboard {
    section: String,
    single: bool,
    fields: BTreeMap<String, Field>,
}

struct Field {
    kind: String,
    values: Vec<Value>,
    position_unit: Option<String>,
}

// Match the selected face, material slot or vector path by property. A sparse
// material keeps its control id until the selection changes after first edit.
fn key(id: &str) -> &str {
    if let Some((_, field)) = id.strip_prefix("g.").and_then(|s| s.split_once('.')) {
        return match field {
            "fillPaint.color" => "fill",
            "strokePaint.color" => "stroke",
            "fillPaint.opacity" => "fillOpacity",
            "strokePaint.opacity" => "strokeOpacity",
            _ => field,
        };
    }
    ["ms.", "3d.extrude.", "mi.", "3d.part."]
        .iter()
        .find_map(|prefix| id.strip_prefix(prefix)?.split_once('.'))
        .map_or(id, |(_, field)| field)
}

fn inputs(row: &Value) -> &[Value] {
    let control = &row["control"];
    control["axes"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(control), Vec::as_slice)
}

fn supported(row: &Value) -> bool {
    let Some(id) = row["id"].as_str() else {
        return false;
    };
    !matches!(id, "3d.extrude.surface" | "3d.part.select" | "3d.finish")
        && !id.starts_with("vector-control.")
        && !id.starts_with("vector-point.")
        && !id.starts_with("vector-path.")
        && row["pathNavigation"].is_null()
        && row["hidden"] != true
        && row["disabled"] != true
        && !inputs(row).is_empty()
        && inputs(row).iter().all(|input| {
            input["disabled"] != true
                && input["binding"]["handle"].is_string()
                && input.get("value").is_some()
        })
}

// Text and layer relationships are only copied by an explicit row action.
fn section_setting(row: &Value) -> bool {
    !matches!(
        row["id"].as_str(),
        Some("content.text" | "layer.parent" | "layer.matteSource" | "layer.matteMode")
    )
}

// Position axes share a unit. Studio scale is a percentage even without a suffix.
fn position_unit(row: &Value) -> Option<&str> {
    if row["id"] != "position" {
        return None;
    }
    inputs(row).first()?["unit"].as_str()
}

impl Clipboard {
    fn matching_field(&self, row: &Value) -> Option<&Field> {
        let field = self.fields.get(key(row["id"].as_str()?))?;
        field
            .accepts(row, self.fields.contains_key("content.font"))
            .then_some(field)
    }
}

impl Field {
    fn accepts(&self, row: &Value, with_font: bool) -> bool {
        self.kind == row["control"]["kind"]
            && self.position_unit.as_deref() == position_unit(row)
            && self.values.len() == inputs(row).len()
            && self.values.iter().zip(inputs(row)).all(|(value, input)| {
                if self.kind == "choice"
                    // The menu describes the old font until the paste completes.
                    && !(with_font && row["id"] == "content.weight")
                    && input["rows"].is_null()
                    && let Some(options) =
                        input["options"].as_array().filter(|list| !list.is_empty())
                {
                    return options.iter().any(|option| {
                        option["disabled"] != true && option.get("v").unwrap_or(option) == value
                    });
                }
                let Some(x) = value.as_f64() else { return true };
                input["min"].as_f64().is_none_or(|min| x >= min)
                    && input["max"].as_f64().is_none_or(|max| x <= max)
            })
    }
}

impl Properties {
    pub(super) fn settings_availability(&self, model: &Inspector, sections: &mut [Value]) {
        let Some(layer) = model.primary() else { return };
        let editable = model.editable(layer);
        for section in sections {
            let matches_section =
                self.clipboard.as_ref().map(|c| c.section.as_str()) == section["id"].as_str();
            let mut copy = false;
            let mut paste = false;
            for row in section["rows"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .filter(|r| supported(r))
            {
                if inputs(row).iter().all(|input| input["mixed"] != true) {
                    row["copyable"] = json!(true);
                    copy |= section_setting(row);
                }
                if matches_section
                    && editable
                    && row["locked"] != true
                    && let Some(clip) = &self.clipboard
                    && clip.matching_field(row).is_some()
                {
                    if clip.single {
                        row["pasteable"] = json!(true);
                    }
                    paste |= section_setting(row);
                }
            }
            if copy {
                section["copyable"] = json!(true);
            }
            if paste {
                section["pasteable"] = json!(true);
            }
        }
    }

    fn capture_fields<'a>(
        &self,
        model: &mut Inspector,
        time: f64,
        rows: impl Iterator<Item = &'a Value>,
    ) -> Result<BTreeMap<String, Field>, String> {
        let mut fields = BTreeMap::new();
        for row in rows {
            let id = row["id"].as_str().ok_or("Property id")?;
            let mut values = Vec::new();
            for input in inputs(row) {
                // Some axis readouts round for display. Keep full precision.
                let handle = input["binding"]["handle"]
                    .as_str()
                    .ok_or("Property handle")?;
                let value = if self.row_channels.contains_key(id) {
                    let states = self
                        .adapter
                        .read(model, handle, time)
                        .map_err(|e| e.to_string())?;
                    crate::data::wire(&states.first().ok_or("Missing value")?.value)
                } else {
                    input["value"].clone()
                };
                values.push(value);
            }
            fields.insert(
                key(id).into(),
                Field {
                    kind: row["control"]["kind"]
                        .as_str()
                        .ok_or("Property kind")?
                        .into(),
                    position_unit: position_unit(row).map(str::to_owned),
                    values,
                },
            );
        }
        Ok(fields)
    }

    pub(super) fn transfer_settings(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        intent: &Value,
        time: f64,
    ) -> Result<Option<Request>, String> {
        let snapshot = self.snapshot(model, time, false)?;
        if intent["target"] != self.key || snapshot["target"]["kind"] != "layers" {
            return Err("The selection changed".into());
        }
        let section = intent["section"].as_str();
        let property = intent["property"].as_str();
        if section.is_some() == property.is_some() {
            return Err("Choose a property or section".into());
        }
        let sections = snapshot["sections"].as_array().ok_or("No sections")?;
        let group = sections
            .iter()
            .find(|s| match section {
                Some(id) => s["id"] == id,
                None => s["rows"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["id"] == intent["property"])),
            })
            .ok_or("These settings are no longer available")?;
        let rows = group["rows"]
            .as_array()
            .ok_or("No properties")?
            .iter()
            .filter(|r| property.map_or_else(|| section_setting(r), |id| r["id"] == id));
        if intent["type"] == "copy-settings" {
            let fields =
                self.capture_fields(model, time, rows.filter(|r| r["copyable"] == true))?;
            if fields.is_empty() {
                return Err("No settings to copy".into());
            }
            self.clipboard = Some(Clipboard {
                section: group["id"].as_str().ok_or("Section id")?.into(),
                single: property.is_some(),
                fields,
            });
            return Ok(None);
        }
        let clip = self.clipboard.as_ref().ok_or("Copy settings first")?;
        if section.is_some() && group["pasteable"] != true {
            return Err("Incompatible settings".into());
        }
        let layer = model.primary().ok_or("No selected layer")?.to_owned();
        if !model.editable(&layer) {
            return Err("The layer is locked".into());
        }
        let mut commands = Vec::new();
        for row in rows.filter(|r| supported(r) && r["locked"] != true) {
            let id = row["id"].as_str().ok_or("Property id")?;
            let Some(field) = clip.matching_field(row) else {
                continue;
            };
            if property.is_some() && row["pasteable"] != true {
                return Err("Incompatible property".into());
            }
            // Geometry below the toggle may be absent on a flat layer.
            if section == Some("3d.extrude") {
                if id != "3d.extrude.enabled" {
                    continue;
                }
                // Re-enabling a zero-depth object would initialize its materials
                // again, even though the user only copied geometry.
                if row["control"]["value"] == true
                    && field.values.first() == Some(&Value::Bool(true))
                    && !clip.single
                {
                    continue;
                }
            }
            let values = field
                .values
                .iter()
                .map(crate::data::model)
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(paths) = self.row_channels.get(id).filter(|paths| paths.len() > 1) {
                // Give linked scale all axes at once, so one axis doesn't drive the others.
                let bindings = paths
                    .iter()
                    .map(|path| Binding::Property(PropertyId::new(&layer, path)))
                    .collect::<Vec<_>>();
                append(
                    &mut commands,
                    model
                        .set_many(caller, &bindings, &values, time)
                        .map_err(|e| e.to_string())?,
                )?;
            } else {
                for (input, value) in inputs(row).iter().zip(values) {
                    let handle = input["binding"]["handle"]
                        .as_str()
                        .ok_or("Property handle")?;
                    append(
                        &mut commands,
                        self.write(model, caller, handle, value, time)?,
                    )?;
                }
            }
        }
        if section == Some("3d.extrude") {
            let mut patch = json!({});
            for (id, field) in &clip.fields {
                if let Some(name) = id
                    .strip_prefix("geo.")
                    .or_else(|| id.strip_prefix("3d.extrude."))
                    && name != "enabled"
                    && let [value] = field.values.as_slice()
                {
                    patch[name] = value.clone();
                }
            }
            if patch.as_object().is_some_and(|p| !p.is_empty()) {
                commands.push(extrude::geometry_patch(
                    model.published(),
                    time,
                    &layer,
                    patch,
                ));
            }
        }
        if commands.is_empty() {
            return Err("No matching settings".into());
        }
        Ok(Some(
            Request::new(
                caller,
                Call::Transact {
                    label: Some(
                        if clip.single {
                            "Paste Property"
                        } else {
                            "Paste Settings"
                        }
                        .into(),
                    ),
                    expected_revision: Some(model.revision()),
                    body: WriteBody::Commands(commands),
                },
            )
            .with_document(model.document_id()),
        ))
    }
}

fn append(commands: &mut Vec<Command>, request: Request) -> Result<(), String> {
    let Call::Transact {
        body: WriteBody::Commands(batch),
        ..
    } = request.call
    else {
        return Err("Expected a property edit".into());
    };
    commands.extend(batch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_settings_leave_parent_and_matte_links_alone() {
        for id in ["layer.parent", "layer.matteSource", "layer.matteMode"] {
            assert!(!section_setting(&json!({"id":id})));
        }
        assert!(section_setting(&json!({"id":"layer.blendMode"})));
    }

    #[test]
    fn position_requires_matching_units_but_scale_does_not() {
        for (id, unit) in [("position", "px"), ("scale", "%")] {
            let mut row =
                json!({"id":id,"control":{"kind":"number","axes":vec![json!({"unit":unit});3]}});
            let field = Field {
                kind: "number".into(),
                values: vec![json!(100); 3],
                position_unit: position_unit(&row).map(str::to_owned),
            };
            assert!(field.accepts(&row, false));
            row["control"]["axes"] = json!(vec![json!({"unit":""}); 3]);
            assert_eq!(field.accepts(&row, false), id == "scale");
        }
    }

    #[test]
    fn weight_uses_the_current_menu_only_when_the_font_stays() {
        let row = json!({"id":"content.weight","control":{"kind":"choice","options":[{"v":700}]}});
        let field = Field {
            kind: "choice".into(),
            values: vec![json!(900)],
            position_unit: None,
        };
        assert!(!field.accepts(&row, false));
        assert!(field.accepts(&row, true));
    }
}
