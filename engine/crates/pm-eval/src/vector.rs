//! Whole-path evaluation and legacy vector conversion at the project boundary.

use pm_model::{
    JsString, Map, Node, Value,
    schema::{Codec, PathContour, PathGeometry, PathPoint, PointMirroring, StrokeAlign},
};
use pm_vector::{
    Vertex,
    animator::Animator,
    kurbo::{Affine, Cap, Join, Point, Stroke},
    paint::{Paint, PaintKind, Stop},
    shape::ShapeKind,
};

use crate::{JsResult, JsValue, Scope, bounds::EvaluatedPath, node};

pub(crate) fn path_by_prefix<'d>(layer: &'d Node, prefix: &str) -> Option<&'d Node> {
    let (namespace, id) = prefix.split_once('.')?;
    let id_matches = |path: &&Node| node::is_str(node::member(Some(path), "id"), id);
    match namespace {
        "g" => node::array(node::member(node::member(Some(layer), "d"), "paths"))?
            .iter()
            .find(id_matches),
        "mp" => node::array(node::member(Some(layer), "masks"))?
            .iter()
            .find(id_matches)
            .and_then(|mask| node::member(Some(mask), "path")),
        _ => None,
    }
}

pub fn decode_geometry(value: &JsValue) -> Option<PathGeometry> {
    let JsValue::Object(value) = value else {
        return None;
    };
    value.get("contours")?;
    PathGeometry::decode(*value.clone()).ok()
}

pub fn vertex(point: &PathPoint) -> Vertex {
    Vertex {
        x: point.x.unwrap_or_default(),
        y: point.y.unwrap_or_default(),
        in_x: point.in_x.unwrap_or_default(),
        in_y: point.in_y.unwrap_or_default(),
        out_x: point.out_x.unwrap_or_default(),
        out_y: point.out_y.unwrap_or_default(),
    }
}

