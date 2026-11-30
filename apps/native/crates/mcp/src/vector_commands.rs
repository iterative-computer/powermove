//! Translate apply_commands vector operations into the kernel transaction.

use crate::{Error, Result, model};
use pm_kernel::{
    Command,
    commands::{
        masks::MaskCommand,
        vector::{PathEdit, PointEdit, StaggerOrder, VectorCommand, VectorStylePatch},
    },
};
use pm_model::schema::{self, Codec};
use serde_json::Value;

pub(crate) const ACTIONS: &str = "convertShape, addPath, append, prepend, editPoints, insert, delete, bend, cut, close, open, reverse, outlineStroke, key, setMorph, morphToLayer, morphToGeometry, setStyle, addAnimator, setAnimator, removeAnimator, reorderAnimator, setFollow, staggerChildren";

pub(crate) fn plan(c: &Value, layer_id: String, playhead: f64) -> Result<Command> {
    let input = &c["patch"];
    let action = text(c, "action")?;
    let time = c["time"].as_f64().unwrap_or(playhead);
    let path = || text(c, "pathId").map(str::to_owned);
    let animator = || text(c, "animatorId").map(str::to_owned);
    let contour = || optional_index(input, "contour");
    let fields = |name| {
        input[name]
            .as_array()
            .ok_or_else(|| Error::invalid(format!("{name} must be an array")))
    };
    Ok(match action {
        "convertShape" => VectorCommand::ConvertShape {
            layer_id,
            path_id: path()?,
            time,
        }
        .into(),
        "addPath" => MaskCommand::AddPath {
            layer_id,
            path_id: path()?,
            mask_id: input["maskId"].as_str().map(str::to_owned),
        }
        .into(),
        "setStyle" => VectorCommand::SetStyle {
            layer_id,
            path_id: c["pathId"].as_str().map(str::to_owned),
            time,
            patch: VectorStylePatch {
                stroke_style: optional(input, "strokeStyle")?,
                fill_paint: optional(input, "fillPaint")?,
                stroke_paint: optional(input, "strokePaint")?,
                fill_rule: optional(input, "fillRule")?,
                fill_enabled: input["fillEnabled"].as_bool(),
                stroke_width: input["strokeWidth"].as_f64(),
            },
        }
        .into(),
        "addAnimator" => VectorCommand::AddAnimator {
            layer_id,
            animator: decode(input, "animator")?,
        }
        .into(),
        "setAnimator" => VectorCommand::SetAnimator {
            layer_id,
            animator_id: animator()?,
            patch: decode(input, "animator")?,
        }
        .into(),
        "removeAnimator" => VectorCommand::RemoveAnimator {
            layer_id,
            animator_id: animator()?,
        }
        .into(),
        "reorderAnimator" => VectorCommand::ReorderAnimator {
            layer_id,
            animator_id: animator()?,
            index: index(input, "index")?,
        }
        .into(),
        "setFollow" => VectorCommand::SetFollow {
            layer_id,
            binding: if input.is_null() {
                None
            } else {
                Some(decode(input, "binding")?)
            },
        }
        .into(),
        "staggerChildren" => {
            let frames = input["frames"]
                .as_i64()
                .and_then(|n| n.try_into().ok())
                .ok_or_else(|| Error::invalid("frames must be an integer"))?;
            let order = match input["order"].as_str() {
                None | Some("layer") => StaggerOrder::Layer,
                Some("fromCenter") => StaggerOrder::FromCenter,
                Some("random") => StaggerOrder::Random {
                    seed: input["seed"].as_u64().unwrap_or(0),
                },
                _ => return Err(Error::invalid("Unknown stagger order")),
            };
            VectorCommand::StaggerChildren {
                layer_id,
                frames,
                order,
            }
            .into()
        }
        _ => {
            let edit = match action {
                "append" | "prepend" => PathEdit::Append {
                    contour: contour()?,
                    point: decode(&input["point"], "point")?,
                    prepend: action == "prepend",
                },
                "editPoints" => PathEdit::EditPoints(
                    fields("points")?
                        .iter()
                        .map(|item| {
                            Ok(PointEdit {
                                contour: optional_index(item, "contour")?,
                                point_id: text(item, "pointId")?.to_owned(),
                                patch: decode(&item["patch"], "point patch")?,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?,
                ),
                "insert" => PathEdit::Insert {
                    contour: contour()?,
                    segment: index(input, "segment")?,
                    t: number(input, "t")?,
                    point_id: text(input, "pointId")?.to_owned(),
                },
                "delete" => PathEdit::Delete {
                    points: fields("points")?
                        .iter()
                        .map(|item| {
                            Ok((
                                optional_index(item, "contour")?,
                                text(item, "pointId")?.to_owned(),
                            ))
                        })
                        .collect::<Result<Vec<_>>>()?,
                },
                "bend" => PathEdit::Bend {
                    contour: contour()?,
                    segment: index(input, "segment")?,
                    t: number(input, "t")?,
                    dx: number(input, "dx")?,
                    dy: number(input, "dy")?,
                },
                "cut" => PathEdit::Cut {
                    contour: contour()?,
                    point_id: text(input, "pointId")?.to_owned(),
                    duplicate_id: text(input, "duplicateId")?.to_owned(),
                },
                "close" | "open" => PathEdit::SetClosed {
                    contour: contour()?,
                    closed: action == "close",
                },
                "reverse" => PathEdit::Reverse,
                "outlineStroke" => PathEdit::OutlineStroke,
                "key" => PathEdit::Key,
                "setMorph" => PathEdit::SetMorph {
                    morph: decode(input, "morph settings")?,
                },
                "morphToLayer" => PathEdit::SetMorphTarget {
                    source_layer_id: text(input, "sourceLayerId")?.to_owned(),
                    source_path_id: input["sourcePathId"].as_str().map(str::to_owned),
                },
                "morphToGeometry" => PathEdit::SetMorphGeometry {
                    geometry: decode(input, "geometry")?,
                },
                _ => return Err(Error::invalid(format!("Unknown vector action {action}"))),
            };
            VectorCommand::EditPath {
                layer_id,
                path_id: path()?,
                time,
                edit,
            }
            .into()
        }
    })
}

fn decode<T: Codec>(value: &Value, label: &str) -> Result<T> {
    let decoded =
        T::decode(model(value)).map_err(|_| Error::invalid(format!("Invalid {label}")))?;
    let mismatches = schema::mismatches(&decoded);
    if !mismatches.is_empty() {
        return Err(Error::invalid(format!(
            "Invalid {label} field {}",
            mismatches[0]
        )));
    }
    Ok(decoded)
}

fn optional<T: Codec>(v: &Value, key: &str) -> Result<Option<T>> {
    v.get(key).map(|v| decode(v, key)).transpose()
}

fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid(format!("{key} is required")))
}

fn number(v: &Value, key: &str) -> Result<f64> {
    v[key]
        .as_f64()
        .ok_or_else(|| Error::invalid(format!("{key} must be a number")))
}

fn index(v: &Value, key: &str) -> Result<usize> {
    v[key]
        .as_u64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| Error::invalid(format!("{key} must be a nonnegative integer")))
}

fn optional_index(v: &Value, key: &str) -> Result<usize> {
    if v.get(key).is_some() {
        index(v, key)
    } else {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vector_command_decodes_a_multicontour_point_edit() {
        let c = json!({"type":"edit_vector","target":"a","action":"editPoints","pathId":"p","time":2,
            "patch":{"points":[{"contour":1,"pointId":"v","patch":{"x":9,"mirroring":"angle"}}]}});
        let Command::Vector(VectorCommand::EditPath {
            edit: PathEdit::EditPoints(edits),
            time,
            ..
        }) = plan(&c, "a".into(), 0.0).unwrap()
        else {
            panic!("expected a point edit")
        };
        assert_eq!(time, 2.0);
        assert_eq!(edits[0].contour, 1);
        assert_eq!(edits[0].patch.x, Some(9.0));
    }
}
