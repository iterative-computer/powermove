//! Defaults that depend on the inspector's creation presets or imported assets.
use super::*;
use pm_panel_studio3d::extrude;
use pm_scene3d::schema;

impl Properties {
    pub(super) fn reset_value(
        &self,
        model: &Inspector,
        path: &str,
    ) -> Result<Option<Value>, String> {
        if let Some(value) = self.vector_reset.get(path) {
            return Ok(Some(value.clone()));
        }
        if let Some(axis) = self.axes.get(path) {
            return Ok(Some(json!(axis.default)));
        }
        let Some((group, field)) = path.split_once('.') else {
            return Ok(None);
        };
        let record = || {
            let layer = model.primary().ok_or("No layer selected")?;
            model
                .layer_node(layer)
                .map(studio_record)
                .map_err(|e| e.to_string())
        };
        let value = match group {
            "geo" => extrude::defaults(&record()?)["geo"].get(field).cloned(),
            "ms" => {
                let (side, name) = field.split_once('.').ok_or("Invalid surface")?;
                extrude::defaults(&record()?)["surfaces"][side]
                    .get(name)
                    .cloned()
                    .or_else(|| schema::channel_default("surface", name))
            }
            "mi" => {
                let (index, name) = field.split_once('.').ok_or("Invalid material")?;
                let record = record()?;
                let object = &record["d"]["data"]["object"];
                let slot = object["source"]["assetId"]
                    .as_str()
                    .and_then(|asset| self.slots.get(asset))
                    .and_then(|slots| {
                        slots
                            .iter()
                            .find(|s| s["index"].as_u64() == index.parse().ok())
                    });
                PART_MATERIAL_FIELDS
                    .iter()
                    .find(|(key, ..)| *key == name)
                    .map(|(_, _, range, _)| part_material_default(object, slot, name, *range))
            }
            "m" => schema::channel_default("material", field),
            "light" | "camera" | "environment" | "world" | "fog" | "terrain" | "scatter" => {
                schema::channel_default(group, field)
            }
            "3d" => match field {
                "extrude.enabled" | "dof.enabled" => Some(json!(false)),
                "extrude.surface" => Some(json!("front")),
                "extrude.bevelStyle" | "extrude.quality" => extrude::defaults(&record()?)["geo"]
                    .get(&field["extrude.".len()..])
                    .cloned(),
                "projection" => Some(json!("perspective")),
                "type" => Some(json!("sun")),
                "castShadow" | "receiveShadow" | "world.visible" => Some(json!(true)),
                "screen" => Some(Value::Null),
                _ if field.contains(".map.") || field.starts_with("texture.") => Some(Value::Null),
                _ => field
                    .strip_prefix("options.")
                    .and_then(|key| schema::channel_default("materialOptions", key)),
            },
            "25d" if field == "dof.enabled" => Some(json!(false)),
            _ => None,
        };
        Ok(value)
    }
}