impl<'d> Scope<'_, 'd> {
    /// Complete geometry at composition time for authoring or a morph target.
    pub fn editable_path(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        time: f64,
        prefix: &str,
    ) -> JsResult<PathGeometry> {
        let evaluated = self.path_values(layer, path, time, prefix)?;
        if let Some(geometry) = evaluated.geometry.clone() {
            return Ok(geometry);
        }
        self.legacy_path_geometry(layer, path, &evaluated, time, prefix)
    }

    pub(crate) fn legacy_path_geometry(
        &mut self,
        layer: &'d Node,
        path: &'d Node,
        evaluated: &EvaluatedPath,
        time: f64,
        prefix: &str,
    ) -> JsResult<PathGeometry> {
        let mut points = Vec::new();
        let stored = node::array(node::member(Some(path), "vertices")).unwrap_or_default();
        for (values, raw) in evaluated.vertices.iter().zip(stored) {
            let get = |name: &str| {
                values
                    .iter()
                    .find(|(field, _)| field.as_str() == Some(name))
                    .map(|(_, n)| *n)
            };
            let id = node::string(node::member(Some(raw), "id")).cloned();
            let radius = if let Some(radius) = node::member(Some(raw), "cornerRadius") {
                let id = id.as_ref().map_or(String::new(), JsString::to_string_lossy);
                self.evaluated(
                    layer,
                    Some(radius),
                    time,
                    &format!("{prefix}.v.{id}.cornerRadius"),
                )?
                .to_number()
            } else {
                get("cornerRadius").unwrap_or_default()
            };
            points.push(PathPoint {
                id,
                x: get("x"),
                y: get("y"),
                in_x: get("inX"),
                in_y: get("inY"),
                out_x: get("outX"),
                out_y: get("outY"),
                mirroring: node::member(Some(raw), "mirroring")
                    .and_then(|value| PointMirroring::decode(value.to_value()).ok()),
                corner_radius: (radius.is_finite() && radius != 0.0).then_some(radius),
                ..PathPoint::default()
            });
        }
        let closed = evaluated
            .values
            .get(&JsString::from("closed"))
            .is_some_and(JsValue::truthy);
        Ok(PathGeometry {
            contours: Some(vec![PathContour {
                closed: Some(closed),
                points: Some(points),
                ..PathContour::default()
            }]),
            ..PathGeometry::default()
        })
    }

    pub fn vector_style(
        &mut self,
        layer: &'d Node,
        path: Option<&'d Node>,
        time: f64,
        width: f64,
    ) -> JsResult<EvaluatedStyle> {
        let content = node::member(Some(layer), "d");
        let id = node::string(node::member(path, "id")).map(JsString::to_string_lossy);
        let locate = |key: &str| {
            if let Some(style) = node::member(path, key) {
                (
                    Some(style),
                    format!("g.{}.{key}", id.as_deref().unwrap_or_default()),
                )
            } else {
                (node::member(content, key), format!("c.{key}"))
            }
        };
        let mut style = EvaluatedStyle::default();
        let (stroke, prefix) = locate("strokeStyle");
        if stroke.is_some() {
            let mut read = |key: &str| {
                self.evaluated(
                    layer,
                    node::member(stroke, key),
                    time,
                    &format!("{prefix}.{key}"),
                )
            };
            let cap = match read("cap")?.to_js_string().as_str() {
                Some("round") => Cap::Round,
                Some("square") => Cap::Square,
                _ => Cap::Butt,
            };
            let join = join(read("join")?);
            let miter = number(read("miterLimit")?, pm_vector::shape::CANVAS_MITER_LIMIT).max(1.0);
            let dash = node::array(node::member(stroke, "dashArray")).unwrap_or_default();
            let mut lengths = dash
                .iter()
                .filter_map(|n| node::number(Some(n)))
                .collect::<Vec<_>>();
            if lengths.len() != dash.len()
                || lengths.iter().any(|n| *n < 0.0 || !n.is_finite())
                || lengths.iter().all(|n| *n == 0.0)
            {
                lengths.clear();
            } else if lengths.len() % 2 == 1 {
                lengths.extend_from_within(..);
            }
            let sum: f64 = lengths.iter().sum();
            let offset = number(read("dashOffset")?, 0.0);
            let offset = if sum > 0.0 && sum.is_finite() {
                offset.rem_euclid(sum)
            } else {
                0.0
            };
            style.align = match read("align")?.to_js_string().as_str() {
                Some("inside") => Some(StrokeAlign::Inside),
                Some("outside") => Some(StrokeAlign::Outside),
                _ => None,
            };
            style.stroke = Some(
                Stroke::new(if width.is_finite() {
                    width.max(0.0)
                } else {
                    1.0
                })
                .with_caps(cap)
                .with_join(join)
                .with_miter_limit(miter)
                .with_dashes(offset, &lengths),
            );
        }
        for (key, out) in [
            ("fillPaint", &mut style.fill),
            ("strokePaint", &mut style.stroke_paint),
        ] {
            let (record, prefix) = locate(key);
            let Some(record) = record else { continue };
            let mut read = |key: &str| {
                self.evaluated(
                    layer,
                    node::member(Some(record), key),
                    time,
                    &format!("{prefix}.{key}"),
                )
            };
            let kind =
                match node::string(node::member(Some(record), "kind")).and_then(JsString::as_str) {
                    Some("linear") => PaintKind::Linear {
                        start: Point::new(number(read("x1")?, 0.0), number(read("y1")?, 0.0)),
                        end: Point::new(number(read("x2")?, 1.0), number(read("y2")?, 0.0)),
                    },
                    Some("radial") => {
                        let center = Point::new(number(read("x1")?, 0.0), number(read("y1")?, 0.0));
                        PaintKind::Radial {
                            center,
                            focal: Point::new(
                                number(read("focalX")?, center.x),
                                number(read("focalY")?, center.y),
                            ),
                            radius: number(read("radius")?, 1.0).max(0.0),
                        }
                    }
                    Some("solid") | None => PaintKind::Solid(match read("color")? {
                        JsValue::Undefined | JsValue::Null => String::new(),
                        value => value.to_js_string().to_string_lossy(),
                    }),
                    _ => continue,
                };
            let mut stops: Vec<_> = node::array(node::member(Some(record), "stops"))
                .unwrap_or_default()
                .iter()
                .filter_map(|stop| {
                    let at = |key| node::member(Some(stop), key);
                    Some(Stop {
                        position: node::finite_number(at("position"))?.clamp(0.0, 1.0),
                        color: node::string(at("color"))?.to_string_lossy(),
                        opacity: node::finite_number(at("opacity"))
                            .unwrap_or(100.0)
                            .clamp(0.0, 100.0)
                            / 100.0,
                    })
                })
                .collect();
            stops.sort_by(|a, b| a.position.total_cmp(&b.position));
            let transform = node::array(node::member(Some(record), "transform"))
                .and_then(|nodes| {
                    nodes
                        .iter()
                        .map(|node| node::finite_number(Some(node)))
                        .collect::<Option<Vec<_>>>()
                })
                .and_then(|n| n.try_into().ok())
                .map_or(Affine::IDENTITY, Affine::new);
            *out = Some(Paint {
                kind,
                opacity: number(read("opacity")?, 100.0).clamp(0.0, 100.0) / 100.0,
                transform,
                stops,
            });
        }
        Ok(style)
    }

    pub(crate) fn shape_animator(
        &mut self,
        layer: &'d Node,
        shape: &'d Node,
        time: f64,
    ) -> JsResult<Option<Animator>> {
        let id = node::string(node::member(Some(shape), "id"))
            .and_then(JsString::as_str)
            .unwrap_or_default();
        let kind = node::string(node::member(Some(shape), "kind"))
            .and_then(JsString::as_str)
            .unwrap_or_default();
        let mut read = |key: &str| {
            self.evaluated(
                layer,
                node::member(Some(shape), key),
                time,
                &format!("sa.{id}.{key}"),
            )
        };
        if node::member(Some(shape), "enabled").is_some() && !read("enabled")?.truthy() {
            return Ok(None);
        }
        let mut n = |key, default| read(key).map(|v| number(v, default));
        Ok(Some(match kind {
            "trim" => {
                let start = n("start", 0.0)?;
                let end = n("end", 100.0)?;
                let offset = n("offset", 0.0)?;
                Animator::Trim {
                    start,
                    end,
                    offset,
                    individually: read("mode")?.to_js_string().as_str() == Some("individually"),
                }
            }
            "offset" => {
                let amount = n("amount", 0.0)?;
                let miter_limit = n("miterLimit", 4.0)?.max(1.0);
                Animator::Offset {
                    amount,
                    miter_limit,
                    join: join(read("join")?),
                }
            }
            "wiggle" => Animator::Wiggle {
                size: n("size", 10.0)?,
                detail: n("detail", 6.0)?,
                speed: n("speed", 2.0)?,
                correlation: n("correlation", 50.0)?,
                seed: n("seed", 0.0)? as u64,
            },
            "roundCorners" => Animator::RoundCorners {
                radius: n("radius", 10.0)?,
            },
            "zigZag" => {
                let size = n("size", 10.0)?;
                let ridges = n("ridges", 3.0)?.round() as usize;
                Animator::ZigZag {
                    size,
                    ridges,
                    smooth: read("smooth")?.truthy(),
                }
            }
            "puckerBloat" => Animator::PuckerBloat {
                amount: n("amount", 0.0)?,
            },
            "twist" => Animator::Twist {
                angle: n("angle", 0.0)?,
                center: Point::new(n("centerX", 0.0)?, n("centerY", 0.0)?),
            },
            "repeater" => Animator::Repeater {
                copies: n("copies", 3.0)?
                    .round()
                    .clamp(1.0, pm_vector::path::MAX_COPIES) as u32,
                center: Point::new(n("centerX", 0.0)?, n("centerY", 0.0)?),
                x: n("x", 30.0)?,
                y: n("y", 0.0)?,
                rotation: n("rotation", 0.0)?,
                scale: n("scale", 100.0)?.clamp(0.0, 1000.0),
                fade_start: n("fadeStart", 100.0)?.clamp(0.0, 100.0),
                fade_end: n("fadeEnd", 100.0)?.clamp(0.0, 100.0),
                delay_frames: n("delayFrames", 0.0)?,
            },
            _ => return Ok(None),
        }))
    }
}

