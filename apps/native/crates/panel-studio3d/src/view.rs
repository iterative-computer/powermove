//! Projections and typed commands for Opus 3d-studio.md. No renderer/UI fallback.
use crate::{Result, fields, invalid};
use pm_kernel::{Command, Published, QueryMirror, Scene3dCommand};
use pm_scene3d::{
    from_model,
    navigation::{Vec3, sub},
    schema::{self, Role},
    to_model,
};
use serde_json::{Value, json};
pub(crate) fn node_str(node: &pm_model::Node) -> Option<&str> {
    pm_eval::node::string(Some(node))?.as_str()
}
pub(crate) fn node_bool(node: &pm_model::Node) -> Option<bool> {
    match node.kind() {
        pm_model::NodeKind::Bool(value) => Some(*value),
        _ => None,
    }
}
pub(crate) fn composition(p: &Published) -> Result<&pm_model::Node> {
    let root = p.snapshot.root().ok_or_else(|| invalid("No project"))?;
    pm_kernel::model::comp_node(root, p.snapshot.open_comp().as_deref())
        .ok_or_else(|| invalid("No composition"))
}

pub(crate) fn layer_by_id<'a>(
    comp: &'a pm_model::Node,
    id: &str,
) -> Option<(usize, &'a pm_model::Node)> {
    pm_kernel::model::layers_of(comp)
        .enumerate()
        .find(|(_, layer)| layer.get("id").and_then(node_str) == Some(id))
}

pub(crate) fn layer_json(layer: &pm_model::Node) -> Result<Value> {
    let mut fields = pm_scene3d::node_fields(
        layer,
        &["id", "type", "name", "from", "lock", "p", "locked_intent"],
    );
    if let Some(d) = layer.get("d") {
        fields.insert(
            "d",
            pm_model::Value::Object(pm_scene3d::node_fields(d, &["definition", "data"])),
        );
    }
    Ok(from_model(&pm_model::Value::Object(fields))?)
}

fn selected(p: &Published) -> Result<Value> {
    let [id] = p.selection.layers() else {
        return Err(invalid("Choose one 3D layer"));
    };
    let (_, layer) =
        layer_by_id(composition(p)?, id).ok_or_else(|| invalid("Layer disappeared"))?;
    layer_json(layer)
}
fn first_camera(comp: &pm_model::Node) -> Option<&pm_model::Node> {
    pm_kernel::model::layers_of(comp).find(|layer| {
        pm_scene3d::layer_role(layer) == Some(Role::Camera)
            && layer.get("on").and_then(node_bool) != Some(false)
    })
}

pub(crate) fn orthographic(p: &Published) -> Result<bool> {
    Ok(first_camera(composition(p)?)
        .and_then(|l| l.get("d")?.get("data")?.get("camera")?.get("projection"))
        .and_then(node_str)
        == Some("orthographic"))
}
pub(crate) fn allow_transform(p: &Published, action: &str) -> Result<()> {
    let comp = composition(p)?;
    for id in p.selection.layers() {
        let (_, l) = layer_by_id(comp, id).ok_or_else(|| invalid("Layer disappeared"))?;
        let locked = l.get("lock").and_then(node_bool) == Some(true);
        if l.get("type").and_then(node_str) == Some("null")
            && l.get("threeD").and_then(node_bool) == Some(true)
        {
            if locked {
                return Err(invalid("Layer is locked"));
            }
            continue;
        }
        let role =
            pm_scene3d::layer_role(l).ok_or_else(|| invalid("Not available for this layer."))?;
        let kind = l
            .get("d")
            .and_then(|d| d.get("data")?.get("light")?.get("type"))
            .and_then(node_str);
        if locked
            || (role == Role::Camera && action == "scale")
            || (role == Role::Light
                && ((kind == Some("sun") && action == "scale")
                    || (kind == Some("point") && action != "move")))
        {
            return Err(invalid(if locked {
                "Layer is locked"
            } else {
                "Not available for this layer."
            }));
        }
    }
    Ok(())
}
pub(crate) fn inspector(
    p: &Published,
    fps: f64,
    index: usize,
    l: &Value,
    time: f64,
    mirror: &mut QueryMirror,
) -> Result<Value> {
    let role = schema::role(l).ok_or_else(|| invalid("Choose a 3D layer"))?;
    let data = &l["d"]["data"];
    let mut rows = fields::catalog(role.key(), data);
    for f in &mut rows {
        let c = fields::channel(data, f.channel.as_deref().unwrap());
        f.value=from_model(&mirror.queries().query(&to_model(&json!({"op":"evP","comp":p.snapshot.open_comp(),"open":p.snapshot.open_comp(),"layer":index,"t":time,"key":f.channel,"prop":c}))).map_err(|e|invalid(e.to_string()))?)?;
        f.animated = c["kf"].as_array().is_some_and(|k| !k.is_empty());
        let local = ((time - l["from"].as_f64().unwrap_or(0.)) * fps).round() / fps;
        let half = 0.5 / fps;
        f.keyed = c["kf"].as_array().is_some_and(|k| {
            k.iter()
                .any(|k| k["t"].as_f64().is_some_and(|t| (t - local).abs() < half))
        });
    }
    Ok(
        json!({"id":l["id"],"role":role.key(),"name":l["name"],"locked":l["lock"]==true,"data":data,"fields":rows,
        "screens":screen_options(p,l["id"].as_str().unwrap_or(""))?,"source":data["object"]["source"]}),
    )
}
pub fn add_menu() -> Value {
    json!([
    {"id":"box","label":"Cube"},{"id":"sphere","label":"Sphere"},{"id":"plane","label":"Plane"},{"id":"cylinder","label":"Cylinder"},{"id":"cone","label":"Cone"},{"id":"torus","label":"Torus"},{"id":"capsule","label":"Capsule"},{"id":"icosahedron","label":"Icosphere"},
    {"id":"import","label":"Import 3D Model…"},{"id":"area","label":"Softbox"},{"id":"spot","label":"Spotlight"},{"id":"point","label":"Bulb"},{"id":"sun","label":"Sun"},{"id":"camera","label":"Camera"},{"id":"null","label":"3D Null"}])
}
pub fn shots() -> Value {
    json!([
    {"id":"turntable","label":"Turntable","detail":"The selected model or group turns 360°."},
    {"id":"push_in","label":"Push-In","detail":"The camera moves 30 % closer."},
    {"id":"orbit","label":"Orbit Reveal","detail":"The camera orbits 90° around its aim."},
    {"id":"hero_tilt","label":"Hero Tilt","detail":"The camera rises into a low hero angle."},
    {"id":"rack_focus","label":"Rack Focus","detail":"Focus moves from near to far."}])
}
/// A composition can contain a layer through nested composition layers or
/// through another model's screen. Refuse cycles before a typed kernel edit.
fn contains(
    comp: &str,
    target: &str,
    comps: &pm_model::Node,
    seen: &mut std::collections::HashSet<String>,
) -> bool {
    if !seen.insert(comp.into()) {
        return false;
    }
    comps.get(comp).is_some_and(|comp| {
        pm_kernel::model::layers_of(comp).any(|l| {
            l.get("id").and_then(node_str) == Some(target)
                || [
                    l.get("comp"),
                    l.get("compId"),
                    l.get("d")
                        .and_then(|d| d.get("data")?.get("object")?.get("material")?.get("screen")),
                ]
                .into_iter()
                .flatten()
                .filter_map(node_str)
                .any(|c| contains(c, target, comps, seen))
        })
    })
}
pub(crate) fn screen_options(p: &Published, target: &str) -> Result<Vec<Value>> {
    let root = p.snapshot.root().ok_or_else(|| invalid("No project"))?;
    let comps = root
        .get("comps")
        .ok_or_else(|| invalid("No compositions"))?;
    let mut out = vec![json!({"v":null,"label":"None","disabled":false})];
    let open = p.snapshot.open_comp();
    for (id, comp) in named_compositions(comps) {
        let disabled =
            open.as_deref() == Some(id) || contains(id, target, comps, &mut Default::default());
        let name = comp.get("name").and_then(node_str).unwrap_or("");
        out.push(json!({"v":id,"label":name,"disabled":disabled,"detail":if disabled {Some("A composition can’t play inside itself.")}else{None}}));
    }
    Ok(out)
}

pub(crate) fn named_compositions(comps: &pm_model::Node) -> Vec<(&str, &pm_model::Node)> {
    let pm_model::NodeKind::Object(comps) = comps.kind() else {
        return vec![];
    };
    let mut entries: Vec<_> = comps
        .iter()
        .filter_map(|(id, comp)| Some((id.as_str()?, comp)))
        .collect();
    entries.sort_unstable_by_key(|(id, _)| *id);
    entries
}
/// The camera's channels at `time`, in its parent's space: position and
/// rotation (x, y, z) from the layer, its point of interest from its data.
fn camera_channels(p: &Published, time: f64, l: &Value) -> Result<(Vec3, Vec3, Vec3)> {
    let comp = composition(p)?;
    let id = l["id"].as_str().unwrap_or_default();
    let (index, _) =
        layer_by_id(comp, id).ok_or_else(|| invalid("Camera not in the composition"))?;
    let open = p.snapshot.open_comp();
    let mut mirror = QueryMirror::new(p);
    let mut layer = |key: &str| -> Result<f64> {
        mirror
            .queries()
            .evaluate(None, id, key, time)
            .ok()
            .and_then(|v| from_model(&v).ok())
            .and_then(|v| v.as_f64())
            .ok_or_else(|| invalid("Unreadable camera channel"))
    };
    let position = [
        layer("position.x")?,
        layer("position.y")?,
        layer("position.z")?,
    ];
    let rotation = [
        layer("rotation.x")?,
        layer("rotation.y")?,
        layer("rotation")?,
    ];
    let mut mirror = QueryMirror::new(p);
    let mut data = |key: &str| -> Result<f64> {
        let q = json!({"op":"evP","comp":open,"open":open,"layer":index,"t":time,
            "key":format!("camera.{key}"),"prop":l["d"]["data"]["camera"]["p"][key]});
        mirror
            .queries()
            .query(&to_model(&q))
            .ok()
            .and_then(|v| from_model(&v).ok())
            .and_then(|v| v.as_f64())
            .ok_or_else(|| invalid("Unreadable point of interest"))
    };
    let target = [data("targetX")?, data("targetY")?, data("targetZ")?];
    Ok((position, rotation, target))
}
/// The camera's view direction for rotation (x, y) in degrees: −Z turned by
/// Rx then Ry, the order the evaluator composes them (Rz rolls only).
pub(crate) fn camera_forward(rotation: Vec3) -> Vec3 {
    let (a, b) = (rotation[0].to_radians(), rotation[1].to_radians());
    [-a.cos() * b.sin(), a.sin(), -a.cos() * b.cos()]
}
/// The rotation (x, y, 0) whose view direction is `forward`.
pub(crate) fn camera_rotation(forward: Vec3) -> Vec3 {
    let l = (forward[0].powi(2) + forward[1].powi(2) + forward[2].powi(2)).sqrt();
    let f = forward.map(|v| v / l.max(1e-12));
    [
        f[1].clamp(-1., 1.).asin().to_degrees(),
        (-f[0]).atan2(-f[2]).to_degrees(),
        0.,
    ]
}
fn focus_scene(
    p: &Published,
    time: f64,
    camera: &str,
) -> Result<pm_scene3d::service::ResolvedScene> {
    pm_kernel::commands::scene3d::resolve_scene_with_camera(
        &p.snapshot,
        p.snapshot.open_comp().as_deref(),
        time,
        Some(camera),
    )
    .map_err(|e| invalid(e.to_string()))
}

