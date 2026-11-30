//! Read editable and animated paths from a published document off the UI thread.
use super::{Mirroring, PathAnimation, PathKey, PenPose, Target, Vertex};
use pm_model::{
    Map, Value,
    schema::{Codec, PathGeometry},
};

pub(super) fn path_contours(value: &Value, base: &Target) -> Vec<Target> {
    let Some(contours) = value.get("contours").and_then(Value::as_array) else {
        return vec![];
    };
    contours
        .iter()
        .enumerate()
        .filter_map(|(contour, node)| {
            let vertices = node
                .get("points")?
                .as_array()?
                .iter()
                .enumerate()
                .map(|(index, point)| {
                    let number = |key| point.get(key).and_then(Value::as_f64).unwrap_or_default();
                    let id = point.get("id").and_then(Value::as_str);
                    Vertex {
                        id: id.map_or_else(|| format!("morph.{contour}.{index}"), str::to_owned),
                        x: number("x"),
                        y: number("y"),
                        in_x: number("inX"),
                        in_y: number("inY"),
                        out_x: number("outX"),
                        out_y: number("outY"),
                        mirroring: Mirroring::from_value(point),
                        generated: id.is_none(),
                    }
                })
                .collect();
            Some(Target {
                contour,
                closed: node.get("closed") == Some(&Value::Bool(true)),
                vertices,
                ..base.clone()
            })
        })
        .collect()
}