fn join(value: JsValue) -> Join {
    match value.to_js_string().as_str() {
        Some("round") => Join::Round,
        Some("bevel") => Join::Bevel,
        _ => Join::Miter,
    }
}

fn number(value: JsValue, default: f64) -> f64 {
    match value {
        JsValue::Number(n) if n.is_finite() => n,
        _ => default,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EvaluatedStyle {
    pub stroke: Option<Stroke>,
    pub align: Option<StrokeAlign>,
    pub fill: Option<Paint>,
    pub stroke_paint: Option<Paint>,
}

const COORDINATES: [&str; 7] = ["x", "y", "inX", "inY", "outX", "outY", "cornerRadius"];

/// Snapshot the legacy keys at their union, retaining old channels as a
/// continuous playback source. Separate channels may have different cubic
/// eases or expressions; one temporal ease on a Path key cannot encode them.
pub fn migrate_path<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    path: &'d Node,
    prefix: &str,
) -> JsResult<Option<Value>> {
    let props = node::member(Some(path), "p");
    if props.is_none() || node::member(props, "path").is_some() {
        return Ok(None);
    }
    let from = node::number(node::member(Some(layer), "from")).unwrap_or(0.0);
    let mut times = Vec::new();
    let mut collect = |prop| {
        for key in node::array(node::member(prop, "kf")).unwrap_or_default() {
            if let Some(t) = node::finite_number(node::member(Some(key), "t")) {
                times.push(t);
            }
        }
    };
    collect(node::member(props, "closed"));
    for vertex in node::array(node::member(Some(path), "vertices")).unwrap_or_default() {
        let vp = node::member(Some(vertex), "p");
        for key in COORDINATES {
            collect(node::member(vp, key));
        }
        collect(node::member(Some(vertex), "cornerRadius"));
    }
    times.sort_by(f64::total_cmp);
    times.dedup_by(|a, b| *a == *b);
    let mut channel = Map::new();
    let base = scope.editable_path(layer, path, from, prefix)?;
    channel.insert("v", base.encode());
    let mut keys = Vec::with_capacity(times.len());
    for t in times {
        let mut key = Map::new();
        key.insert("t", Value::Number(t));
        key.insert(
            "v",
            scope.editable_path(layer, path, from + t, prefix)?.encode(),
        );
        keys.push(Value::Object(key));
    }
    channel.insert("kf", Value::Array(keys));
    channel.insert("expr", Value::Null);
    channel.insert("legacyVertices", Value::Bool(true));
    Ok(Some(Value::Object(channel)))
}

/// Add the new channels to all compositions in a canonical document.
pub fn migrate_project(
    project: &mut Value,
    expressions: Option<std::sync::Arc<dyn crate::ExpressionEngine>>,
) -> bool {
    let Some(comps) = project.get("comps").and_then(Value::as_object) else {
        return false;
    };
    // Most projects have no legacy paths; avoid building an evaluation tree.
    let needs_migration = |comp: &Value| {
        comp.get("layers")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .any(|layer| {
                let needs = |path: &Value| path.get("p").is_some_and(|p| p.get("path").is_none());
                layer
                    .get("d")
                    .and_then(|d| d.get("paths"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .any(needs)
                    || layer
                        .get("masks")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|m| m.get("path"))
                        .any(needs)
            })
    };
    if !comps.values().any(needs_migration) {
        return false;
    }
    let root = Node::from_value_ref(project, 0);
    let open_id = pm_model::canonical::open_comp_id(project).map(str::to_owned);
    let open = open_id
        .as_deref()
        .and_then(|id| crate::Comp::in_root(&root, id, 0).ok());
    let Some(comps) = project
        .as_object_mut()
        .and_then(|p| p.get_mut("comps"))
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let workers = pm_model::parallel::workers();
    let mut evaluator = crate::Evaluator::new();
    if let Some(engine) = expressions.clone() {
        evaluator = evaluator.with_expressions(engine);
    }
    for (id, comp) in comps.iter_mut() {
        if !needs_migration(comp) {
            continue;
        }
        let Some(id) = id.as_str() else { continue };
        let Ok(source) = crate::Comp::in_root(&root, id, 0) else {
            continue;
        };
        let Some(layers) = comp
            .as_object_mut()
            .and_then(|c| c.get_mut("layers"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let open_ref = open.as_ref().unwrap_or(&source);
        let source_layers = source.layers();
        let count = layers.len().min(source_layers.len());
        #[cfg(not(target_arch = "wasm32"))]
        if workers >= 2 && count >= 16 {
            let threads = workers.min(count / 4).max(1);
            let chunk_size = count.div_ceil(threads);
            let expr_ref = expressions.as_ref();
            let root_ref = &root;
            let open_id_ref = open_id.as_deref();
            std::thread::scope(|s| {
                let mut layer_chunks = layers[..count].chunks_mut(chunk_size);
                let mut before_chunks = source_layers[..count].chunks(chunk_size);
                let first_layers = layer_chunks.next();
                let first_before = before_chunks.next();
                let handles: Vec<_> = layer_chunks
                    .zip(before_chunks)
                    .map(|(l_chunk, b_chunk)| {
                        s.spawn(move || {
                            let Ok(local_source) = crate::Comp::in_root(root_ref, id, 0) else {
                                return;
                            };
                            let local_open = open_id_ref
                                .and_then(|oid| crate::Comp::in_root(root_ref, oid, 0).ok());
                            let mut ev = crate::Evaluator::new();
                            if let Some(engine) = expr_ref {
                                ev = ev.with_expressions(engine.clone());
                            }
                            let mut scope = Scope::new(
                                &mut ev,
                                &local_source,
                                local_open.as_ref().unwrap_or(&local_source),
                            );
                            for (layer, before) in l_chunk.iter_mut().zip(b_chunk) {
                                migrate_one_layer(&mut scope, before, layer);
                            }
                        })
                    })
                    .collect();
                if let (Some(l_chunk), Some(b_chunk)) = (first_layers, first_before) {
                    let mut scope = Scope::new(&mut evaluator, &source, open_ref);
                    for (layer, before) in l_chunk.iter_mut().zip(b_chunk) {
                        migrate_one_layer(&mut scope, before, layer);
                    }
                }
                for h in handles {
                    h.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                }
            });
            continue;
        }
        let mut scope = Scope::new(&mut evaluator, &source, open_ref);
        for (layer, before) in layers.iter_mut().zip(source_layers) {
            migrate_one_layer(&mut scope, before, layer);
        }
    }
    true
}

fn migrate_one_layer<'d>(scope: &mut Scope<'_, 'd>, before: &'d Node, layer: &mut Value) {
    let Some(layer) = layer.as_object_mut() else {
        return;
    };
    if let Some(d) = layer.get_mut("d").and_then(Value::as_object_mut) {
        let original = node::member(Some(before), "d");
        let paths = node::array(node::member(original, "paths")).unwrap_or_default();
        let mut modifiers = Vec::new();
        if let Some(dest) = d.get_mut("paths").and_then(Value::as_array_mut) {
            for (path, prior) in dest.iter_mut().zip(paths) {
                let Some(id) = values_id(path).map(str::to_owned) else {
                    continue;
                };
                write_migrated_path(scope, before, prior, path, &format!("g.{id}"));
                let Some(p) = path.get("p") else { continue };
                for (kind, fields) in [
                    (
                        "trim",
                        [
                            ("trimStart", "start", 0.0),
                            ("trimEnd", "end", 100.0),
                            ("trimOffset", "offset", 0.0),
                        ]
                        .as_slice(),
                    ),
                    (
                        "repeater",
                        [
                            ("copies", "copies", 1.0),
                            ("repeatX", "x", 30.0),
                            ("repeatY", "y", 0.0),
                            ("repeatRotation", "rotation", 0.0),
                        ]
                        .as_slice(),
                    ),
                ] {
                    if let Some(mut record) = migrated_animator(p, &id, kind, fields) {
                        if kind == "trim" {
                            record.insert("mode", Value::from("individually"));
                        }
                        modifiers.push(Value::Object(record));
                    }
                }
            }
        }
        if !modifiers.is_empty() && d.get("shapeAnimators").is_none() {
            d.insert("shapeAnimators", Value::Array(modifiers));
        }
    }
    if let Some(dest) = layer.get_mut("masks").and_then(Value::as_array_mut) {
        let original = node::array(node::member(Some(before), "masks")).unwrap_or_default();
        for (mask, prior) in dest.iter_mut().zip(original) {
            let Some(id) = values_id(mask).map(str::to_owned) else {
                continue;
            };
            if let Some(path) = mask.as_object_mut().and_then(|m| m.get_mut("path"))
                && let Some(prior) = node::member(Some(prior), "path")
            {
                write_migrated_path(scope, before, prior, path, &format!("mp.{id}"));
            }
        }
    }
}

fn values_id(value: &Value) -> Option<&str> {
    value.get("id").and_then(Value::as_str)
}

fn write_migrated_path<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d Node,
    original: &'d Node,
    path: &mut Value,
    prefix: &str,
) {
    if let Ok(Some(channel)) = migrate_path(scope, layer, original, prefix)
        && let Some(props) = path
            .as_object_mut()
            .and_then(|p| p.get_mut("p"))
            .and_then(Value::as_object_mut)
    {
        props.insert("path", channel);
    }
}

fn migrated_animator(
    path: &Value,
    id: &str,
    kind: &str,
    fields: &[(&str, &str, f64)],
) -> Option<Map> {
    let mut record = Map::new();
    let mut changed = false;
    for (old, new, default) in fields {
        if let Some(channel) = path.get(old) {
            let value = channel.get("v").unwrap_or(channel);
            changed |= value.as_f64().is_some_and(|v| v != *default)
                || channel
                    .get("kf")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .is_some_and(|keys| !keys.is_empty())
                || channel
                    .get("expr")
                    .and_then(Value::as_str)
                    .is_some_and(|expr| !expr.is_empty());
            record.insert(*new, channel.clone());
        }
    }
    if !changed {
        return None;
    }
    record.insert("id", Value::from(format!("legacy-{id}-{kind}").as_str()));
    record.insert("kind", Value::from(kind));
    record.insert("pathId", Value::from(id));
    record.insert("legacyNative", Value::Bool(true));
    Some(record)
}

/// Expand the animator prefix at a given time, including the delayed input
/// to each repeater copy. A draw keeps its original path index for paint.
struct Stack<'a, 'd> {
    layer: &'d Node,
    raw: &'d [Node],
    nodes: &'a [pm_vector::PathNode],
    initial: &'a pm_vector::PathLayer,
    time: f64,
    fps: f64,
}

impl<'d> Scope<'_, 'd> {
    pub(crate) fn evaluate_vector_stack(
        &mut self,
        layer: &'d Node,
        time: f64,
        paths: &pm_vector::PathLayer,
        nodes: &[pm_vector::PathNode],
    ) -> JsResult<Option<pm_vector::PathLayer>> {
        let content = node::member(Some(layer), "d");
        let raw = node::array(node::member(content, "shapeAnimators")).unwrap_or_default();
        let edited = node::truthy(node::member(content, "shapeStackEdited"));
        if !edited
            && raw
                .iter()
                .all(|step| node::truthy(node::member(Some(step), "legacyNative")))
        {
            return Ok(None);
        }
        let fps = self.comp.expression_fps().to_number();
        let fps = if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            30.0
        };
        let stack = Stack {
            layer,
            raw,
            nodes,
            initial: paths,
            time,
            fps,
        };
        let mut result = paths.clone();
        result.draws = stack.evaluate(self, time, raw.len(), 1024)?;
        result.refresh_bounds();
        Ok(Some(result))
    }
}