/// Options and active selection for the camera's `Focus On` picker:
/// Point of Interest (Auto), each 3D model layer in the composition, and
/// Custom Distance when `focusDistance` doesn't match any listed model.
pub fn dof_focus_options(
    p: &Published,
    camera_layer: &str,
    time: f64,
    focus_distance: f64,
) -> Result<(String, Vec<Value>)> {
    let comp = composition(p)?;
    let resolved = focus_scene(p, time, camera_layer)?;
    let mut options = vec![json!({
        "v": "target",
        "label": "Point of Interest (Auto)",
        "detail": "Keeps focus locked to the camera's point of interest."
    })];
    let mut matched: Option<String> = None;
    for l in pm_kernel::model::layers_of(comp) {
        if pm_scene3d::layer_role(l) != Some(Role::Object) || environment_node(l).is_some() {
            continue;
        }
        let Some(id) = l.get("id").and_then(node_str) else {
            continue;
        };
        let name = l.get("name").and_then(node_str).unwrap_or("3D Object");
        let v = format!("layer:{id}");
        let Some(depth) = resolved.model_focus_depth(id) else {
            continue;
        };
        if focus_distance > 0.
            && matched.is_none()
            && (depth - focus_distance).abs() <= (focus_distance * 0.02).max(0.02)
        {
            matched = Some(v.clone());
        }
        options.push(json!({"v": v, "label": name}));
    }
    let current = if focus_distance <= 0. {
        "target".to_owned()
    } else if let Some(m) = matched {
        m
    } else {
        options.push(json!({"v": "manual", "label": "Custom Distance", "disabled": true}));
        "manual".to_owned()
    };
    Ok((current, options))
}
/// Switches a camera between aiming at its point of interest (two-node) and
/// Auto-Orient Off (one-node), keeping the view exactly where it is: Off
/// writes the rotation that looks where the point of interest was; back on
/// puts the point of interest straight ahead at the same distance and clears
/// the rotation. Channels are set at `time`, as any Properties edit.
fn auto_orient(p: &Published, time: f64, l: &Value, id: &str, off: bool) -> Result<Vec<Command>> {
    let was_off = l["d"]["data"]["camera"]["autoOrient"] == "off";
    let mut commands = vec![];
    if off != was_off {
        let (position, rotation, target) = camera_channels(p, time, l)?;
        let d = (0..3)
            .map(|i| (target[i] - position[i]).powi(2))
            .sum::<f64>()
            .sqrt();
        let set = |path: &str, v: f64| -> Command {
            let mut set = pm_kernel::commands::properties::SetProperty::new(
                id,
                path,
                to_model(&json!(v)),
                time,
            );
            // A deliberate overwrite (as a gizmo drag is): the conversion
            // replaces values the person set by hand.
            set.preserve_hand_edits = false;
            set.mark_intent = true;
            pm_kernel::PropertyCommand::Set(set).into()
        };
        if off {
            let r = camera_rotation(sub(target, position));
            for (path, v) in [
                ("rotation.x", r[0]),
                ("rotation.y", r[1]),
                ("rotation", rotation[2]),
            ] {
                commands.push(set(path, v));
            }
        } else {
            let f = camera_forward(rotation);
            let d = if d > 1e-6 { d } else { 10. };
            for (i, key) in ["targetX", "targetY", "targetZ"].iter().enumerate() {
                commands.push(set(&format!("camera.{key}"), position[i] + f[i] * d));
            }
            for path in ["rotation.x", "rotation.y"] {
                commands.push(set(path, 0.));
            }
        }
    }
    commands.push(scene(
        p,
        time,
        json!({"operation":"set_camera","target":id,"patch":{"autoOrient":if off {"off"} else {"target"}}}),
    ));
    Ok(commands)
}

/// Recover the layer's Rz · Ry · Rx from the preview's complete frame. Using
/// only the direction assumes Z is zero, which flips cameras authored with a
/// half turn on Z. Keep the equivalent Euler angles nearest the existing keys.
fn shot_rotation(
    pose: pm_scene3d::navigation::Pose,
    parent_vec: impl Fn(Vec3) -> Vec3,
    orientation: Vec3,
    current: Vec3,
) -> Result<Vec3> {
    use pm_eval::space3d::{multiply, rotation};
    use pm_scene3d::navigation::{cross, length, mul, normalize};

    let (forward, _, up) = crate::viewport::basis(pose);
    let z = normalize(parent_vec(mul(forward, -1.)));
    let x = normalize(cross(parent_vec(up), z));
    if length(x) < 1e-9 {
        return Err(invalid("The camera has no view direction"));
    }
    let y = cross(z, x);
    let mut m = [
        x[0], x[1], x[2], 0., y[0], y[1], y[2], 0., z[0], z[1], z[2], 0., 0., 0., 0., 1.,
    ];
    // The evaluator applies orientation after rotation. Undo it in reverse
    // order here so navigating never overwrites the orientation channels.
    for (axis, angle) in orientation.into_iter().enumerate() {
        if angle != 0. {
            m = multiply(&m, &rotation(axis, -angle));
        }
    }
    let cy = m[0].hypot(m[1]);
    let ry = (-m[2]).atan2(cy).to_degrees();
    let (rx, rz) = if cy > 1e-9 {
        (
            m[6].atan2(m[10]).to_degrees(),
            m[1].atan2(m[0]).to_degrees(),
        )
    } else {
        // At ±90° yaw only Z ∓ X is determined. Keep X continuous.
        (
            current[0],
            (-m[4]).atan2(m[5]).to_degrees() + ry.signum() * current[0],
        )
    };
    let nearest = |angles: Vec3| -> Vec3 {
        std::array::from_fn(|i| angles[i] + 360. * ((current[i] - angles[i]) / 360.).round())
    };
    let a = nearest([rx, ry, rz]);
    let b = nearest([rx + 180., 180. - ry, rz + 180.]);
    Ok(if length(sub(a, current)) <= length(sub(b, current)) {
        a
    } else {
        b
    })
}

/// The commands that store a flight (Fly navigation through the shot camera)
/// on the active camera, as one Undo: the camera lands on `to` directly in
/// its parent's space (never drifting from a stale `from` pose or non-zero
/// `rotation.x`/`rotation.y` under two-node Auto-Orient), keeping its roll.
pub fn fly_camera(
    p: &Published,
    time: f64,
    _from: pm_scene3d::navigation::Pose,
    to: pm_scene3d::navigation::Pose,
) -> Result<(String, Vec<Command>)> {
    const IDENTITY: [f64; 16] = [
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ];
    let comp = composition(p)?;
    let resolved = pm_kernel::commands::scene3d::resolve_scene(
        &p.snapshot,
        p.snapshot.open_comp().as_deref(),
        time,
    )
    .ok();
    let l = resolved
        .as_ref()
        .and_then(|r| r.camera_id.as_deref())
        .and_then(|id| layer_by_id(comp, id).map(|(_, layer)| layer))
        .or_else(|| first_camera(comp))
        .ok_or_else(|| invalid("This composition has no camera"))?;
    let l = layer_json(l)?;
    if l["lock"] == true {
        return Err(invalid("The camera is locked"));
    }
    let id = l["id"]
        .as_str()
        .ok_or_else(|| invalid("Missing camera ID"))?;
    let (position, current, _target) = camera_channels(p, time, &l)?;
    let parent = resolved
        .as_ref()
        .and_then(|r| r.parent_worlds.get(id).copied())
        .unwrap_or(IDENTITY);
    let inv_parent = pm_scene3d::geometry::inverse(parent).unwrap_or(IDENTITY);
    let parent_vec = |w: Vec3| -> Vec3 {
        let a = pm_scene3d::render::gltf::math::apply(&inv_parent, w);
        let o = pm_scene3d::render::gltf::math::apply(&inv_parent, [0.; 3]);
        sub(a, o)
    };
    let current_world_pos = resolved
        .as_ref()
        .filter(|r| r.camera_id.as_deref() == Some(id))
        .and_then(|r| r.camera_position);
    let new_pos = match current_world_pos {
        Some(cur) => {
            let delta = parent_vec(sub(to.position, cur));
            [
                position[0] + delta[0],
                position[1] + delta[1],
                position[2] + delta[2],
            ]
        }
        None => pm_scene3d::render::gltf::math::apply(&inv_parent, to.position),
    };
    let set = |path: &str, v: f64| -> Command {
        let mut set =
            pm_kernel::commands::properties::SetProperty::new(id, path, to_model(&json!(v)), time);
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        pm_kernel::PropertyCommand::Set(set).into()
    };
    let mut commands = vec![];
    for (i, path) in ["position.x", "position.y", "position.z"]
        .iter()
        .enumerate()
    {
        commands.push(set(path, new_pos[i]));
    }
    let mut mirror = QueryMirror::new(p);
    let orientation = ["orientation.x", "orientation.y", "orientation.z"].map(|key| {
        mirror
            .queries()
            .evaluate(None, id, key, time)
            .ok()
            .and_then(|v| from_model(&v).ok())
            .and_then(|v| v.as_f64())
            .unwrap_or(0.)
    });
    let angles = shot_rotation(to, parent_vec, orientation, current)?;
    for (i, key) in ["rotation.x", "rotation.y", "rotation"].iter().enumerate() {
        // Panning and dollying should not add rotation keyframes.
        if (angles[i] - current[i]).abs() > 1e-7 {
            commands.push(set(key, angles[i]));
        }
    }
    if l["d"]["data"]["camera"]["autoOrient"] != "off" {
        commands.push(scene(
            p,
            time,
            json!({"operation":"set_camera","target":id,"patch":{"autoOrient":"off"}}),
        ));
    }
    Ok(("Fly Camera".into(), commands))
}
fn scene(p: &Published, time: f64, args: Value) -> Command {
    Scene3dCommand::Apply {
        comp: p.snapshot.open_comp(),
        args: to_model(&args),
        selection: p.selection.layers().to_vec(),
        time,
        autokey: false,
    }
    .into()
}
fn shot_command(p: &Published, time: f64, shot: Value) -> Result<Command> {
    let mut args = json!({"operation":"shot","shot":shot});
    if shot == "rack_focus"
        && let Some(subject) = p.selection.layers().first()
        && let Some((_, model)) = layer_by_id(composition(p)?, subject)
        && pm_scene3d::layer_role(model) == Some(Role::Object)
        && environment_node(model).is_none()
    {
        // Keep the starting camera even if a cut lands on the last key.
        let current = pm_kernel::commands::scene3d::resolve_scene(
            &p.snapshot,
            p.snapshot.open_comp().as_deref(),
            time,
        )
        .map_err(|e| invalid(e.to_string()))?;
        let id = current
            .camera_id
            .as_deref()
            .ok_or_else(|| invalid("Choose a time with an active camera"))?;
        let end = time + pm_scene3d::service::DEFAULT_SHOT_DURATION;
        let arrival = focus_scene(p, end, id)?;
        let depth = if arrival.model_worlds.contains_key(subject) {
            arrival.model_focus_depth(subject)
        } else {
            current.model_focus_depth(subject)
        };
        args["to"] = json!(depth.ok_or_else(|| invalid("Choose a model in front of the camera"))?);
    }
    Ok(scene(p, time, args))
}

pub fn active_part(selection: &pm_kernel::Selection) -> Option<(&str, &str)> {
    let [layer] = selection.layers() else {
        return None;
    };
    let (key, owner) = selection.channel()?.strip_prefix("studioPart:")?.split_once(':')?;
    (owner == layer && pm_scene3d::part_material::valid_part_key(key))
        .then_some((layer.as_str(), key))
}