fn mul(a: &[f64; 6], b: &[f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}
fn rotate_scale(rotation: f64, sx: f64, sy: f64, x: f64, y: f64) -> [f64; 6] {
    let (s, c) = rotation.to_radians().sin_cos();
    [c * sx, s * sx, -s * sy, c * sy, x, y]
}
fn static_value(node: Option<&Value>, key: &str) -> Option<Value> {
    let v = node?.get("p")?.get(key)?;
    Some(v.get("v").cloned().unwrap_or_else(|| v.clone()))
}
/// The selected layer's paths at `time`, evaluated (keyframes included).
pub(super) fn read_pen(p: &pm_kernel::Published, time: f64) -> Option<PenPose> {
    let id = p
        .selection
        .primary()
        .or_else(|| {
            p.selection
                .key_layers()
                .first()
                .map(|(layer, _)| layer.as_str())
        })?
        .to_owned();
    let root = p.snapshot.root()?;
    let info = pm_kernel::model::list_layers(root, None)
        .into_iter()
        .find(|l| l.id == id)?;
    read_layer_from(p, time, info, false)
}

/// The normal composition targets plus the anchors of other shape layers.
pub(super) fn snap_points(p: &pm_kernel::Published, time: f64) -> Vec<[f64; 2]> {
    let selected = p.selection.layers();
    let mut points = super::super::snap::points(p, selected, time).unwrap_or_default();
    let Some(root) = p.snapshot.root() else {
        return points;
    };
    for info in pm_kernel::model::list_layers(root, None)
        .into_iter()
        .filter(|layer| {
            layer.kind == "shape"
                && layer.visible
                && !selected.contains(&layer.id)
                && layer.in_time <= time
                && time <= layer.out_time
        })
        .take(128)
    {
        if let Some(pose) = read_layer_from(p, time, info, true) {
            points.extend(pose.targets.iter().flat_map(|target| {
                target
                    .vertices
                    .iter()
                    .map(|vertex| crate::gizmo::transform(&target.matrix, vertex.at()))
            }));
            if points.len() >= 4096 {
                break;
            }
        }
    }
    points
}

fn read_layer_from(
    p: &pm_kernel::Published,
    time: f64,
    info: pm_kernel::model::LayerInfo,
    for_snap: bool,
) -> Option<PenPose> {
    let id = info.id;
    let root = p.snapshot.root()?;
    if info.effectively_locked && !for_snap {
        return Some(PenPose {
            layer: id,
            kind: info.kind,
            name: info.name,
            preset: false,
            locked: true,
            world: [1., 0., 0., 1., 0., 0.],
            targets: vec![],
            animation: vec![],
        });
    }
    let layer =
        pm_kernel::model::layer_at(root, &pm_kernel::model::find_layer(root, &id)?)?.to_value();
    let layer = &layer;
    let loc = pm_kernel::model::find_layer(root, &id)?;
    let preset = info.kind == "shape"
        && layer
            .get("d")
            .and_then(|d| d.get("paths"))
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty);
    // Off main, through the project's font-fed mirror.
    let (world, targets, animation) = crate::text_host::query(p, |q| {
        let world = q.world_matrix(None, &id, time)?;
        // Static channels read as stored; animated ones through `evP`, which
        // evaluates a structured channel (`g.…`, `mp.…`) with its keys.
        let mut evaluate = |prop: &Value, key: &str| {
            let animated = prop.get("legacyShape").is_some_and(Value::is_truthy)
                || prop
                    .get("kf")
                    .and_then(Value::as_array)
                    .is_some_and(|k| !k.is_empty())
                || prop
                    .get("expr")
                    .and_then(Value::as_str)
                    .is_some_and(|e| !e.is_empty());
            let stored = prop.get("v").cloned().or_else(|| Some(prop.clone()));
            if !animated {
                return stored;
            }
            let mut request = Map::new();
            request.insert("op", Value::from("evP"));
            request.insert("layer", Value::Number(loc.index as f64));
            request.insert("t", Value::Number(time));
            request.insert("comp", Value::from(loc.comp_id.clone().unwrap_or_default()));
            request.insert("key", Value::from(key));
            request.insert("prop", prop.clone());
            q.query(&Value::Object(request))
                .ok()
                .filter(|v| *v != Value::Null)
                .or(stored)
        };
        let mut number = |node: Option<&Value>, key: &str, fallback: f64| {
            let short = key.rsplit('.').next().unwrap_or(key);
            node.and_then(|n| n.get("p")?.get(short))
                .and_then(|prop| evaluate(prop, key))
                .and_then(|v| v.as_f64())
                .unwrap_or(fallback)
        };
        let list = |node: Option<&Value>, key: &str| -> Vec<Value> {
            node.and_then(|n| n.get(key))
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        };
        let text = |node: &Value, key: &str| {
            node.get(key)
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        let paths = list(layer.get("d"), "paths");
        let mut targets = vec![];
        let path_target =
            |path: &Value,
             prefix: String,
             base: [f64; 6],
             number: &mut dyn FnMut(Option<&Value>, &str, f64) -> f64| {
                let vertices = list(Some(path), "vertices")
                    .iter()
                    .map(|v| {
                        let vid = text(v, "id");
                        let key =
                            |k: &str, number: &mut dyn FnMut(Option<&Value>, &str, f64) -> f64| {
                                number(Some(v), &format!("{prefix}.v.{vid}.{k}"), 0.)
                            };
                        Vertex {
                            x: key("x", number),
                            y: key("y", number),
                            in_x: key("inX", number),
                            in_y: key("inY", number),
                            out_x: key("outX", number),
                            out_y: key("outY", number),
                            id: vid,
                            mirroring: Mirroring::from_value(v),
                            generated: false,
                        }
                    })
                    .collect();
                let local = rotate_scale(
                    number(Some(path), &format!("{prefix}.rotation"), 0.),
                    number(Some(path), &format!("{prefix}.scaleX"), 100.) / 100.,
                    number(Some(path), &format!("{prefix}.scaleY"), 100.) / 100.,
                    number(Some(path), &format!("{prefix}.x"), 0.),
                    number(Some(path), &format!("{prefix}.y"), 0.),
                );
                let closed = static_value(Some(path), "closed") == Some(Value::Bool(true));
                Target {
                    prefix: prefix.clone(),
                    path: text(path, "id"),
                    matrix: mul(&base, &local),
                    closed,
                    vertices,
                    contour: 0,
                }
            };
        // Group transforms nest through `parent`.
        let group = |start: &Value, number: &mut dyn FnMut(Option<&Value>, &str, f64) -> f64| {
            let mut m = [1., 0., 0., 1., 0., 0.];
            let mut at = paths
                .iter()
                .find(|c| text(c, "id") == text(start, "parent"))
                .cloned();
            let mut seen = 0;
            while let Some(parent) = at.filter(|_| seen < 32) {
                let prefix = format!("g.{}", text(&parent, "id"));
                let local = rotate_scale(
                    number(Some(&parent), &format!("{prefix}.rotation"), 0.),
                    number(Some(&parent), &format!("{prefix}.scaleX"), 100.) / 100.,
                    number(Some(&parent), &format!("{prefix}.scaleY"), 100.) / 100.,
                    number(Some(&parent), &format!("{prefix}.x"), 0.),
                    number(Some(&parent), &format!("{prefix}.y"), 0.),
                );
                m = mul(&local, &m);
                at = paths
                    .iter()
                    .find(|c| text(c, "id") == text(&parent, "parent"))
                    .cloned();
                seen += 1;
            }
            m
        };
        let mut sources = vec![];
        for path in &paths {
            if path.get("vertices").is_none() && path.get("p").and_then(|p| p.get("path")).is_none()
            {
                continue;
            }
            let base = mul(&world, &group(path, &mut number));
            let prefix = format!("g.{}", text(path, "id"));
            sources.push((path_target(path, prefix, base, &mut number), path.clone()));
        }
        for mask in list(Some(layer), "masks") {
            let Some(path) = mask.get("path") else {
                continue;
            };
            let mid = text(&mask, "id");
            let key = |k: &str| format!("m.{mid}.{k}");
            let base = mul(
                &world,
                &rotate_scale(
                    number(Some(&mask), &key("rotation"), 0.),
                    1.,
                    1.,
                    number(Some(&mask), &key("x"), 0.),
                    number(Some(&mask), &key("y"), 0.),
                ),
            );
            let target = path_target(path, format!("mp.{mid}"), base, &mut number);
            sources.push((target, path.clone()));
        }
        let mut animation = vec![];
        for (target, node) in sources {
            let Some(prop) = node.get("p").and_then(|p| p.get("path")) else {
                targets.push(target);
                continue;
            };
            let mut keys: Vec<_> = prop
                .get("kf")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|key| {
                    if for_snap {
                        return None;
                    }
                    Some(PathKey {
                        id: key.get("i")?.as_str()?.to_owned(),
                        time: key.get("t")?.as_f64()? + info.in_time,
                        contours: path_contours(key.get("v")?, &target),
                        geometry: PathGeometry::decode(key.get("v")?.clone()).ok()?,
                        morph: key.get("morph").cloned(),
                    })
                })
                .collect();
            keys.sort_by(|a, b| a.time.total_cmp(&b.time));
            if !keys.is_empty() {
                animation.push(PathAnimation {
                    path: target.path.clone(),
                    keys,
                });
            }
            let channel = format!("{}.path", target.prefix);
            if let Some(value) = evaluate(prop, &channel) {
                targets.extend(path_contours(&value, &target));
            }
        }
        Ok((world, targets, animation))
    })
    .ok()?;
    Some(PenPose {
        layer: id,
        kind: info.kind,
        name: info.name,
        preset,
        locked: false,
        world,
        targets,
        animation,
    })
}