impl<'d> Stack<'_, 'd> {
    fn evaluate(
        &self,
        scope: &mut Scope<'_, 'd>,
        time: f64,
        stages: usize,
        capacity: usize,
    ) -> JsResult<Vec<pm_vector::PathDraw>> {
        use pm_vector::{PathLayer, PathNode, animator, canvas::TransformOp, kurbo::PathEl};
        if capacity == 0 {
            return Ok(Vec::new());
        }
        if stages == 0 {
            let outer = node::member(node::member(Some(self.layer), "d"), "paths");
            let stored = node::array(outer).unwrap_or_default();
            let mut nodes = if time == self.time {
                self.nodes.to_vec()
            } else {
                scope
                    .layer_paths(self.layer, time)?
                    .iter()
                    .enumerate()
                    .map(|(i, e)| PathNode {
                        id: e.id.to_js_string().to_string_lossy(),
                        parent: node::string(node::member(stored.get(i), "parent"))
                            .map(JsString::to_string_lossy),
                        values: e.path_values(),
                    })
                    .collect()
            };
            // The stack supersedes the v1 trim/repeater fields once edited.
            for node in &mut nodes {
                node.values.trim_start = 0.0;
                node.values.trim_end = 100.0;
                node.values.trim_offset = 0.0;
                node.values.copies = 1.0;
                node.values.repeat_x = 0.0;
                node.values.repeat_y = 0.0;
                node.values.repeat_rotation = 0.0;
            }
            let resolved =
                PathLayer::new_with_options(&nodes, self.initial.compound, self.initial.fill_rule);
            return Ok(resolved
                .draws
                .into_iter()
                .take(capacity)
                .map(|mut draw| {
                    draw.outline = Some(resolved.traced[draw.path].clone());
                    if let Some(colors) = &nodes[draw.path].values.legacy_colors {
                        let solid = |color: &str| Paint {
                            kind: PaintKind::Solid(color.to_owned()),
                            opacity: 1.0,
                            transform: Affine::IDENTITY,
                            stops: Vec::new(),
                        };
                        draw.fill_paint.get_or_insert_with(|| solid(&colors.fill));
                        draw.stroke_paint
                            .get_or_insert_with(|| solid(&colors.stroke));
                    }
                    draw
                })
                .collect());
        }
        let stored = &self.raw[stages - 1];
        let earlier = stages - 1;
        let Some(animator) = scope.shape_animator(self.layer, stored, time)? else {
            return self.evaluate(scope, time, earlier, capacity);
        };
        let path_id = node::string(node::member(Some(stored), "pathId")).and_then(JsString::as_str);
        let applies = |draw: &pm_vector::PathDraw| {
            path_id.is_none_or(|id| self.nodes.get(draw.path).is_some_and(|p| p.id == id))
        };
        let mut draws = self.evaluate(scope, time, earlier, capacity)?;
        if let Animator::Repeater {
            copies,
            center,
            x,
            y,
            rotation,
            scale,
            fade_start,
            fade_end,
            delay_frames,
        } = animator
        {
            let fade = |copy| {
                (fade_start
                    + (fade_end - fade_start) * f64::from(copy)
                        / f64::from(copies.saturating_sub(1).max(1)))
                    / 100.0
            };
            let apply = |d: &mut pm_vector::PathDraw, copy| {
                d.copy = copy;
                d.transform = animator::repeat_transform(copy, center, x, y, rotation, scale) * d.transform;
                d.ops = [
                    TransformOp::Transform(d.transform.as_coeffs()),
                    TransformOp::Translate(0.0, 0.0),
                    TransformOp::Rotate(0.0),
                ];
                let fade = fade(copy);
                if let Some(fill) = &mut d.fill {
                    *fill *= fade;
                }
                if let Some(stroke) = &mut d.stroke {
                    stroke.alpha *= fade;
                }
            };
            if !draws.iter().any(applies) {
                return Ok(draws);
            }
            let original = (delay_frames == 0.0).then(|| draws.clone());
            for draw in draws.iter_mut().filter(|d| applies(d)) {
                apply(draw, 0);
            }
            for copy in 1..copies {
                let remaining = capacity.saturating_sub(draws.len());
                if remaining == 0 {
                    break;
                }
                let delayed;
                let source = if let Some(original) = &original {
                    original
                } else {
                    delayed = self.evaluate(
                        scope,
                        time - f64::from(copy) * delay_frames / self.fps,
                        earlier,
                        capacity,
                    )?;
                    &delayed
                };
                draws.extend(
                    source
                        .iter()
                        .filter(|d| applies(d))
                        .take(remaining)
                        .cloned()
                        .map(|mut draw| {
                            apply(&mut draw, copy);
                            draw
                        }),
                );
            }
            return Ok(draws);
        }
        let selected: Vec<_> = draws
            .iter_mut()
            .filter(|d| applies(d) && d.transform.determinant().abs() > 1e-10)
            .collect();
        let local: Vec<_> = selected
            .iter()
            .map(|d| d.transform * self.initial.draw_path(d))
            .collect();
        let altered = match animator {
            Animator::Trim {
                start,
                end,
                offset,
                individually,
            } => animator::trim_paths(&local, start, end, offset, individually),
            _ => local
                .iter()
                .map(|path| animator::apply(path, &animator, time))
                .collect(),
        };
        for (draw, altered) in selected.into_iter().zip(altered) {
            if !altered
                .elements()
                .iter()
                .any(|el| matches!(el, PathEl::ClosePath))
            {
                draw.fill = None;
            }
            draw.outline = Some(draw.transform.inverse() * altered);
        }
        Ok(draws)
    }
}