pub fn part_commands(
    p: &Published,
    time: f64,
    layer: &str,
    key: &str,
    name: &str,
    values: &Value,
) -> Result<Vec<Command>> {
    let (_, record) =
        layer_by_id(composition(p)?, layer).ok_or_else(|| invalid("Model disappeared"))?;
    part_edits(&layer_json(record)?, time, layer, key, name, values)
}

fn part_edits(
    record: &Value,
    time: f64,
    layer: &str,
    key: &str,
    name: &str,
    values: &Value,
) -> Result<Vec<Command>> {
    pm_scene3d::part_material::editable_part(record, key)?;
    // A replacement step rolls back the previous step, including any channels
    // installed by it. Each step must work from the start of the gesture.
    let mut out = vec![Scene3dCommand::EnsurePart {
        layer_id: layer.into(),
        key: key.into(),
        name: name.into(),
    }.into()];
    for (field, value) in values
        .as_object()
        .ok_or_else(|| invalid("Invalid part transform"))?
    {
        let validated = schema::validate_channel("part", field, value.clone())?;
        let mut set = pm_kernel::commands::properties::SetProperty::new(
            layer,
            format!("pt.{key}.{field}"),
            to_model(&validated["v"]),
            time,
        );
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        out.push(pm_kernel::PropertyCommand::Set(set).into());
    }
    Ok(out)
}

pub fn part_control(
    p: &Published,
    time: f64,
    key: &str,
    field: &str,
    name: &str,
    arg: Value,
) -> Result<(String, Vec<Command>)> {
    part_control_in(&selected(p)?, time, key, field, name, arg)
}

/// [`part_control`] on `layer`, selected or not.
pub fn layer_part_control(
    p: &Published,
    layer: &str,
    time: f64,
    key: &str,
    field: &str,
    name: &str,
    arg: Value,
) -> Result<(String, Vec<Command>)> {
    let (_, record) =
        layer_by_id(composition(p)?, layer).ok_or_else(|| invalid("Model disappeared"))?;
    part_control_in(&layer_json(record)?, time, key, field, name, arg)
}

fn part_control_in(
    record: &Value,
    time: f64,
    key: &str,
    field: &str,
    name: &str,
    arg: Value,
) -> Result<(String, Vec<Command>)> {
    use pm_scene3d::part_material::{TRANSFORM_FIELDS, reset_part};
    let layer = record["id"]
        .as_str()
        .ok_or_else(|| invalid("Missing layer ID"))?;
    let fallback = format!("Part {}", key.replace('_', "."));
    let name = if name.is_empty() {
        record["d"]["data"]["object"]["parts"][key]["name"]
            .as_str()
            .unwrap_or(&fallback)
    } else {
        name
    };
    if field == "reset" {
        if !arg.is_null() && arg != true {
            return Err(invalid("Expected a reset"));
        }
        let commands = reset_part(record, key)?
            .into_iter()
            .map(|data| {
                Scene3dCommand::SetData {
                    layer_id: layer.into(),
                    data: to_model(&data),
                }
                .into()
            })
            .collect();
        return Ok((format!("Reset {name}"), commands));
    }
    let (_, label) = TRANSFORM_FIELDS
        .iter()
        .find(|(property, _)| *property == field)
        .ok_or_else(|| invalid("Unknown part property"))?;
    let label = if field == "visible" {
        let visible = arg
            .as_bool()
            .ok_or_else(|| invalid("Expected visibility"))?;
        format!("{} {name}", if visible { "Show" } else { "Hide" })
    } else {
        format!("Part {label}")
    };
    Ok((
        label,
        part_edits(record, time, layer, key, name, &json!({(field):arg}))?,
    ))
}

pub fn select_part(layer: &str, key: Option<&str>) -> Result<pm_kernel::SelectionCall> {
    if key.is_some_and(|key| !pm_scene3d::part_material::valid_part_key(key)) {
        return Err(invalid("Choose a model part"));
    }
    Ok(pm_kernel::SelectionCall::Channel(
        key.map(|key| format!("studioPart:{key}:{layer}")),
    ))
}

