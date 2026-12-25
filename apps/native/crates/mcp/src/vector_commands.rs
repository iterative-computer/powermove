//! Translate apply_commands vector operations into the kernel transaction.

use crate::{Error, Result, model};
use pm_builtins::svg_import;
use pm_kernel::{
    Command, LayerCommand,
    commands::{
        masks::MaskCommand,
        vector::{PathEdit, PointEdit, StaggerOrder, VectorCommand, VectorStylePatch},
    },
};
use pm_model::schema::{self, Codec};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const ACTIONS: &str = "convertShape, addPath, append, prepend, editPoints, insert, delete, bend, cut, close, open, reverse, outlineStroke, key, setMorph, morphToLayer, morphToGeometry, setStyle, addAnimator, setAnimator, removeAnimator, reorderAnimator, setFollow, staggerChildren";

const DRAW: &str = "To draw a path or a whole SVG, write pm.shapes.svg(\"M0 0 L100 50\"); to turn one shape into another, pm.shapes.morph.";

/// A shape layer's own content is a preset outline; paths come from SVG.
pub(crate) fn check_shape(content: &Value) -> Result<()> {
    const SHAPES: [&str; 5] = ["rect", "ellipse", "polygon", "star", "line"];
    let path = ["path", "d", "svg", "pathData"].iter().any(|key| content.get(key).is_some())
        || content["points"].is_array();
    let named = content["shape"].as_str().or(content["shape"]["v"].as_str());
    if !path && named.is_none_or(|shape| SHAPES.contains(&shape)) {
        return Ok(());
    }
    Err(Error::invalid(format!(
        "A shape layer's content is {{ shape: \"rect\" | \"ellipse\" | \"polygon\" | \"star\" | \"line\" }}, with points a number. {DRAW}"
    )))
}

/// `add_svg`: the command and `{ id, layers, notes }`, each part under its
/// SVG id, or its kind and number (path1, rect2) when it has none.
pub(crate) fn draw(c: &Value, at: f64, end: f64, frame: (f64, f64)) -> Result<(Command, Value)> {
    let number = |v: &Value, or: f64| if v.is_null() { Some(or) } else { v.as_f64() };
    let bad = |what| Error::invalid(format!("add_svg: {what}"));
    let axis = |i: usize, or| number(&c["position"][i], or).ok_or_else(|| bad("position is [x, y]"));
    let scale = number(&c["scale"], 100.).ok_or_else(|| bad("scale is a number (100 = as drawn)"))?;
    let place = svg_import::Placement {
        file: c["name"].as_str().unwrap_or("SVG"),
        source: None,
        asset: None,
        at,
        duration: number(&c["duration"], (end - at).max(0.1)).ok_or_else(|| bad("duration is seconds"))?,
        center: (axis(0, frame.0 / 2.)?, axis(1, frame.1 / 2.)?),
        index: None,
        track: None,
        comp: None,
        update: None,
    };
    let (art, mut command) = svg_import::draw(text(c, "svg")?, place).map_err(Error::invalid)?;
    let Command::Layer(LayerCommand::Svg(block)) = &mut command else {
        unreachable!("an SVG draws one block")
    };
    for key in ["scale.x", "scale.y"] {
        block.layers[0].layer.add.properties.insert(key, pm_model::Value::from(scale));
    }
    let mut layers = BTreeMap::new();
    let mut unnamed = vec![];
    for add in block.layers.iter().map(|part| &part.layer.add) {
        // `#svg/…` groups are the parser's own (a viewBox's scale).
        match add.content.get("svgId").and_then(|id| id.as_str()) {
            Some(id) if id.starts_with("#svg/") => {}
            Some(id) if id.contains('#') => unnamed.push((id.replace(['#', ' '], "").to_lowercase(), &add.id)),
            Some(id) => _ = layers.insert(id.to_owned(), &add.id),
            None => {}
        }
    }
    for (mut key, id) in unnamed {
        while layers.contains_key(&key) {
            key.push('_');
        }
        layers.insert(key, id);
    }
    let data = json!({"id": art.layer, "layers": layers, "notes": art.notes});
    Ok((command, data))
}

pub(crate) fn plan(c: &Value, layer_id: String, playhead: f64) -> Result<Command> {
    let input = &c["patch"];
    let action = text(c, "action")?;
    let time = c["time"].as_f64().unwrap_or(playhead);
    let path = || {
        text(c, "pathId").map(str::to_owned).map_err(|_| {
            Error::invalid(format!(
                "{action} needs pathId: {} {DRAW}",
                if action == "convertShape" {
                    "a new id for the path the shape becomes (\"path\")."
                } else {
                    "a path of this layer (pm.layers.get(id) lists them in content.paths)."
                }
            ))
        })
    };
    let animator = || text(c, "animatorId").map(str::to_owned);
    let contour = || optional_index(input, "contour");
    let fields = |name| {
        input[name]
            .as_array()
            .ok_or_else(|| {
                Error::invalid(format!(
                    "{action} takes patch.{name}: [{{ contour, pointId{} }}], points the path has. {DRAW}",
                    if action == "editPoints" { ", patch: { x, y }" } else { "" }
                ))
            })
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
        "addAnimator" if input["kind"].is_null() => {
            return Err(Error::invalid(
                "addAnimator takes patch: { kind: \"trim\", … }. pm.shapes.draw(layer) draws strokes on; pm.shapes.animate(layer, kind, params) adds trim, offset, wiggle, roundCorners, zigZag, puckerBloat, twist or repeater.",
            ));
        }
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
                "setMorph" => {
                    let mut morph = input.clone();
                    let ease = morph.as_object_mut().and_then(|m| m.remove("ease"));
                    PathEdit::SetMorph {
                        morph: decode(&morph, "morph settings")?,
                        ease: crate::commands::ease(&ease.unwrap_or_default())?,
                    }
                }
                "morphToLayer" => PathEdit::SetMorphTarget {
                    source_layer_id: text(input, "sourceLayerId")?.to_owned(),
                    source_path_id: input["sourcePathId"].as_str().map(str::to_owned),
                },
                "morphToGeometry" => PathEdit::SetMorphGeometry {
                    geometry: match input["geometry"].as_str() {
                        Some(d) => svg_import::path_geometry(d).map_err(Error::invalid)?,
                        None => decode(input, "geometry")?,
                    },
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