impl<'d> Scope<'_, 'd> {
    pub(crate) fn follow_path_pose(
        &mut self,
        layer: &'d Node,
        time: f64,
    ) -> JsResult<Option<(Point, Option<f64>)>> {
        let Some(binding) = node::member(Some(layer), "followPath") else {
            return Ok(None);
        };
        let layer_addr = crate::scope::address(layer);
        if self.follow_stack.contains(&layer_addr) || self.follow_stack.len() >= 64 {
            return Ok(None);
        }
        self.follow_stack.push(layer_addr);
        let result = self.follow_path_pose_inner(layer, binding, time);
        self.follow_stack.pop();
        result
    }

    fn follow_path_pose_inner(
        &mut self,
        layer: &'d Node,
        binding: &'d Node,
        time: f64,
    ) -> JsResult<Option<(Point, Option<f64>)>> {
        let Some(target) = self.layer_by_id(&node::get(binding, b"layerId")) else {
            return Ok(None);
        };
        if self.follow_stack.contains(&crate::scope::address(target)) {
            return Ok(None);
        }
        let path_id = node::member(Some(binding), "pathId");
        let geometry = self.shared_path_geometry(target, time)?;
        let Some(index) = geometry
            .0
            .iter()
            .position(|path| path_id.is_none() || path.id == node::js_value_opt(path_id))
        else {
            return Ok(None);
        };
        let Some(draw) = geometry.2.draws.iter().find(|d| d.path == index) else {
            return Ok(None);
        };
        let world = Affine::new(self.world_matrix(target, time)?) * draw.transform;
        let path = world * geometry.2.draw_path(draw);
        let progress = number(
            self.evaluated(
                layer,
                node::member(Some(binding), "progress"),
                time,
                "followPath.progress",
            )?,
            0.0,
        );
        let Some((position, tangent)) = pm_vector::edit::point_at(&path, progress / 100.0) else {
            return Ok(None);
        };
        let parent = self.transform_parent_matrix(layer, time, None)?;
        let Some(inverse) = crate::transform::invert(&parent).map(Affine::new) else {
            return Ok(None);
        };
        let orient = self
            .evaluated(
                layer,
                node::member(Some(binding), "orient"),
                time,
                "followPath.orient",
            )?
            .truthy();
        let tangent = (inverse * (position + tangent)) - (inverse * position);
        let angle = orient.then(|| libm::atan2(tangent.y, tangent.x));
        Ok(Some((inverse * position, angle)))
    }
}