pub(crate) fn commands(
    p: &Published,
    time: f64,
    id: &str,
    arg: Value,
) -> Result<(String, Vec<Command>)> {
    let id = id.strip_prefix("3d.").unwrap_or(id);
    // The Light panel's presets, colour temperature and Aim At.
    if let Some(key) = id.strip_prefix("light.adjust.")
        && matches!(key, "preset" | "temperature" | "aimAt")
    {
        let chosen = p.selection.layers().first().cloned();
        let comp = composition(p)?;
        let role_of =
            |id: &str| layer_by_id(comp, id).and_then(|(_, layer)| pm_scene3d::layer_role(layer));
        return match key {
            "preset" => {
                let preset = arg.as_str().ok_or_else(|| invalid("Choose a light preset"))?;
                // Lights the selected model, else the first model.
                let target = chosen.filter(|id| role_of(id) == Some(Role::Object));
                let mut args = json!({"operation":"light_preset","preset":preset});
                if let Some(target) = target {
                    args["target"] = json!(target);
                }
                let name = pm_scene3d::light_tool::preset_placement(preset, [0.; 3], 1., [0., 0., 5.])
                    .map_err(|e| invalid(e.0))?
                    .name;
                Ok((format!("Add {name}"), vec![scene(p, time, args)]))
            }
            "temperature" => {
                let light = chosen
                    .filter(|id| role_of(id) == Some(Role::Light))
                    .ok_or_else(|| invalid("Choose a light"))?;
                let kelvin = arg.as_f64().ok_or_else(|| invalid("Invalid temperature"))?;
                Ok((
                    "Light Temperature".into(),
                    vec![scene(
                        p,
                        time,
                        json!({"operation":"update_light","target":light,"patch":{"p":{"color":pm_scene3d::light_tool::kelvin_hex(kelvin)}}}),
                    )],
                ))
            }
            _ => {
                let light = chosen
                    .filter(|id| role_of(id) == Some(Role::Light))
                    .ok_or_else(|| invalid("Choose a light"))?;
                let at = arg.as_str().ok_or_else(|| invalid("Choose a model"))?;
                Ok((
                    "Aim Light".into(),
                    vec![scene(
                        p,
                        time,
                        json!({"operation":"aim_light","target":light,"at":at}),
                    )],
                ))
            }
        };
    }
    if let Some(key) = id.strip_prefix("light.adjust.") {
        let label = match key {
            "brightness" => "Light Brightness",
            "size" => "Light Size",
            "distance" => "Light Distance",
            "spread" => "Light Spread",
            _ => return Err(invalid("Unknown light adjustment")),
        };
        return Ok((
            label.into(),
            vec![scene(p, time, crate::light::adjustment(p, time, key, arg)?)],
        ));
    }
    if id == "add" {
        let kind = arg.as_str().ok_or_else(|| invalid("Invalid layer kind"))?;
        if kind == "null" {
            let (label, commands, _) = add_layer(p, time, "null", &pm_kernel::new_id("null"))?;
            return Ok((label, commands));
        }
        let args = match kind {
            "camera" => json!({"operation":"add_camera"}),
            "area" | "spot" | "point" | "sun" => {
                json!({"operation":"add_light","light":{"type":kind}})
            }
            "box" | "sphere" | "plane" | "cylinder" | "cone" | "torus" | "capsule"
            | "icosahedron" => {
                json!({"operation":"add_object","object":{"source":{"primitive":kind}}})
            }
            _ => return Err(invalid("Import requires the native selected-file worker")),
        };
        return Ok((
            format!(
                "Add {}",
                add_menu()
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| a["id"] == kind)
                    .unwrap()["label"]
                    .as_str()
                    .unwrap()
            ),
            vec![scene(p, time, args)],
        ));
    }
    if id == "shot" {
        if !shots().as_array().unwrap().iter().any(|a| a["id"] == arg) {
            return Err(invalid("Unknown shot"));
        }
        return Ok((
            "Add Shot".into(),
            vec![shot_command(p, time, arg)?],
        ));
    }
    if let Some(control) = id.strip_prefix("scene.") {
        return scene_commands(p, time, control, arg);
    }
    if let Some(control) = id.strip_prefix("extrude.") {
        return crate::extrude::commands(p, time, control, arg, &artwork_lights);
    }
    if let Some(control) = id.strip_prefix("part.") {
        if let Some((key, field)) = control.split_once('.')
            && (field == "reset"
                || pm_scene3d::part_material::TRANSFORM_FIELDS
                    .iter()
                    .any(|(property, _)| *property == field))
        {
            return part_control(p, time, key, field, "", arg);
        }
        return crate::extrude::part_commands(p, time, control, arg);
    }
    let l = selected(p)?;
    if l["lock"] == true {
        return Err(invalid("Layer is locked"));
    }
    let role = schema::role(&l).ok_or_else(|| invalid("Choose a 3D layer"))?;
    let target = l["id"]
        .as_str()
        .ok_or_else(|| invalid("Missing layer ID"))?;
    if let Some(path) = id.strip_prefix("field.") {
        let spec = fields::catalog(role.key(), &l["d"]["data"])
            .into_iter()
            .find(|f| f.id == path)
            .ok_or_else(|| invalid("Unknown Studio field"))?;
        if let Some(n) = arg.as_f64()
            && (spec.min.is_some_and(|lo| n < lo) || spec.max.is_some_and(|hi| n > hi))
        {
            return Err(invalid("Studio field outside range"));
        }
        let mut set =
            pm_kernel::commands::properties::SetProperty::new(target, path, to_model(&arg), time);
        set.mark_intent = true;
        return Ok((
            format!("Change {}", spec.label),
            vec![pm_kernel::PropertyCommand::Set(set).into()],
        ));
    }
    if let Some(path) = id.strip_prefix("key.") {
        let spec = fields::catalog(role.key(), &l["d"]["data"])
            .into_iter()
            .find(|f| f.id == path)
            .ok_or_else(|| invalid("Unknown Studio channel"))?;
        if !arg.is_null() {
            return Err(invalid("Unexpected keyframe argument"));
        }
        // Insert/remove at the playhead using the kernel's normal keyframe path.
        return Ok((
            format!("Keyframe {}", spec.label),
            vec![
                pm_kernel::KeyframeCommand::Toggle {
                    layer_id: target.into(),
                    channel: path.into(),
                    time,
                    key_id: format!("studio-key-{}-{}", p.snapshot.doc_id, p.revision()),
                    value: None,
                }
                .into(),
            ],
        ));
    }
    if let Some(slot) = id.strip_prefix("texture.") {
        if role != Role::Object
            || ![
                "color",
                "normal",
                "roughness",
                "metalness",
                "emissive",
                "ao",
            ]
            .contains(&slot)
        {
            return Err(invalid("Unknown texture slot"));
        }
        let mut maps = l["d"]["data"]["object"]["material"]["maps"].clone();
        if arg.is_null() {
            maps.as_object_mut()
                .ok_or_else(|| invalid("Invalid texture maps"))?
                .remove(slot);
        } else if arg
            .as_str()
            .is_some_and(|s| s.starts_with("layer:") || s.starts_with("comp:"))
        {
            if !matches!(slot, "color" | "emissive") {
                return Err(invalid("Layers can drive Color and Emissive maps"));
            }
            maps[slot] = crate::extrude::source_record(&arg);
        } else {
            let asset = arg
                .as_str()
                .ok_or_else(|| invalid("Choose an imported image"))?;
            let root = p.snapshot.root().ok_or_else(|| invalid("No project"))?;
            let record = root
                .get("assets")
                .and_then(|a| a.get(asset))
                .ok_or_else(|| invalid("Texture asset is not imported"))?;
            let record = from_model(&record.to_value())?;
            if record["kind"] != "image" {
                return Err(invalid("Choose an imported image"));
            }
            maps[slot] = arg.clone();
        }
        return Ok((
            (if arg.is_null() {
                "Remove Texture"
            } else {
                "Set Texture"
            })
            .into(),
            vec![scene(
                p,
                time,
                json!({"operation":"update_object","target":target,"patch":{"useSourceMaterials":false,"material":{"maps":maps}}}),
            )],
        ));
    }
    let mut patch = json!({});
    let (op, label) = match (role, id) {
        (Role::Object, "finish") => {
            return Ok((
                format!(
                    "Finish: {}",
                    pm_scene3d::service::presets()
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|f| f["id"] == arg)
                        .ok_or_else(|| invalid("Unknown finish"))?["label"]
                        .as_str()
                        .unwrap()
                ),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"apply_material","target":target,"preset":arg}),
                )],
            ));
        }
        (Role::Object, "screen") => {
            if !screen_options(p, target)?
                .iter()
                .any(|a| a["v"] == arg && a["disabled"] == false)
            {
                return Err(invalid("A composition can’t play inside itself."));
            }
            patch = json!({"material":{"screen":arg}});
            if !arg.is_null() {
                let strength = l["d"]["data"]["object"]["material"]["p"]["emissiveIntensity"]["v"]
                    .as_f64()
                    .unwrap_or(0.);
                if strength == 0. {
                    patch["material"]["p"] = json!({"emissiveIntensity":1});
                }
            }
            ("update_object", "Screen")
        }
        (Role::Object, "useSourceMaterials" | "castShadow" | "receiveShadow") => {
            if !arg.is_boolean() {
                return Err(invalid("Expected checkbox"));
            }
            patch[id] = arg;
            (
                "update_object",
                match id {
                    "useSourceMaterials" => "Model Materials",
                    "castShadow" => "Cast Shadows",
                    _ => "Receive Shadows",
                },
            )
        }
        (Role::Light, "type") => {
            if !["area", "spot", "point", "sun"].iter().any(|k| arg == *k) {
                return Err(invalid("Invalid light type"));
            }
            patch["type"] = arg;
            ("update_light", "Type")
        }
        (Role::Light, "castShadow") => {
            if !arg.is_boolean() {
                return Err(invalid("Expected checkbox"));
            }
            patch["castShadow"] = arg;
            ("update_light", "Cast Shadows")
        }
        (Role::Camera, "autoOrient") => {
            let off = match arg.as_str() {
                Some("off") => true,
                Some("target") => false,
                _ => return Err(invalid("Invalid Auto-Orient")),
            };
            return Ok(("Auto-Orient".into(), auto_orient(p, time, &l, target, off)?));
        }
        (Role::Camera, "projection") => {
            if !["perspective", "orthographic"].iter().any(|k| arg == *k) {
                return Err(invalid("Invalid projection"));
            }
            patch["projection"] = arg;
            ("set_camera", "Projection")
        }
        (Role::Camera, "dof.enabled") => {
            let on = arg.as_bool().ok_or_else(|| invalid("Expected checkbox"))?;
            let set = |path: &str, v: f64| -> Command {
                let mut set = pm_kernel::commands::properties::SetProperty::new(
                    target,
                    path,
                    to_model(&json!(v)),
                    time,
                );
                set.preserve_hand_edits = false;
                set.mark_intent = true;
                pm_kernel::PropertyCommand::Set(set).into()
            };
            let has_blur_channel = l["d"]["data"]["camera"]["p"].get("blur").is_some();
            if on {
                let focus = &l["d"]["data"]["camera"]["p"]["focusDistance"];
                let existing_focus = focus["v"].as_f64().unwrap_or(0.);
                let authored = existing_focus > 0.
                    || focus["kf"].as_array().is_some_and(|keys| !keys.is_empty())
                    || focus["expr"].as_str().is_some_and(|expr| !expr.is_empty());
                let focus_dist = if authored {
                    existing_focus
                } else {
                    // Only initialize on enable. A zero distance keeps automatic target focus.
                    let resolved = focus_scene(p, time, target)?;
                    pm_kernel::model::layers_of(composition(p)?)
                        .filter(|item| {
                            environment_node(item).is_none()
                                && item.get("on").and_then(node_bool) != Some(false)
                        })
                        .find_map(|item| {
                            resolved.model_focus_depth(item.get("id").and_then(node_str)?)
                        })
                        .unwrap_or(0.)
                };
                // SetProperty creates a missing blur channel on older cameras.
                // This is a direct user edit even after disabling marked fStop
                // as hand-edited. A scene patch would reject that second click.
                let mut cmds = vec![set("camera.blur", 35.0), set("camera.fStop", 0.0)];
                if !authored && focus_dist > 0. {
                    cmds.push(set("camera.focusDistance", focus_dist));
                }
                return Ok(("Depth of Field".into(), cmds));
            } else {
                let mut cmds = vec![set("camera.fStop", 0.0)];
                if has_blur_channel {
                    cmds.push(set("camera.blur", 0.0));
                }
                return Ok(("Depth of Field".into(), cmds));
            }
        }
        (Role::Camera, "dof.focusTarget") => {
            let choice = arg
                .as_str()
                .ok_or_else(|| invalid("Choose a focus target"))?;
            let dist = if choice == "target" {
                0.0
            } else if let Some(obj_id) = choice.strip_prefix("layer:") {
                focus_scene(p, time, target)?
                    .model_focus_depth(obj_id)
                    .ok_or_else(|| invalid("Choose a visible model in front of the camera"))?
            } else {
                return Err(invalid("Invalid focus target"));
            };
            let mut set = pm_kernel::commands::properties::SetProperty::new(
                target,
                "camera.focusDistance",
                to_model(&json!(dist)),
                time,
            );
            set.preserve_hand_edits = false;
            set.mark_intent = true;
            return Ok((
                "Focus Distance".into(),
                vec![pm_kernel::PropertyCommand::Set(set).into()],
            ));
        }
        (Role::Camera, "dof.irisShape") => {
            let blades = match &arg {
                Value::String(s) => s.parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            }
            .filter(|v| [0., 5., 6., 7., 8.].contains(v))
            .ok_or_else(|| invalid("Invalid Bokeh Shape"))?;
            let mut set = pm_kernel::commands::properties::SetProperty::new(
                target,
                "camera.irisShape",
                to_model(&json!(blades)),
                time,
            );
            set.preserve_hand_edits = false;
            set.mark_intent = true;
            return Ok(("Bokeh Shape".into(), vec![pm_kernel::PropertyCommand::Set(set).into()]));
        }
        (Role::Camera, "samples") => {
            if ![16, 64, 256, 1024].iter().any(|n| arg == *n)
                || l["d"]["data"]["camera"]["projection"] == "orthographic"
            {
                return Err(invalid("Invalid Final Quality"));
            }
            return Ok((
                "Final Quality".into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_environment","patch":{"samples":arg}}),
                )],
            ));
        }
        (Role::Camera, "studio") => {
            if !arg.is_boolean() {
                return Err(invalid("Expected checkbox"));
            }
            return Ok((
                "Studio Set".into(),
                vec![scene(p, time, json!({"operation":"set_studio","on":arg}))],
            ));
        }
        (Role::Camera, "shadows" | "background" | "background.color") => {
            if id == "shadows" && !arg.is_boolean() {
                return Err(invalid("Expected checkbox"));
            }
            let (key, value) = match id {
                "background" => {
                    let on = arg.as_bool().ok_or_else(|| invalid("Expected checkbox"))?;
                    (
                        "background",
                        if on { json!("#161616") } else { Value::Null },
                    )
                }
                "background.color" => ("background", arg),
                _ => ("shadows", arg),
            };
            return Ok((
                (if id == "shadows" {
                    "Shadows"
                } else {
                    "Background"
                })
                .into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_environment","patch":{key:value}}),
                )],
            ));
        }
        (Role::Object, "world.mode" | "world.preset" | "world.visible") => {
            let mut world = json!({});
            match id {
                "world.mode" => {
                    if !["sky", "hdri", "none"].iter().any(|k| arg == *k) {
                        return Err(invalid("Invalid World mode"));
                    }
                    world["mode"] = arg;
                }
                "world.preset" => {
                    if !SKIES.iter().any(|(k, _, _)| arg == *k) {
                        return Err(invalid("Invalid sky"));
                    }
                    world["mode"] = json!("sky");
                    world["preset"] = arg;
                }
                _ => {
                    let on = arg.as_bool().ok_or_else(|| invalid("Expected checkbox"))?;
                    world["p"] = json!({"visible":on});
                }
            }
            return Ok((
                match id {
                    "world.mode" => "World Lighting",
                    "world.preset" => "Sky",
                    _ => "Show Sky in Camera",
                }
                .into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_world","target":target,"world":world}),
                )],
            ));
        }
        (Role::Object, "scatter.model" | "scatter.surface") => {
            let key = &id["scatter.".len()..];
            let options = scatter_options(p, target, key)?;
            if !options
                .iter()
                .any(|o| o["v"] == arg && o["disabled"] != true)
            {
                return Err(invalid("Choose a model in this composition"));
            }
            return Ok((
                if key == "model" {
                    "Scatter Object"
                } else {
                    "Scatter Surface"
                }
                .into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"update_scatter","target":target,"scatter":{key:arg}}),
                )],
            ));
        }
        (Role::Object, "fog.shape") => {
            if !["box", "sphere"].iter().any(|k| arg == *k) {
                return Err(invalid("Invalid fog shape"));
            }
            return Ok((
                "Fog Shape".into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"update_fog","target":target,"fog":{"p":{"shape":arg}}}),
                )],
            ));
        }
        (Role::Object, "terrain.ridged" | "terrain.natural" | "terrain.adaptive") => {
            let on = arg.as_bool().ok_or_else(|| invalid("Expected checkbox"))?;
            let key = &id["terrain.".len()..];
            return Ok((
                match key {
                    "ridged" => "Ridged Peaks",
                    "natural" => "Natural Ground",
                    _ => "Adaptive Detail",
                }
                .into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"update_terrain","target":target,"terrain":{"p":{key:on}}}),
                )],
            ));
        }
        (
            Role::Object,
            "options.castsShadows"
            | "options.acceptsShadows"
            | "options.acceptsLights"
            | "options.appearsInReflections",
        ) => {
            let key = &id["options.".len()..];
            if key == "castsShadows" {
                if !["off", "on", "only"].iter().any(|k| arg == *k) {
                    return Err(invalid("Invalid shadow option"));
                }
            } else if !arg.is_boolean() {
                return Err(invalid("Expected checkbox"));
            }
            return Ok((
                match key {
                    "castsShadows" => "Casts Shadows",
                    "acceptsShadows" => "Accepts Shadows",
                    "acceptsLights" => "Accepts Lights",
                    _ => "Appears in Reflections",
                }
                .into(),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_material_options","target":target,"patch":{key:arg}}),
                )],
            ));
        }
        _ => return Err(invalid("Unknown Studio control")),
    };
    Ok((
        label.into(),
        vec![scene(
            p,
            time,
            json!({"operation":op,"target":target,"patch":patch}),
        )],
    ))
}
pub(crate) fn gesture_label(label: &str) -> bool {
    [
        "Move 3D Layer",
        "Move 3D Layers",
        "Rotate 3D Layer",
        "Rotate 3D Layers",
        "Scale 3D Layer",
        "Scale 3D Layers",
        "Aim Light",
        "Light Brightness",
        "Light Size",
        "Light Distance",
        "Light Spread",
        "Softbox Size",
    ]
    .contains(&label)
        || label.starts_with("Change ")
}

/// Sky presets: stored id, visible name and a one-line description.
pub const SKIES: &[(&str, &str, &str)] = &[
    ("clear-noon", "Clear Noon", "High sun, crisp shadows."),
    ("golden-hour", "Golden Hour", "Low warm sun, long shadows."),
    ("overcast", "Overcast", "Soft light with no hard shadows."),
    ("blue-hour", "Blue Hour", "Cool light just after sunset."),
    ("night", "Night", "Dark sky; your own lights lead."),
    ("studio", "Studio", "Soft boxes for metal and glass."),
];
/// Per-composition render presets: id, name, and what each one trades.
pub const QUALITY: &[(&str, &str, &str)] = &[
    ("draft", "Draft", "Fast checks: 4–16 samples, no caustics."),
    ("preview", "Preview", "Clean motion tests: 16–64 samples."),
    ("final", "Final", "Delivery: clean frames, caustics."),
];
pub const NATURE: &[(&str, &str)] = &[
    ("conifer", "Pine Trees"),
    ("broadleaf", "Oak Trees"),
    ("birch", "Birch Trees"),
    ("bush", "Bushes"),
    ("grass", "Grass"),
    ("rock", "Rocks"),
];
/// Layer ▸ Add 3D Layer, grouped as the menu draws it (empty id = separator).
pub fn new_menu() -> Vec<(&'static str, &'static str)> {
    vec![
        ("box", "Cube"),
        ("sphere", "Sphere"),
        ("plane", "Plane"),
        ("cylinder", "Cylinder"),
        ("cone", "Cone"),
        ("torus", "Torus"),
        ("capsule", "Capsule"),
        ("icosahedron", "Icosphere"),
        ("", ""),
        ("area", "Softbox"),
        ("spot", "Spotlight"),
        ("point", "Bulb"),
        ("sun", "Sun"),
        ("camera", "Camera"),
        ("null", "3D Null"),
        ("", ""),
        ("sky", "Sky"),
        ("fog", "Fog Volume"),
        ("terrain", "Terrain"),
    ]
}
/// Composition-level Studio edits: no selected 3D layer is needed.
fn scene_commands(
    p: &Published,
    time: f64,
    id: &str,
    arg: Value,
) -> Result<(String, Vec<Command>)> {
    match id {
        "quality" => {
            let name = arg
                .as_str()
                .ok_or_else(|| invalid("Choose a quality preset"))?;
            let label = QUALITY
                .iter()
                .find(|(k, _, _)| *k == name)
                .ok_or_else(|| invalid("Unknown quality preset"))?
                .1;
            Ok((
                format!("3D Quality: {label}"),
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_render_quality","preset":name}),
                )],
            ))
        }
        "sky" => {
            let name = arg.as_str().ok_or_else(|| invalid("Choose a sky"))?;
            let world = if name == "none" {
                json!({"mode":"none"})
            } else {
                SKIES
                    .iter()
                    .find(|(k, _, _)| *k == name)
                    .ok_or_else(|| invalid("Unknown sky"))?;
                json!({"mode":"sky","preset":name})
            };
            Ok((
                if name == "none" {
                    "Remove Sky".into()
                } else {
                    "Sky".into()
                },
                vec![scene(
                    p,
                    time,
                    json!({"operation":"set_world","world":world}),
                )],
            ))
        }
        "shot" => {
            let label = shots()
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == arg)
                .and_then(|a| a["label"].as_str().map(str::to_owned))
                .ok_or_else(|| invalid("Unknown shot"))?;
            Ok((
                format!("Add Shot: {label}"),
                vec![shot_command(p, time, arg)?],
            ))
        }
        _ => Err(invalid("Unknown Studio scene control")),
    }
}
/// Set Up Studio (3d-studio.md §8): softboxes, a framing camera and the
/// seamless set around what's in the scene, from its evaluated geometry.
/// Imported models need loaded geometry; without it this says so.
/// A model's size from what the import measured (`native3dBounds`), or the
/// unit envelope older imports were fitted into: enough to frame a studio
/// set without loading the file.
struct RetainedBounds;
impl pm_scene3d::geometry::AssetGeometry for RetainedBounds {
    fn bounds(
        &self,
        _id: &str,
        record: &Value,
        _time: f64,
    ) -> pm_scene3d::Result<pm_scene3d::navigation::Bounds> {
        if record["native3dBounds"]["version"] == 1
            && let Some(v) = record["native3dBounds"]["bounds"]
                .as_array()
                .filter(|a| a.len() == 6)
                .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>())
        {
            let b = pm_scene3d::navigation::Bounds {
                min: [v[0], v[1], v[2]],
                max: [v[3], v[4], v[5]],
            };
            if b.validate().is_ok() {
                return Ok(b);
            }
        }
        Ok(pm_scene3d::navigation::Bounds {
            min: [-1.; 3],
            max: [1.; 3],
        })
    }
}
pub(crate) fn setup_layers(comp: &pm_model::Node) -> Result<Vec<Value>> {
    pm_kernel::model::layers_of(comp)
        .map(|layer| {
            let text = |key| layer.get(key).and_then(node_str);
            let mut row = json!({"id":text("id"),"name":text("name"),"type":text("type")});
            if let Some(role) = pm_scene3d::layer_role(layer) {
                row["d"]["definition"] = json!(role.definition());
            }
            if let Some(object) = layer.get("d").and_then(|d| d.get("data")?.get("object")) {
                let mut info = json!({});
                for kind in ["world", "fog", "terrain", "scatter"] {
                    if let Some(data) = object.get(kind)
                        && matches!(data.kind(), pm_model::NodeKind::Object(_))
                    {
                        info[kind] = if kind == "world" {
                            from_model(&data.to_value())?
                        } else {
                            json!({})
                        };
                    }
                }
                if let Some(primitive) = object
                    .get("source")
                    .and_then(|s| s.get("primitive"))
                    .and_then(node_str)
                {
                    info["source"]["primitive"] = json!(primitive);
                }
                row["d"]["data"]["object"] = info;
            }
            if let Some(intent) = layer.get("locked_intent")
                && environment_node(layer) == Some("world")
            {
                row["locked_intent"] = from_model(&intent.to_value())?;
            }
            Ok(row)
        })
        .collect()
}

pub fn set_up_studio(p: &Published, time: f64) -> Result<(String, Vec<Command>)> {
    let comp = composition(p)?;
    let layers = setup_layers(comp)?;
    // The set frames the product: the selected model, else the first model
    // that isn't an environment or a flat plane (a floor would make the set
    // the size of the floor).
    let product = |l: &Value| {
        schema::role(l) == Some(Role::Object)
            && fields::environment(&l["d"]["data"]).is_none()
            && l["d"]["data"]["object"]["source"]["primitive"] != "plane"
    };
    let hero = layers
        .iter()
        .find(|l| p.selection.layers().iter().any(|id| l["id"] == id.as_str()) && product(l))
        .or_else(|| layers.iter().find(|l| product(l)))
        .and_then(|l| l["id"].as_str())
        .map(str::to_owned);
    let mut args = json!({"operation":"auto_studio"});
    if let Some(hero) = &hero {
        args["target"] = json!(hero);
    }
    // The starter light, sky and floor a first model brought give way to the
    // studio set, so there's one lighting setup, not two.
    let starter: Vec<String> = layers
        .iter()
        .filter_map(|l| l["id"].as_str())
        .filter(|id| {
            ["w", "k", "f"].iter().any(|suffix| {
                id.strip_suffix(suffix)
                    .is_some_and(|model| layers.iter().any(|m| m["id"] == model && product(m)))
            })
        })
        .map(str::to_owned)
        // A studio set from before is replaced, not doubled.
        .chain(
            layers
                .iter()
                .filter(|l| {
                    schema::role(l) == Some(Role::Light)
                        && matches!(
                            l["name"].as_str(),
                            Some("Key softbox" | "Fill softbox" | "Rim strip")
                        )
                })
                .filter_map(|l| l["id"].as_str().map(str::to_owned)),
        )
        .collect();
    let geometry = pm_kernel::commands::scene3d::prepare_geometry(
        &p.snapshot,
        p.snapshot.open_comp(),
        &to_model(&args),
        p.selection.layers(),
        time,
        &RetainedBounds,
    )
    .map_err(|e| {
        let e = e.to_string();
        if e.contains("not loaded") {
            invalid("Set Up Studio needs the model’s geometry, which isn’t loaded yet.")
        } else {
            invalid(e)
        }
    })?;
    Ok((
        "Set Up Studio".into(),
        [Scene3dCommand::ApplyPrepared {
                comp: p.snapshot.open_comp(),
                args: to_model(&args),
                selection: p.selection.layers().to_vec(),
                time,
                autokey: false,
                geometry,
            }
            .into()]
        .into_iter()
        .chain((!starter.is_empty()).then(|| {
            pm_kernel::LayerCommand::Delete {
                layer_ids: starter,
            }
            .into()
        }))
        .collect(),
    ))
}
fn environment_node(layer: &pm_model::Node) -> Option<&'static str> {
    environment_of_object(layer.get("d")?.get("data")?.get("object")?)
}
fn environment_of_object(object: &pm_model::Node) -> Option<&'static str> {
    ["world", "fog", "terrain", "scatter"]
        .into_iter()
        .find(|k| {
            matches!(
                object.get(*k).map(pm_model::Node::kind),
                Some(pm_model::NodeKind::Object(_))
            )
        })
}

/// The saved render quality, sky and layer counts for a Studio composition.
pub fn scene_summary(p: &Published) -> Result<Option<Value>> {
    let Ok(comp) = composition(p) else {
        return Ok(None);
    };
    let mut has_role = false;
    let mut models = 0;
    let mut lights = 0;
    let mut world = None;
    let mut terrain = false;
    for layer in pm_kernel::model::layers_of(comp) {
        let Some(content) = layer.get("d") else {
            continue;
        };
        let role = pm_scene3d::role_from_content(content);
        has_role |= role.is_some();
        lights += usize::from(role == Some(Role::Light));
        let object = content.get("data").and_then(|data| data.get("object"));
        let current_world = object
            .and_then(|object| object.get("world"))
            .filter(|w| matches!(w.kind(), pm_model::NodeKind::Object(_)));
        world = world.or(current_world);
        let environment = object.and_then(environment_of_object);
        models += usize::from(role == Some(Role::Object) && environment.is_none());
        terrain |= environment == Some("terrain");
    }
    if !has_role {
        return Ok(None);
    }
    let mut policy = json!({});
    if let Some(quality) = comp.get("studioQuality") {
        policy["studioQuality"] = from_model(&quality.to_value())?;
    }
    let quality = pm_scene3d::quality::get(&policy)?;
    let sky = world.map_or("none", |w| match w.get("mode").and_then(node_str) {
        Some("sky") => w.get("preset").and_then(node_str).unwrap_or("clear-noon"),
        Some(mode) => mode,
        None => "none",
    });
    Ok(Some(
        json!({"quality":quality,"sky":sky,"models":models,"lights":lights,"terrain":terrain}),
    ))
}
/// A rough per-frame export time for a quality policy at a pixel size, from
/// the measured M5 worker timings: tracing
/// scales with samples and pixels, OIDN adds a fixed cost per frame.
pub fn estimate_seconds_per_frame(quality: &Value, width: f64, height: f64) -> f64 {
    let max = quality["maxSamples"].as_f64().unwrap_or(256.);
    let min = quality["minSamples"].as_f64().unwrap_or(32.);
    let pixels = (width * height / (1920. * 1080.)).max(0.05);
    // Adaptive stopping usually lands between the floor and the ceiling.
    let samples = min + (max - min) * 0.35;
    // Hero at 256 samples traced in ~2.1 s; ~1.3 s OIDN + readback per frame.
    let trace = 2.07 * samples / (32. + (256. - 32.) * 0.35) * pixels;
    let denoise = if quality["denoise"] == false {
        0.
    } else {
        1.3 * pixels.max(0.25)
    };
    trace + denoise + 0.1
}