/// Shape parameters shared by layer rendering and morph targets.
pub fn shape_content(content: &crate::Content) -> pm_vector::ShapeContent {
    use pm_vector::{ShapeContent, ShapeKind};
    let value = |key: &str| {
        content
            .get(&JsString::from(key))
            .cloned()
            .unwrap_or(JsValue::Undefined)
    };
    let number = |key| value(key).to_number();
    let corner = |key| match value(key) {
        JsValue::Undefined | JsValue::Null => None,
        v => Some(v.to_number()),
    };
    ShapeContent {
        shape: match value("shape") {
            JsValue::String(s) => ShapeKind::from_name(&s.to_string_lossy()),
            _ => ShapeKind::Rect,
        },
        w: number("w"),
        h: number("h"),
        radius: number("radius"),
        independent_corners: value("independentCorners").truthy(),
        corner_radii: [
            corner("radiusTL"),
            corner("radiusTR"),
            corner("radiusBR"),
            corner("radiusBL"),
        ],
        smoothing: number("smoothing"),
        stroke: number("stroke"),
        points: number("points"),
    }
}

impl<'d> Scope<'_, 'd> {
    pub fn parametric_path_geometry(
        &mut self,
        layer: &'d Node,
        time: f64,
    ) -> JsResult<Option<PathGeometry>> {
        Ok(self
            .parametric_path_values(layer, time, true)?
            .and_then(|path| path.geometry))
    }
}

pub fn has_vector_additions(layer: &Node) -> bool {
    if !node::is_str(node::member(Some(layer), "type"), "shape") {
        return false;
    }
    let d = node::member(Some(layer), "d");
    [
        "fillPaint",
        "strokePaint",
        "strokeStyle",
        "fillEnabled",
        "fillRule",
        "shapeAnimators",
    ]
    .iter()
    .any(|key| node::member(d, key).is_some())
}