/// Layer ▸ Add 3D Layer: the label, commands and the layer to select afterwards.
/// `kind` is a New 3D menu id or `scatter:<species>`. `id` is a fresh layer ID
/// from the host; a scatter or a sky that already exists reuses its layer.
pub fn add_layer(
    p: &Published,
    time: f64,
    kind: &str,
    id: &str,
) -> Result<(String, Vec<Command>, String)> {
    let comp = composition(p)?;
    let layers = setup_layers(comp)?;
    if let Some(species) = kind.strip_prefix("scatter:") {
        let label = NATURE
            .iter()
            .find(|(k, _)| *k == species)
            .ok_or_else(|| invalid("Unknown nature asset"))?
            .1;
        // A grove, not a wall: trees are large, grass is small.
        // A grove on a landscape that runs past the frame: trees about ten
        // units apart, small things denser.
        let count = match species {
            "conifer" | "broadleaf" | "birch" => 320,
            "bush" => 500,
            "rock" => 200,
            _ => 4000,
        };
        // Scatter on the selected model or terrain, else the first terrain;
        // with none, the same Undo step adds a terrain to grow on.
        let selected = p.selection.layers().first().cloned();
        let surface = layers
            .iter()
            .find(|l| {
                l["id"].as_str().map(str::to_owned) == selected
                    && schema::role(l) == Some(Role::Object)
                    && fields::environment(&l["d"]["data"]).is_none_or(|k| k == "terrain")
            })
            .or_else(|| {
                layers
                    .iter()
                    .find(|l| fields::environment(&l["d"]["data"]) == Some("terrain"))
            })
            .and_then(|l| l["id"].as_str().map(str::to_owned));
        let mut commands = vec![];
        let surface = match surface {
            Some(s) => s,
            None => {
                let terrain = format!("{id}t");
                commands.push(scene(
                    p,
                    time,
                    json!({"operation":"add_terrain","id":terrain,"terrain":{"p":{"natural":true,"erosion":10,"amplitude":2.5,"width":260,"depth":260,"resolution":160,"frequency":0.06}}}),
                ));
                terrain
            }
        };
        commands.push(scene(
            p,
            time,
            // The hidden model is named for what it is, one of what the
            // scatter repeats: "Pine Tree" under "Pine Trees".
            json!({"operation":"add_object","id":format!("{id}s"),"name":match species {
                "conifer" => "Pine Tree",
                "broadleaf" => "Oak Tree",
                "birch" => "Birch Tree",
                "bush" => "Bush",
                "grass" => "Grass Tuft",
                _ => "Rock",
            },"object":{"source":{"nature":species,"seed":1},"p":{"visible":false}}}),
        ));
        commands.push(scene(
            p,
            time,
            json!({"operation":"add_scatter","id":id,"name":label,"scatter":{"model":format!("{id}s"),"surface":surface,"p":{"count":count}}}),
        ));
        if let Some(camera) = overview_camera(&layers, id) {
            commands.push(scene(p, time, camera));
        }
        if let Some(sky) = landscape_sky(&layers, id).or_else(|| landscape_fog(&layers)) {
            commands.push(scene(p, time, sky));
        }
        return Ok((format!("Add {label}"), commands, id.into()));
    }
    // A light preset placed for the selected model (else the first) and the
    // shot: the same `light_preset` operation agents use headless.
    if let Some(preset) = kind.strip_prefix("preset:") {
        let name = pm_scene3d::light_tool::preset_placement(preset, [0.; 3], 1., [0., 0., 5.])
            .map_err(|e| invalid(e.0))?
            .name;
        let chosen = p
            .selection
            .layers()
            .first()
            .filter(|s| {
                layers
                    .iter()
                    .any(|l| l["id"] == s.as_str() && schema::role(l) == Some(Role::Object))
            })
            .cloned();
        let mut args = json!({"operation":"light_preset","preset":preset,"id":id});
        if let Some(target) = chosen {
            args["target"] = json!(target);
        }
        return Ok((format!("Add {name}"), vec![scene(p, time, args)], id.into()));
    }
    let label = new_menu()
        .into_iter()
        .find(|(k, _)| *k == kind && !k.is_empty())
        .ok_or_else(|| invalid("Unknown 3D layer"))?
        .1;
    if kind == "null" {
        let mut properties = pm_model::Map::new();
        for key in [
            "position.x",
            "position.y",
            "position.z",
            "anchor.x",
            "anchor.y",
            "anchor.z",
        ] {
            properties.insert(key, pm_model::Value::Number(0.0));
        }
        let mut content = pm_model::Map::new();
        content.insert("studio3d", pm_model::Value::Bool(true));
        let fps = pm_eval::node::number(comp.get("fps"))
            .filter(|f| f.is_finite() && *f > 0.)
            .unwrap_or(30.);
        let dur = pm_eval::node::number(comp.get("dur")).unwrap_or(5.);
        let from = (time * fps).round() / fps;
        let duration = (dur - from).max(1.);
        let add = pm_kernel::commands::layers::AddLayer {
            id: id.into(),
            layer_type: "null".into(),
            comp: None,
            name: Some(label.into()),
            from: Some(from),
            duration: Some(duration),
            content,
            properties,
            color: None,
            index: None,
            parent: None,
            blend: None,
            motion_blur: None,
            visible: None,
            shy: None,
            collapsed: None,
            track: None,
            time,
        };
        let set_3d = pm_kernel::LayerCommand::Set {
            layer_id: id.into(),
            patch: pm_kernel::commands::layers::LayerPatch {
                three_d: Some(true),
                time,
                ..Default::default()
            },
        };
        return Ok((
            format!("Add {label}"),
            vec![pm_kernel::LayerCommand::Add(Box::new(add)).into(), set_3d.into()],
            id.into(),
        ));
    }
    let world = layers
        .iter()
        .find(|l| fields::environment(&l["d"]["data"]) == Some("world"))
        .and_then(|l| l["id"].as_str().map(str::to_owned));
    let args = match kind {
        "camera" => json!({"operation":"add_camera","id":id}),
        "area" | "spot" | "point" | "sun" => {
            json!({"operation":"add_light","id":id,"name":label,"light":{"type":kind}})
        }
        "sky" => {
            json!({"operation":"set_world","id":world.as_deref().unwrap_or(id),"world":{"mode":"sky","preset":"clear-noon"}})
        }
        "fog" => json!({"operation":"add_fog","id":id}),
        "terrain" => {
            json!({"operation":"add_terrain","id":id,"terrain":{"p":{"natural":true,"erosion":10,"amplitude":2.5,"width":260,"depth":260,"resolution":160,"frequency":0.06}}})
        }
        _ => {
            json!({"operation":"add_object","id":id,"name":label,"object":{"source":{"primitive":kind}}})
        }
    };
    let mut args = args;
    // The first 3D layer is seen by the default camera at (3, 2, 6), which
    // already looks at it three-quarters on: a cube this size spans about
    // 37% of the frame's height, and the other shapes are scaled to match.
    if !layers.iter().any(|l| schema::role(l).is_some()) {
        if kind == "box" {
            args["object"]["source"]["parameters"] =
                json!({"width":FIRST_CUBE,"height":FIRST_CUBE,"depth":FIRST_CUBE});
        } else if let Some(scale) = first_shape_scale(kind) {
            let s = (scale * 100.).round() / 100.;
            args["object"]["p"] = json!({"sx":s,"sy":s,"sz":s});
        }
    }
    let mut commands = vec![scene(p, time, args)];
    if kind == "terrain" {
        if let Some(camera) = overview_camera(&layers, id) {
            commands.push(scene(p, time, camera));
        }
        if let Some(sky) = landscape_sky(&layers, id).or_else(|| landscape_fog(&layers)) {
            commands.push(scene(p, time, sky));
        }
    }
    let shape = new_menu().iter().take(8).any(|(k, _)| *k == kind);
    if shape {
        commands.extend(key_light(&layers, id).into_iter().map(|a| scene(p, time, a)));
    }
    let select = if kind == "sky" {
        world.unwrap_or_else(|| id.into())
    } else {
        id.into()
    };
    Ok((format!("Add {label}"), commands, select))
}
/// The 3D quality an export renders with, for a composition (`None` without 3D
/// layers): `choice` is the sheet's per-export override, or `composition` /
/// absent for the composition's saved preset. Returns the policy and its name.
pub fn export_quality(comp: &Value, choice: Option<&str>) -> Option<(Value, String)> {
    let layers = comp["layers"].as_array()?;
    if !layers.iter().any(|l| schema::role(l).is_some()) {
        return None;
    }
    let saved = pm_scene3d::quality::get(comp).ok()?;
    let policy = match choice {
        Some(name) if name != "composition" => pm_scene3d::quality::preset(name).ok()?,
        _ => saved,
    };
    let name = policy["preset"].as_str().unwrap_or("custom");
    let label = QUALITY
        .iter()
        .find(|(k, _, _)| *k == name)
        .map_or("Custom", |q| q.1)
        .to_string();
    Some((policy, label))
}
/// "About 7 min" style copy for a duration in seconds.
pub fn about(seconds: f64) -> String {
    if seconds < 90. {
        format!("about {} s", seconds.round().max(1.))
    } else if seconds < 90. * 60. {
        format!("about {} min", (seconds / 60.).round())
    } else {
        let h = seconds / 3600.;
        format!("about {} h", (h * 10.).round() / 10.)
    }
}

/// A landscape fills the default editor view from inside. With no camera yet,
/// add one standing back and above, aimed at the middle, so the first look is
/// the whole scene.
fn overview_camera(layers: &[Value], id: &str) -> Option<Value> {
    if layers.iter().any(|l| schema::role(l) == Some(Role::Camera)) {
        return None;
    }
    // Far and high enough to see distinct trees against the sky.
    Some(
        json!({"operation":"add_camera","id":format!("{id}c"),"camera":{"p":{
        "x":0,"y":14,"z":46,"targetX":0,"targetY":3,"targetZ":0,"fov":35}}}),
    )
}
/// A landscape with no sky gets a clear day; its ground colour matches the
/// meadow so the far terrain edge doesn't read as a strip. (Atmospheric fog
/// darkens the whole foreground in Quality for now; see the port doc.)
fn landscape_sky(layers: &[Value], id: &str) -> Option<Value> {
    if layers
        .iter()
        .any(|l| fields::environment(&l["d"]["data"]) == Some("world"))
    {
        return None;
    }
    Some(
        json!({"operation":"set_world","id":format!("{id}w"),"world":{"mode":"sky","preset":"clear-noon",
        "p":{"elevation":38,"haze":3,"intensity":1,"sunIntensity":0.9,"groundColor":"#5F6B45",
        "fogHeightFalloff":LANDSCAPE_FOG.0,"fogDistance":LANDSCAPE_FOG.1}}}),
    )
}
/// A landscape's atmosphere shape: fog that thins with height and ends past
/// the terrain's far edge (400 units from the camera), shaped like the
/// engine's landscape reference. Density stays 0 (no fog) until the user
/// raises it. The schema's
/// defaults (even fog filling 10,000 units) black out the sun and sky in
/// Quality at any density a user would try.
const LANDSCAPE_FOG: (f64, f64) = (0.06, 400.);
/// An existing World gets the landscape fog shape when its own is still the
/// default (neither channel stored).
fn landscape_fog(layers: &[Value]) -> Option<Value> {
    let world = layers
        .iter()
        .find(|l| fields::environment(&l["d"]["data"]) == Some("world"))?;
    let p = &world["d"]["data"]["object"]["world"]["p"];
    // A World stores every channel; untouched means its default value, with
    // no keyframes or expression.
    let untouched = |key: &str, default: f64| {
        let c = &p[key];
        c.is_null()
            || c.as_f64() == Some(default)
            || (c["v"].as_f64() == Some(default)
                && c["kf"].as_array().is_none_or(Vec::is_empty)
                && c["expr"].is_null())
    };
    if !untouched("fogDensity", 0.) || !untouched("fogBaseHeight", 0.)
        || !untouched("fogHeightFalloff", 0.) || !untouched("fogDistance", 10000.)
        || ["fogDensity", "fogBaseHeight", "fogHeightFalloff", "fogDistance"].iter()
            .any(|key| !world["locked_intent"][format!("world.{key}")].is_null()) {
        return None;
    }
    Some(json!({"operation":"set_world","id":world["id"],"world":{"p":{
        "fogHeightFalloff":LANDSCAPE_FOG.0,"fogDistance":LANDSCAPE_FOG.1}}}))
}
/// Side of the cube Layer ▸ Add 3D Layer adds to a composition with no 3D yet.
const FIRST_CUBE: f64 = 1.55;
/// The first shape's largest projected dimension, as a share of the frame's
/// height: what [`FIRST_CUBE`] spans.
const FIRST_SHAPE: f64 = 0.37;