impl<'d> Scope<'_, 'd> {
    /// A preset's current editable outline, including the resolved fill and stroke.
    pub fn parametric_path_values(
        &mut self,
        layer: &'d Node,
        time: f64,
        centered: bool,
    ) -> JsResult<Option<EvaluatedPath>> {
        if !node::is_str(node::member(Some(layer), "type"), "shape") {
            return Ok(None);
        }
        let content = self.ev.resolve_drawn_content(self.comp, layer, time)?;
        let shape = shape_content(&content);
        let Ok(draw) = pm_vector::shape_geometry(&shape) else {
            return Ok(None);
        };
        let d = node::member(Some(layer), "d");
        let fill_enabled = if let Some(prop) = node::member(d, "fillEnabled") {
            self.evaluated(layer, Some(prop), time, "c.fillEnabled")?
                .truthy()
        } else {
            draw.fill
        };
        let width = draw
            .stroke
            .as_ref()
            .map_or(0.0, |stroke| stroke.style.width);
        let mut style = self.vector_style(layer, None, time, width)?;
        let stroke_color = if let Some(stroke) = draw.stroke {
            style.stroke.get_or_insert(stroke.style);
            match stroke.paint {
                pm_vector::shape::StrokePaint::Color => {
                    content.get(&JsString::from("color")).cloned()
                }
                pm_vector::shape::StrokePaint::StrokeColor => content
                    .get(&JsString::from("strokeColor"))
                    .filter(|v| v.truthy())
                    .cloned(),
            }
        } else {
            None
        };
        let (x, y) = (-shape.w / 2.0, -shape.h / 2.0);
        let (mut path, translation) = if centered {
            let translation = Affine::translate((x, y));
            for paint in [&mut style.fill, &mut style.stroke_paint]
                .into_iter()
                .flatten()
            {
                paint.transform = translation * paint.transform;
            }
            (translation * draw.path, (0.0, 0.0))
        } else {
            (draw.path, (x, y))
        };
        // The raster ellipse returns to its first point without a ClosePath.
        // Its editable outline needs one vertex at the seam with both handles.
        if centered && shape.shape == ShapeKind::Ellipse {
            path.close_path();
        }
        let mut geometry = pm_vector::edit::from_bez_path(&path);
        for (c, contour) in geometry.contours.iter_mut().flatten().enumerate() {
            for (i, point) in contour.points.iter_mut().flatten().enumerate() {
                point.id = Some(JsString::from(format!("preset-{c}-{i}").as_str()));
            }
        }
        let mut values = crate::Content::new();
        for (key, v) in [
            ("x", JsValue::Number(translation.0)),
            ("y", JsValue::Number(translation.1)),
            ("fillEnabled", JsValue::Bool(fill_enabled)),
            (
                "fill",
                content
                    .get(&JsString::from("color"))
                    .cloned()
                    .unwrap_or_else(|| JsValue::from("#fff")),
            ),
            (
                "stroke",
                stroke_color.unwrap_or_else(|| JsValue::from("#fff")),
            ),
            ("strokeWidth", JsValue::Number(width)),
        ] {
            values.insert(JsString::from(key), v);
        }
        Ok(Some(EvaluatedPath {
            id: JsValue::from("shape"),
            values,
            vertices: Vec::new(),
            geometry: Some(geometry),
            style,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_model::json::parse;

    fn project(layers: &str) -> Value {
        let value = parse(&format!(r#"{{"id":"project","compId":"comp","w":200,"h":200,"fps":30,"dur":3,"layers":{layers}}}"#)).unwrap();
        pm_model::canonical::canonical_project(value)
    }

    fn with_scope<R>(project: &Value, f: impl FnOnce(&mut Scope<'_, '_>) -> R) -> R {
        let root = Node::from_value(project.clone(), 1);
        let comp = Comp::in_root(&root, "comp", 1).unwrap();
        let mut evaluator = crate::Evaluator::new();
        let mut scope = Scope::open(&mut evaluator, &comp);
        f(&mut scope)
    }

    fn path(layer: &Node) -> &Node {
        &node::array(node::member(node::member(Some(layer), "d"), "paths")).unwrap()[0]
    }

    use crate::Comp;

    #[test]
    fn migration_snapshots_union_and_keeps_independent_legacy_easing() {
        let mut project = project(
            r#"[{"id":"s","type":"shape","from":0.5,"d":{"paths":[{"id":"p",
            "vertices":[{"id":"first","p":{"x":{"v":0,"kf":[{"t":0,"v":0,"hold":true},{"t":1,"v":10}]},
                "y":{"v":0,"kf":[{"t":0.5,"v":5},{"t":1.5,"v":15}]}}}],
            "p":{"closed":{"v":false},"trimEnd":{"v":50,"kf":[]},"copies":{"v":3,"kf":[]}}
        }]}}]"#,
        );
        let read = |project: &Value, time| {
            with_scope(project, |scope| {
                let layer = &scope.layers()[0];
                scope
                    .editable_path(layer, path(layer), time, "g.p")
                    .unwrap()
            })
        };
        let before: Vec<_> = [0.7, 0.9, 1.3, 1.5, 2.0]
            .map(|t| read(&project, t))
            .to_vec();
        migrate_project(&mut project, None);
        let layer = &project
            .get("comps")
            .unwrap()
            .get("comp")
            .unwrap()
            .get("layers")
            .unwrap()
            .as_array()
            .unwrap()[0];
        let d = layer.get("d").unwrap();
        let raw = d.get("paths").unwrap().as_array().unwrap()[0]
            .get("p")
            .unwrap()
            .get("path")
            .unwrap();
        let keys = raw.get("kf").unwrap().as_array().unwrap();
        let times: Vec<_> = keys
            .iter()
            .map(|k| k.get("t").unwrap().as_f64().unwrap())
            .collect();
        assert_eq!(times, [0.0, 0.5, 1.0, 1.5]);
        assert_eq!(
            d.get("shapeAnimators").unwrap().as_array().unwrap().len(),
            2
        );
        let after: Vec<_> = [0.7, 0.9, 1.3, 1.5, 2.0]
            .map(|t| read(&project, t))
            .to_vec();
        with_scope(&project, |scope| {
            let layer = &scope.layers()[0];
            let property = node::member(node::member(Some(path(layer)), "p"), "path");
            let queried = scope.channel_p(layer, property, 0.9, "g.p.path").unwrap();
            assert_eq!(decode_geometry(&queried), Some(before[1].clone()));
        });
        assert_eq!(before, after);
        let migrated = project.clone();
        migrate_project(&mut project, None);
        assert_eq!(project, migrated);
    }

    #[test]
    fn path_keys_are_one_property_and_use_easing_and_hold() {
        let project = project(
            r#"[{"id":"s","type":"shape","from":0.5,"d":{"paths":[{"id":"p",
            "p":{"path":{"v":{"contours":[]},"kf":[
                {"t":0,"v":{"contours":[{"points":[{"id":"pt","x":0,"y":0}]}]},"eo":[0.333333333333,0]},
                {"t":1,"v":{"contours":[{"points":[{"id":"pt","x":100,"y":80}]}]},"ei":[0.666666666667,0],"hold":true},
                {"t":2,"v":{"contours":[{"points":[{"id":"pt","x":200,"y":160}]}]}}
            ]}}
        }]}}]"#,
        );
        with_scope(&project, |scope| {
            let layer = &scope.layers()[0];
            let read = |scope: &mut Scope<'_, '_>, time| {
                let layer = &scope.layers()[0];
                let geometry = scope
                    .editable_path(layer, path(layer), time, "g.p")
                    .unwrap();
                geometry.contours.unwrap()[0].points.as_ref().unwrap()[0]
                    .x
                    .unwrap()
            };
            assert!((read(scope, 1.0) - 12.5).abs() < 0.001);
            assert_eq!(read(scope, 2.0), 100.0);
            assert_eq!(read(scope, 2.5), 200.0);
            let channels = crate::address::structured_properties(layer).unwrap();
            assert_eq!(channels.len(), 1);
            assert_eq!(channels[0].key.as_str(), Some("g.p.path"));
        });
    }

    #[test]
    fn repeater_samples_the_previous_stack_at_each_copy_time() {
        let project = project(
            r#"[{"id":"s","type":"shape","from":0,"d":{"paths":[{"id":"p",
            "p":{"strokeWidth":{"v":2,"kf":[]},"path":{"v":{"contours":[]},"kf":[
                {"t":0,"v":{"contours":[{"closed":false,"points":[{"id":"a","x":0,"y":0},{"id":"b","x":20,"y":0}]}]}},
                {"t":1,"v":{"contours":[{"closed":false,"points":[{"id":"a","x":0,"y":60},{"id":"b","x":20,"y":60}]}]}}
            ]}}}],"shapeAnimators":[{"id":"r","kind":"repeater","copies":2,"x":30,"fadeEnd":50,"delayFrames":15},
            {"id":"t","kind":"trim","start":0,"end":50,"mode":"individually"}]}}]"#,
        );
        with_scope(&project, |scope| {
            use pm_vector::kurbo::Shape;
            let layer = &scope.layers()[0];
            let scene = scope.shared_path_geometry(layer, 1.0).unwrap();
            let layer = &scene.2;
            assert_eq!(layer.draws.len(), 2);
            let a = &layer.draws[0];
            let b = &layer.draws[1];
            let bound = |d: &pm_vector::PathDraw| (d.transform * layer.draw_path(d)).bounding_box();
            assert!((bound(a).width() - 10.0).abs() < 0.01);
            assert!((bound(b).width() - 10.0).abs() < 0.01);
            assert!((bound(a).y0 - 60.0).abs() < 0.01);
            assert!((bound(b).y0 - 30.0).abs() < 0.01);
            assert_eq!(b.stroke.as_ref().unwrap().alpha, 0.5);
        });
    }

    #[test]
    fn follow_path_sets_anchor_position_and_orientation_in_composition_pixels() {
        let transform = r#""from":0,"p":{"position.x":{"v":0},"position.y":{"v":0},"scale.x":{"v":100},"scale.y":{"v":100},"rotation":{"v":0},"skew":{"v":0},"anchor.x":{"v":0},"anchor.y":{"v":0}}"#;
        let layers = format!(
            r#"[{{"id":"s","type":"shape",{transform},"d":{{"paths":[{{"id":"p","p":{{
            "x":{{"v":25,"kf":[]}},"y":{{"v":30,"kf":[]}},"path":{{"v":{{"contours":[{{"points":[{{"x":0,"y":0}},{{"x":0,"y":100}}]}}]}},"kf":[]}}
        }}}}]}}}},{{"id":"f","type":"solid",{transform},"followPath":{{"layerId":"s","pathId":"p","progress":50,"orient":true}}}}]"#
        );
        let project = project(&layers);
        with_scope(&project, |scope| {
            let layer = &scope.layers()[1];
            let m = scope.world_matrix(layer, 1.0).unwrap();
            assert!(m[0].abs() < 1e-8 && (m[1] - 1.0).abs() < 1e-8);
            assert!(
                (m[4] - 25.0).abs() < 0.01 && (m[5] - 80.0).abs() < 0.01,
                "{m:?}"
            );
        });
    }
}