/// The uniform scale at which a menu primitive, as built, spans
/// [`FIRST_SHAPE`] of the frame's height seen by the default camera (no
/// camera layer: at (3, 2, 6), aimed at the origin, 45° vertical view).
fn first_shape_scale(kind: &str) -> Option<f64> {
    let shape = pm_geom3d::primitives::Primitive::from_parameters(kind, &Default::default())?;
    let positions = shape.geometry().positions;
    let eye = [0., 0., 6.];
    let len = |a: [f64; 3]| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let f = [-eye[0] / len(eye), -eye[1] / len(eye), -eye[2] / len(eye)];
    let r = [-f[2], 0., f[0]].map(|x| x / len([-f[2], 0., f[0]]));
    let u = [
        r[1] * f[2] - r[2] * f[1],
        r[2] * f[0] - r[0] * f[2],
        r[0] * f[1] - r[1] * f[0],
    ];
    let t = (22.5f64).to_radians().tan();
    let extent = |scale: f64| {
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in positions.chunks_exact(3) {
            let d = [0, 1, 2].map(|k| p[k] as f64 * scale - eye[k]);
            let (x, y) = (dot(d, r) / dot(d, f) / t, dot(d, u) / dot(d, f) / t);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        (x1 - x0).max(y1 - y0) / 2.
    };
    let mut scale = 1.;
    for _ in 0..4 {
        let e = extent(scale);
        if !(e > 0.) {
            return None;
        }
        scale *= FIRST_SHAPE / e;
    }
    Some(scale)
}

/// A shape added from Layer ▸ Add 3D Layer to an unlit composition gets the
/// key softbox and nothing else: no floor and no world over the
/// composition's 2D layers. Set Up Studio adds the full studio set.
fn key_light(layers: &[Value], id: &str) -> Vec<Value> {
    starter(layers, id)
        .into_iter()
        .filter(|a| a["operation"] == "add_light")
        .collect()
}

/// The first 3D model in a composition with no 3D layers yet arrives lit:
/// a clear sky, a key softbox, and a floor (when no 2D layers are present).
/// Once the composition already contains any 3D layer (model, light, camera,
/// or world), importing another 3D model adds nothing extra.
pub fn starter(layers: &[Value], id: &str) -> Vec<Value> {
    let has_3d = layers.iter().any(|l| {
        schema::role(l).is_some()
            || fields::environment(&l["d"]["data"]) == Some("world")
    });
    if has_3d {
        return vec![];
    }
    // Among 2D layers the 3D layer composites in stack order over a clear
    // background, as a 3D layer does in After Effects (and v1.2): the sky
    // lights it without being seen and there is no floor. The seamless set
    // is for a composition that is only 3D.
    let flat = layers
        .iter()
        .any(|l| schema::role(l).is_none() && l["type"] != "audio");
    let mut set = vec![
        json!({"operation":"set_world","id":format!("{id}w"),"world":{"mode":"sky","preset":"clear-noon","p":{"elevation":35,"intensity":0.6,"sunIntensity":0.5,"haze":3}}}),
        json!({"operation":"add_light","id":format!("{id}k"),"name":"Key","light":{"type":"area","p":{
            "x":-2.6,"y":3.4,"z":3.2,"targetX":0,"targetY":0.3,"targetZ":0,"width":2.4,"height":1.6,"intensity":9}}}),
        // A real floor under the object's base for its contact shadow and a
        // soft reflection (the renderer's shadow catcher draws a black void
        // for now; see the port doc).
        json!({"operation":"add_object","id":format!("{id}f"),"name":"Floor","object":{
            "source":{"primitive":"plane","parameters":{"width":200,"height":200}},
            "p":{"y":-0.5,"rx":-90},
            "material":{"p":{"color":"#8A8781","roughness":0.32,"metalness":0}}}}),
    ];
    if flat {
        set.truncate(2);
        set[0]["world"]["p"]["visible"] = json!(false);
    }
    set
}

/// Light for extruded artwork in an unlit composition: the soft sky as
/// lighting only, so the design's own background stays, and a key light up
/// and to the left. Nothing when the composition already has light.
fn artwork_lights(layers: &[Value], id: &str) -> Vec<Value> {
    let mut out = starter(layers, id);
    out.truncate(2);
    if let Some(world) = out.first_mut() {
        world["world"]["p"]["visible"] = json!(false);
        world["world"]["p"]["intensity"] = json!(0.8);
    }
    out
}

/// Import 3D Model…: one model layer per imported model asset, in one Undo
/// step. `assets` pairs each asset ID with a fresh layer ID from the host.
/// Imported glTF/FBX keep their own materials; OBJ starts on the Studio
/// material, as the kernel's import does.
pub fn add_models(
    p: &Published,
    time: f64,
    assets: &[(String, String)],
) -> Result<(String, Vec<Command>, Vec<String>)> {
    let root = p.snapshot.root().ok_or_else(|| invalid("No project"))?;
    let mut commands = vec![];
    let mut names = vec![];
    let mut select = vec![];
    for (asset, layer) in assets {
        let record = root.get("assets").and_then(|assets| assets.get(asset));
        let text = |key| record.and_then(|record| record.get(key)).and_then(node_str);
        if text("kind") != Some("model") {
            continue;
        }
        let file = text("name").unwrap_or("3D Model");
        let obj = text("format").map_or_else(
            || file.to_ascii_lowercase().ends_with(".obj"),
            |format| format == "obj",
        );
        // The layer is named for the model, not its file: "Bottle".
        let name = std::path::Path::new(file)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(file)
            .to_string();
        commands.push(scene(
            p,
            time,
            json!({"operation":"add_object","id":layer,"name":name,
                "object":{"source":{"assetId":asset},"useSourceMaterials":!obj}}),
        ));
        names.push(name);
        select.push(layer.clone());
    }
    // The first model in an unlit composition arrives lit, as a first shape
    // does: a soft sky, a key softbox and a floor for its contact shadow.
    if let Some(first) = select.first() {
        let comp = composition(p)?;
        let layers = setup_layers(comp)?;
        for args in starter(&layers, first) {
            commands.push(scene(p, time, args));
        }
    }
    let label = match names.as_slice() {
        [] => return Err(invalid("No 3D models were imported")),
        [one] => format!("Import {one}"),
        many => format!("Import {} 3D Models", many.len()),
    };
    Ok((label, commands, select))
}

/// Scatter's Object and Surface choices: the composition's models (a hidden
/// scatter source reads as itself), and for Surface also terrains. The
/// scatter layer itself is never a choice.
pub fn scatter_options(p: &Published, scatter: &str, key: &str) -> Result<Vec<Value>> {
    let comp = composition(p)?;
    let mut out = vec![];
    for l in pm_kernel::model::layers_of(comp) {
        let id = l.get("id").and_then(node_str);
        if pm_scene3d::layer_role(l) != Some(Role::Object) || id == Some(scatter) {
            continue;
        }
        let env = environment_node(l);
        let ok = match key {
            "model" => env.is_none(),
            _ => env.is_none() || env == Some("terrain"),
        };
        if ok {
            let name = l.get("name").and_then(node_str).unwrap_or("Model");
            out.push(json!({"v":id,"label":name.trim_end_matches(" Source")}));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod landscape_fog_tests {
    use super::*;
    fn world(p: Value) -> Value {
        json!({"id":"w1","d":{"data":{"object":{"world":{"mode":"sky","preset":"clear-noon","p":p}}}}})
    }
    #[test]
    fn a_default_world_gets_the_landscape_fog_shape_once() {
        let op = landscape_fog(&[world(json!({"elevation":45}))]).unwrap();
        assert_eq!(op["operation"], "set_world");
        assert_eq!(op["id"], "w1");
        assert_eq!(op["world"]["p"]["fogHeightFalloff"], 0.06);
        assert_eq!(op["world"]["p"]["fogDistance"], 400.);
        assert!(op["world"].get("preset").is_none(), "the sky the user chose stays");
        // A shape the user (or an earlier terrain) set is left alone.
        assert!(landscape_fog(&[world(json!({"fogDistance":50}))]).is_none());
        // Stored defaults (every channel is materialised) still count as untouched.
        let stored = json!({"fogDistance":{"expr":null,"kf":[],"v":10000},"fogHeightFalloff":{"expr":null,"kf":[],"v":0}});
        assert!(landscape_fog(&[world(stored)]).is_some());
        let keyed = json!({"fogDistance":{"expr":null,"kf":[[0,10000]],"v":10000}});
        assert!(landscape_fog(&[world(keyed)]).is_none());
        assert!(landscape_fog(&[world(json!({"fogDensity":0.003}))]).is_none());
        assert!(landscape_fog(&[world(json!({"fogBaseHeight":3}))]).is_none());
        assert!(landscape_fog(&[]).is_none());
        // A new landscape sky carries the shape from the start.
        let sky = landscape_sky(&[], "t1").unwrap();
        assert_eq!(sky["world"]["p"]["fogHeightFalloff"], 0.06);
    }
}

#[cfg(test)]
mod model_part_tests {
    use super::*;

    #[test]
    fn an_active_part_belongs_to_its_layer() {
        let pm_kernel::SelectionCall::Channel(channel) = select_part("chair", Some("0_1")).unwrap()
        else {
            panic!("part selection channel");
        };
        let selection = |layer: &str| pm_kernel::Selection::from_parts(
            vec![layer.into()], vec![], channel.clone(),
        );
        assert_eq!(active_part(&selection("chair")), Some(("chair", "0_1")));
        assert_eq!(active_part(&selection("desk")), None);
        assert!(select_part("chair", Some("0_01")).is_err());
    }

    #[test]
    fn first_part_drag_survives_replacement_and_undo() {
        use pm_kernel::{Call, Caller, GestureCall, KernelActor, KernelConfig, OpenSource, Reply, Request, WriteBody};
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = "canoe-test";
        let root = json!({"id":project,"name":"Lake","compId":"c","w":640,"h":360,
            "fps":30,"dur":5,"assets":{},"comps":{},"layers":[]});
        kernel.open(project, OpenSource::Untitled(to_model(&root))).wait().unwrap().unwrap();
        let call = |call: Call| {
            let ack = kernel.call(project, Request::new(Caller::native(), call)).wait().unwrap().unwrap();
            assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
            ack.reply
        };
        let read = || kernel.published(project).unwrap();
        call(Call::Transact { label: None, expected_revision: None,
            body: WriteBody::Commands(vec![scene(&read(), 0., json!({
                "operation":"add_object","id":"lake","object":{"source":{"assetId":"asset"}}
            }))]) });
        call(pm_kernel::SelectionCall::Layers { ids:vec!["lake".into()], add:false }.into());
        let part = || selected(&read()).unwrap()["d"]["data"]["object"]["parts"]["14"].clone();
        for inspector in [false, true] {
            assert!(part().is_null());
            let Reply::Gesture(gesture) = call(GestureCall::Begin { label:"Move Canoe".into() }.into())
                else { panic!("missing drag gesture") };
            for y in [0.25, -0.5, 1.25] {
                let edits = if inspector {
                    part_control(&read(), 0., "14", "y", "Canoe", json!(y)).unwrap().1
                } else {
                    part_commands(&read(), 0., "lake", "14", "Canoe", &json!({"y":y})).unwrap()
                };
                call(GestureCall::Step { gesture, body:WriteBody::Commands(edits), replace:true }.into());
                assert_eq!(part()["p"]["y"]["v"], y);
            }
            call(GestureCall::Commit { gesture }.into());
            assert_eq!(part()["p"]["y"]["v"], 1.25);
            call(pm_kernel::HistoryCall::Undo.into());
            assert!(part().is_null());
        }
    }

    #[test]
    fn a_part_command_can_be_keyframed_and_undone() {
        use pm_kernel::{Call, Caller, KernelActor, KernelConfig, OpenSource, Reply, Request, WriteBody};
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = "part-test";
        let root = json!({"id":project,"name":"Part test","compId":"c","w":640,"h":360,
            "fps":30,"dur":5,"assets":{},"comps":{},"layers":[]});
        kernel.open(project, OpenSource::Untitled(to_model(&root))).wait().unwrap().unwrap();
        let call = |call: Call| {
            let ack = kernel.call(project, Request::new(Caller::native(), call)).wait().unwrap().unwrap();
            assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
        };
        let transact = |commands| call(Call::Transact { label: None, expected_revision: None,
            body: WriteBody::Commands(commands) });
        let read = || kernel.published(project).unwrap();
        transact(vec![scene(&read(), 0., json!({
            "operation":"add_object","id":"chair","object":{"source":{"assetId":"asset"}}
        }))]);
        call(pm_kernel::SelectionCall::Layers { ids:vec!["chair".into()], add:false }.into());

        let mut edits = part_commands(&read(), 0., "chair", "0_1", "Seat", &json!({"x":2})).unwrap();
        edits.push(pm_kernel::KeyframeCommand::Toggle {
            layer_id: "chair".into(), channel: "pt.0_1.x".into(), time: 0.,
            key_id: pm_kernel::new_id("kf"), value: None,
        }.into());
        transact(edits);
        transact(commands(&read(), 1., "3d.part.0_1.x", json!(6)).unwrap().1);

        let x = |time| {
            let p = read();
            let scene = pm_kernel::commands::scene3d::resolve_scene(
                &p.snapshot, p.snapshot.open_comp().as_deref(), time,
            ).unwrap();
            scene.scene["objects"].as_array().unwrap().iter()
                .find(|object| object["id"] == "chair").unwrap()["parts"]["0_1"]["p"]["x"]["v"]
                .as_f64().unwrap()
        };
        assert_eq!(x(0.), 2.);
        assert_eq!(x(0.5), 4.);
        assert_eq!(x(1.), 6.);
        call(pm_kernel::HistoryCall::Undo.into());
        assert_eq!(x(1.), 2.);
    }

    fn with_camera(
        run: impl FnOnce(&dyn Fn() -> std::sync::Arc<Published>, &dyn Fn(Vec<Command>)),
    ) {
        use pm_kernel::{
            Call, Caller, KernelActor, KernelConfig, OpenSource, Reply, Request, WriteBody,
        };
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let project = "fly-camera-exact";
        let root = json!({
            "id": project,
            "name": "Fly exact",
            "compId": "c",
            "w": 1920,
            "h": 1080,
            "fps": 30,
            "dur": 5,
            "assets": {},
            "comps": {},
            "layers": []
        });
        kernel
            .open(project, OpenSource::Untitled(to_model(&root)))
            .wait()
            .unwrap()
            .unwrap();
        let transact = |commands| {
            let ack = kernel
                .call(
                    project,
                    Request::new(
                        Caller::native(),
                        Call::Transact {
                            label: None,
                            expected_revision: None,
                            body: WriteBody::Commands(commands),
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            assert!(!matches!(ack.reply, Reply::Throw(_)), "{:?}", ack.reply);
        };
        let read = || kernel.published(project).unwrap();
        transact(vec![scene(
            &read(),
            0.,
            json!({"operation":"add_camera","id":"cam"}),
        )]);
        run(&read, &transact);
    }

    #[test]
    fn shot_rotation_respects_a_rotated_parent_and_separate_orientation() {
        use pm_scene3d::navigation::Pose;
        let pose = Pose {
            position: [0.; 3],
            target: camera_forward([-12., 15., 0.]),
            roll: 31.,
            zoom: 1.,
            ortho: false,
        };
        let inverse = pm_eval::space3d::rotation(1, -40.);
        let angles = shot_rotation(
            pose,
            |v| pm_scene3d::render::gltf::math::apply(&inverse, v),
            [0., 0., 31.],
            [-10., -25., 0.],
        )
        .unwrap();
        for (a, b) in angles.into_iter().zip([-12., -25., 0.]) {
            assert!((a - b).abs() < 1e-6, "{angles:?}");
        }
    }

    #[test]
    fn shot_rotation_preserves_authored_turns_across_gimbal_lock() {
        use pm_scene3d::navigation::Pose;
        for yaw in [89.99_f64, 90., 90.01, -89.99, -90., -90.01, 179., 181.] {
            let (sin, cos) = yaw.to_radians().sin_cos();
            let pose = Pose {
                position: [0.; 3],
                target: [-sin, 0., -cos],
                roll: 0.,
                zoom: 1.,
                ortho: false,
            };
            // A second full turn and a half turn on Z are part of the animation.
            let current = [-180., 540. - yaw + 0.5, 180.];
            let angles = shot_rotation(pose, |v| v, [0.; 3], current).unwrap();
            for (a, b) in angles.into_iter().zip([-180., 540. - yaw, 180.]) {
                assert!((a - b).abs() < 1e-6, "{yaw}: {angles:?}");
            }
        }
    }

    #[test]
    fn zoom_and_orbit_keep_the_preview_on_a_camera_with_180_degree_z_rotation() {
        use pm_scene3d::navigation::{dolly, dot, orbit};
        with_camera(|read, transact| {
            let mut setup = vec![scene(
                &read(),
                0.,
                json!({"operation":"set_camera","target":"cam","patch":{"autoOrient":"off"}}),
            )];
            for (key, value) in [
                ("rotation.x", -163.643),
                ("rotation.y", 63.129),
                ("rotation", 180.),
            ] {
                let mut set = pm_kernel::commands::properties::SetProperty::new(
                    "cam",
                    key,
                    to_model(&json!(value)),
                    0.,
                );
                set.preserve_hand_edits = false;
                setup.push(pm_kernel::PropertyCommand::Set(set).into());
            }
            transact(setup);
            let shot = || {
                let p = read();
                let resolved = pm_kernel::commands::scene3d::resolve_scene(
                    &p.snapshot,
                    p.snapshot.open_comp().as_deref(),
                    0.,
                )
                .unwrap();
                crate::viewport::eye_of(&resolved, 1920., 1080.)
            };
            let eye = shot();
            let zoomed = dolly(eye.pose, 110., eye.lens);
            let turned = orbit(zoomed, 14., -8.);
            for preview in [zoomed, turned] {
                let (_, commands) = fly_camera(&read(), 0., shot().pose, preview).unwrap();
                if preview == zoomed {
                    assert_eq!(commands.len(), 3, "a dolly should only write position");
                }
                transact(commands);
                let actual = shot().pose;
                let (forward, _, up) = crate::viewport::basis(actual);
                let (want_forward, _, want_up) = crate::viewport::basis(preview);
                assert!(
                    dot(forward, want_forward) > 0.999999,
                    "{actual:?} vs {preview:?}"
                );
                assert!(dot(up, want_up) > 0.999999, "{actual:?} vs {preview:?}");
                let p = read();
                let layer = layer_json(first_camera(composition(&p).unwrap()).unwrap()).unwrap();
                let (_, angles, _) = camera_channels(&p, 0., &layer).unwrap();
                for (a, b) in angles.into_iter().zip([-163.643, 63.129, 180.]) {
                    assert!((a - b).abs() < 10., "rotation jumped to {angles:?}");
                }
            }
        });
    }

    #[test]
    fn fly_camera_lands_on_exact_pose_despite_stale_from_and_rotation_offset() {
        use pm_scene3d::navigation::Pose;
        with_camera(|read, transact| {
            // Introduce a non-zero rotation.y (like real user projects) on a two-node
            // camera, plus pass a completely stale `from` pose to `fly_camera`.
            let mut set_ry = pm_kernel::commands::properties::SetProperty::new(
                "cam",
                "rotation.y",
                to_model(&json!(0.375)),
                0.,
            );
            set_ry.preserve_hand_edits = false;
            transact(vec![pm_kernel::PropertyCommand::Set(set_ry).into()]);

            let stale_from = Pose {
                position: [99., -42., 18.],
                target: [-50., 20., 12.],
                roll: 0.,
                zoom: 1.,
                ortho: false,
            };
            let to = Pose {
                position: [-0.268, 1.15, 4.82],
                target: [3.32, 0.45, -1.2],
                roll: 0.,
                zoom: 1.,
                ortho: false,
            };
            let (_, cmds) = fly_camera(&read(), 0., stale_from, to).unwrap();
            transact(cmds);

            let p = read();
            let resolved = pm_kernel::commands::scene3d::resolve_scene(
                &p.snapshot,
                p.snapshot.open_comp().as_deref(),
                0.,
            )
            .unwrap();
            let pos = resolved.camera_position.unwrap();
            let target = resolved.targets["cam"];
            let unit = |a: [f64; 3], b: [f64; 3]| {
                let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                [d[0] / l, d[1] / l, d[2] / l]
            };
            let got_dir = unit(pos, target);
            let want_dir = unit(to.position, to.target);
            for i in 0..3 {
                assert!(
                    (pos[i] - to.position[i]).abs() < 1e-6,
                    "pos[{i}]: {pos:?} vs {:?}",
                    to.position
                );
                assert!(
                    (got_dir[i] - want_dir[i]).abs() < 1e-6,
                    "dir[{i}]: {got_dir:?} vs {want_dir:?}"
                );
            }
        });
    }
}
