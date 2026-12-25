//! Renderer-independent scene assembly and Studio's compound document edits.
use crate::{
    Error, Result, fail,
    navigation::*,
    operations::{self, Action, Plan},
    schema::{self, Role},
};
use serde_json::{Value, json};
// Kept explicit at the kernel boundary; fields are the stored add-layer contract.
#[allow(clippy::too_many_arguments)]
pub fn new_layer(
    comp: &Value,
    id: &str,
    name: &str,
    role: Role,
    data: Value,
    properties: Value,
    visible: bool,
    parent: Option<String>,
    time: f64,
) -> Result<Value> {
    let position = match role {
        Role::Object => [0., 0., 0.],
        Role::Light => [-3., 5., 4.],
        Role::Camera => [0., 0., 6.],
    };
    let mut p = json!({});
    for (alias, path) in schema::TRANSFORMS {
        let value = properties.get(*path).cloned().unwrap_or_else(|| {
            json!(match *alias {
                "x" => position[0],
                "y" => position[1],
                "z" => position[2],
                "sx" | "sy" | "sz" => 100.,
                _ => 0.,
            })
        });
        p[*path] = if value.is_object() {
            value
        } else {
            schema::channel(value)
        };
    }
    for (k, v) in [
        ("anchor.x", 0.),
        ("anchor.y", 0.),
        ("anchor.z", 0.),
        ("orientation.x", 0.),
        ("orientation.y", 0.),
        ("orientation.z", 0.),
        ("opacity", 100.),
        ("skew", 0.),
    ] {
        p[k] = schema::channel(json!(v));
    }
    for (key, value) in properties
        .as_object()
        .ok_or_else(|| Error("Invalid native properties".into()))?
    {
        if !p.as_object().unwrap().contains_key(key) {
            return fail(format!("Unknown native 3D property: {key}"));
        }
        if !schema::TRANSFORMS.iter().any(|(_, path)| *path == key) {
            p[key] = if value.is_object() {
                value.clone()
            } else {
                schema::channel(value.clone())
            };
        }
    }
    let fps = comp["fps"]
        .as_f64()
        .filter(|x| x.is_finite() && *x > 0.)
        .unwrap_or(30.);
    let from = (time * fps).round() / fps;
    Ok(
        json!({"id":id,"name":name,"type":"extension","threeD":true,"from":from,"dur":(comp["dur"].as_f64().unwrap_or(5.)-from).max(0.1),"on":visible,"lock":false,"solo":false,"shy":false,"parent":parent,"blend":"normal","mblur":false,"p":p,"fx":[],"masks":[],"d":{"definition":role.definition(),"version":1,"w":comp["w"].as_f64().unwrap_or(1920.),"h":comp["h"].as_f64().unwrap_or(1080.),"params":{},"data":schema::layer_data(role,data)?}}),
    )
}
/// Evaluators must resolve expressions and keys using the document's own time
/// semantics. Errors are surfaced; no capability is inferred from a fallback.
pub trait Evaluator {
    fn value(&mut self, layer: &Value, path: &str, channel: &Value, time: f64) -> Result<Value>;
    fn active(&mut self, layer: &Value, time: f64) -> Result<bool>;
}
pub struct StaticEvaluator;
impl Evaluator for StaticEvaluator {
    fn value(&mut self, _: &Value, _: &str, c: &Value, _: f64) -> Result<Value> {
        if c["kf"].as_array().is_some_and(|a| !a.is_empty())
            || c["expr"].as_str().is_some_and(|s| !s.is_empty())
        {
            return fail("An evaluator is required for animated 3D channels");
        }
        Ok(c["v"].clone())
    }
    fn active(&mut self, l: &Value, t: f64) -> Result<bool> {
        let from = l["from"].as_f64().unwrap_or(0.);
        Ok(l["on"] != false && t >= from && t < from + l["dur"].as_f64().unwrap_or(f64::INFINITY))
    }
}
/// Active scatters retain hidden model/surface resources. Resource evaluation
/// ignores their visibility switch, while preserving the source's time range.
fn scatter_sources(
    layers: &[Value],
    time: f64,
    ev: &mut impl Evaluator,
) -> Result<std::collections::HashSet<String>> {
    let mut ids = std::collections::HashSet::new();
    for l in layers {
        let object = &l["d"]["data"]["object"];
        if let Some(code) = crate::code::of(object).filter(|c| c.contains("layer"))
            && ev.active(l, time)?
        {
            for name in pm_code3d::layers(code) {
                let named = layers.iter().find(|l| l["id"] == *name || l["name"] == *name);
                ids.extend(named.and_then(|l| l["id"].as_str()).map(str::to_owned));
            }
        }
        let scatter = &object["scatter"];
        if schema::role(l) == Some(Role::Object) && scatter.is_object() && ev.active(l, time)? {
            for key in ["model", "surface"] {
                if let Some(id) = scatter[key].as_str() {
                    ids.insert(id.to_owned());
                }
            }
        }
    }
    Ok(ids)
}
fn source_in_range(l: &Value, time: f64) -> bool {
    let from = l["from"].as_f64().unwrap_or(0.);
    time >= from && time < from + l["dur"].as_f64().unwrap_or(f64::INFINITY)
}
pub fn composition(comp: &Value, time: f64, ev: &mut impl Evaluator) -> Result<Value> {
    if !time.is_finite() {
        return fail("Invalid composition time");
    }
    let mut scene = schema::parse_scene(json!({}))?;
    let mut objects = vec![];
    let mut lights = vec![];
    let mut camera_set = false;
    let layers = comp["layers"]
        .as_array()
        .ok_or_else(|| Error("Composition has no layers".into()))?;
    let sources = scatter_sources(layers, time, ev)?;
    for l in layers {
        let Some(role) = schema::role(l) else {
            continue;
        };
        let visible = ev.active(l, time)?;
        if !(visible
            || role == Role::Object
                && sources.contains(l["id"].as_str().unwrap_or(""))
                && source_in_range(l, time))
        {
            continue;
        }
        let normalized;
        let data = if l["d"]
            .get("_pm_normalized")
            .and_then(Value::as_bool)
            == Some(true)
        {
            &l["d"]["data"]
        } else {
            normalized = schema::layer_data(role, l["d"]["data"].clone())?;
            &normalized
        };
        let mut trans = json!({});
        for (alias, path) in schema::TRANSFORMS {
            let fallback;
            let c = if let Some(channel) = l["p"].get(*path) {
                channel
            } else {
                fallback = schema::channel(json!(if alias.starts_with('s') { 100. } else { 0. }));
                &fallback
            };
            let mut value = ev
                .value(l, path, c, time)?
                .as_f64()
                .ok_or_else(|| Error("Non-numeric transform".into()))?;
            if alias.starts_with('s') {
                value /= 100.;
            }
            let orientation = match *alias {
                "rx" => Some("orientation.x"),
                "ry" => Some("orientation.y"),
                "rz" => Some("orientation.z"),
                _ => None,
            };
            if let Some(p) = orientation {
                if let Some(c) = l["p"].get(p) {
                    value += ev
                        .value(l, p, c, time)?
                        .as_f64()
                        .ok_or_else(|| Error("Non-numeric orientation".into()))?;
                }
            }
            trans[*alias] = json!(value);
        }
        let mut eval_p = |p: &Value, prefix: &str| -> Result<Value> {
            let mut out = json!({});
            for (k, c) in p
                .as_object()
                .ok_or_else(|| Error("Missing properties".into()))?
            {
                out[k] = ev.value(l, &format!("{prefix}.{k}"), c, time)?;
            }
            Ok(out)
        };
        // Evaluate the stored channels, not the copies that receive results.
        // An evaluator can then recognize a channel it has already prepared.
        match role {
            Role::Object => {
                let stored = &data["object"];
                let mut o = stored.clone();
                o["id"] = l["id"].clone();
                o["name"] = l["name"].clone();
                o["parent"] = l["parent"].clone();
                o["p"] = trans;
                if !visible {
                    o["p"]["visible"] = json!(false);
                }
                o["material"]["p"] = eval_p(&stored["material"]["p"], "m")?;
                for kind in crate::contract::GROUPS {
                    if o.get(*kind).is_some() {
                        o[*kind]["p"] = eval_p(&stored[*kind]["p"], kind)?;
                    }
                }
                if let Some(regions) = o["terrain"]["regions"].as_array().cloned() {
                    for (i, region) in regions.iter().enumerate() {
                        o["terrain"]["regions"][i]["p"] =
                            eval_p(&region["p"], &format!("terrain.region{i}"))?;
                    }
                }
                for key in ["materialProperties", "sourceMaterialProperties", "parts"] {
                    if let Some(entries) = o.get(key).and_then(Value::as_object).cloned() {
                        for (k, v) in entries {
                            if key == "materialProperties" {
                                o[key][&k] = eval_p(&json!({&k:v}), "mi")?[&k].clone();
                            } else if key == "sourceMaterialProperties" {
                                for (field, ch) in v.as_object().unwrap() {
                                    o[key][&k][field] =
                                        eval_p(&json!({field:ch}), &format!("mi.{k}"))?[field]
                                            .clone();
                                }
                            } else {
                                for (field, ch) in v["p"].as_object().unwrap() {
                                    o[key][&k]["p"][field] =
                                        eval_p(&json!({field:ch}), &format!("pt.{k}"))?[field]
                                            .clone();
                                }
                            }
                        }
                    }
                }
                crate::code::clock(l, stored, time, ev, &mut o)?;
                objects.push(o);
            }
            Role::Light => {
                let mut light = data["light"].clone();
                light["id"] = l["id"].clone();
                light["name"] = l["name"].clone();
                light["p"] = eval_p(&data["light"]["p"], "light")?;
                if light.get("world").is_some() {
                    light["world"]["p"] = eval_p(&data["light"]["world"]["p"], "world")?;
                }
                for k in ["x", "y", "z"] {
                    light["p"][k] = trans[k].clone();
                }
                lights.push(light);
            }
            Role::Camera if !camera_set => {
                scene["camera"] = data["camera"].clone();
                scene["camera"]["p"] = eval_p(&data["camera"]["p"], "camera")?;
                for k in ["x", "y", "z"] {
                    scene["camera"]["p"][k] = trans[k].clone();
                }
                scene["environment"] = data["environment"].clone();
                scene["environment"]["p"] = eval_p(&data["environment"]["p"], "environment")?;
                camera_set = true;
            }
            _ => {}
        }
    }
    let ids = objects
        .iter()
        .filter_map(|o| o["id"].as_str().map(str::to_owned))
        .collect::<std::collections::HashSet<_>>();
    for o in &mut objects {
        if !o["parent"].as_str().is_some_and(|p| ids.contains(p)) {
            o["parent"] = Value::Null;
        }
    }
    // Keep legacy unlit scenes' studio sun, but an authored World already
    // defines the lighting (including an intentionally dark/zero-intensity
    // World). Its background visibility does not disable its illumination.
    let world_lighting = objects.iter().any(|o| {
        o["p"]["visible"] != false
            && (matches!(o["world"]["mode"].as_str(), Some("sky" | "hdri"))
                || crate::code::of(o).is_some_and(pm_code3d::paints_sky))
    });
    if lights.is_empty() && !world_lighting {
        let mut id = "default_sun".to_string();
        while ids.contains(&id) {
            id.push('x');
        }
        lights.push(json!({"id":id,"type":"sun"}));
    }
    scene["objects"] = Value::Array(objects);
    scene["lights"] = Value::Array(lights);
    let mut resolved = schema::parse_scene(scene)?;
    let mut extrusions=vec![];
    for layer in layers {
        if layer["d"].get("extrusion").is_none() || !crate::extrusion::eligible(layer){continue;}
        let mut data=crate::extrusion::parse(&layer["d"]["extrusion"])?;
        for (path,prop) in crate::extrusion::channels(layer) {
            let value=ev.value(layer,&path,prop,time)?;let parts:Vec<_>=path.split('.').collect();
            if parts[0]=="geo"{data["p"][parts[1]]=schema::channel(value);}else{data["surfaces"][parts[1]]["properties"][parts[2]]=schema::channel(value);}
        }
        extrusions.push(json!({"id":layer["id"],"name":layer["name"],"threeD":layer["threeD"],"extrusion":data}));
    }
    if !extrusions.is_empty(){resolved["extrusions"]=json!(extrusions);}
    if comp.get("studioQuality").is_some() {
        resolved["studioQuality"] = crate::quality::get(comp)?;
    }
    Ok(resolved)
}
pub fn presets() -> Value {
    serde_json::from_str(include_str!("material-presets.json")).expect("frozen preset data")
}
fn pos(l: &Value) -> Vec3 {
    ["position.x", "position.y", "position.z"].map(|p| l["p"][p]["v"].as_f64().unwrap_or(0.))
}
// A thin lens focuses on a plane perpendicular to the optical axis.
/// Signed axial distance to a point in front of the camera.
pub fn focus_depth(eye: Vec3, aim: Vec3, point: Vec3) -> Option<f64> {
    let depth = dot(sub(point, eye), normalize(sub(aim, eye)));
    (depth.is_finite() && depth > 0.).then_some(depth)
}
fn target(l: &Value) -> Vec3 {
    let role = schema::role(l).unwrap();
    ["targetX", "targetY", "targetZ"].map(|p| {
        l["d"]["data"][role.key()]["p"][p]["v"]
            .as_f64()
            .unwrap_or(0.)
    })
}
/// The model a light preset lights: the chosen one, else the first model.
fn product_for<'a>(layers: &'a [Value], chosen: Option<&'a Value>) -> Result<&'a Value> {
    chosen
        .filter(|l| schema::role(l) == Some(Role::Object))
        // An imported model first, else any object that is not the sky.
        .or_else(|| layers.iter().find(|l| crate::part_material::is_model(l)))
        .or_else(|| {
            layers.iter().find(|l| {
                schema::role(l) == Some(Role::Object) && l["d"]["data"]["object"]["world"].is_null()
            })
        })
        .ok_or_else(|| Error("Add a model first".into()))
}
/// A model's centre and radius: its evaluated bounds when loaded, else its
/// position and a unit-sized product (imported models are normalised to about
/// one unit) times its largest scale, so presets also work headless.
fn product_frame(comp: &Value, l: &Value) -> (Vec3, f64) {
    if let Some(b) = l["id"].as_str().and_then(|id| box_for(comp, id).ok()) {
        let c = b.center();
        let r = (length(sub(b.max, b.min)) / 2.).max(1e-3);
        return (c, r);
    }
    let scale = ["scale.x", "scale.y", "scale.z"]
        .map(|k| l["p"][k]["v"].as_f64().unwrap_or(100.).abs() / 100.)
        .into_iter()
        .fold(0., f64::max)
        .max(0.01);
    (pos(l), 0.6 * scale)
}
fn scalar(args: &Value, k: &str, f: f64) -> Result<f64> {
    match args.get(k) {
        None => Ok(f),
        Some(v) => v
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| Error(format!("Invalid {k}"))),
    }
}
fn vec3(v: &Value) -> Result<Vec3> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| Error("Expected [x,y,z]".into()))?;
    Ok([
        scalar(&json!({"v":a[0]}), "v", 0.)?,
        scalar(&json!({"v":a[1]}), "v", 0.)?,
        scalar(&json!({"v":a[2]}), "v", 0.)?,
    ])
}
fn box_for(comp: &Value, id: &str) -> Result<Bounds> {
    let a = comp["_scene3dBounds"][id]
        .as_array()
        .filter(|a| a.len() == 6)
        .ok_or_else(|| Error(format!("Evaluated geometry bounds unavailable: {id}")))?;
    let mut b = [0.; 6];
    for (i, v) in a.iter().enumerate() {
        b[i] = v
            .as_f64()
            .ok_or_else(|| Error("Invalid geometry bounds".into()))?;
    }
    let b = Bounds {
        min: [b[0], b[1], b[2]],
        max: [b[3], b[4], b[5]],
    };
    b.validate()?;
    Ok(b)
}
fn union(boxes: impl Iterator<Item = Result<Bounds>>) -> Result<Bounds> {
    let mut out: Option<Bounds> = None;
    for b in boxes {
        let b = b?;
        out = Some(match out {
            None => b,
            Some(a) => Bounds {
                min: std::array::from_fn(|i| a.min[i].min(b.min[i])),
                max: std::array::from_fn(|i| a.max[i].max(b.max[i])),
            },
        });
    }
    out.ok_or_else(|| Error("Add a model first".into()))
}
pub const DEFAULT_SHOT_DURATION: f64 = 4.;

pub(crate) fn studio_plan(
    comp: &Value,
    args: &Value,
    selection: &[String],
    uid: &mut impl FnMut(&str) -> String,
) -> Result<Plan> {
    schema::plain(args)?;
    schema::strict(
        args,
        &[
            "operation",
            "target",
            "id",
            "name",
            "preset",
            "p",
            "at",
            "normal",
            "size",
            "intensity",
            "distance",
            "color",
            "shot",
            "start",
            "duration",
            "degrees",
            "amount",
            "from",
            "to",
            "on",
            "on_target",
            "temperature",
            "side",
        ],
    )?;
    let layers = comp["layers"]
        .as_array()
        .ok_or_else(|| Error("Composition has no layers".into()))?;
    let selected = args["target"]
        .as_str()
        .or_else(|| selection.first().map(String::as_str));
    let layer = selected.and_then(|id| layers.iter().find(|l| l["id"] == id));
    let camera = layers
        .iter()
        .find(|l| schema::role(l) == Some(Role::Camera) && l["on"] != false);
    let mut edit = |a: Value| operations::plan(comp, &a, selection, uid);
    let op = args["operation"].as_str().unwrap_or("");
    match op {
        "apply_material" => {
            let presets = presets();
            let preset = presets
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["id"] == args["preset"]);
            let mut p = preset.map(|p| p["p"].clone()).unwrap_or(json!({}));
            if preset.is_none() && args.get("p").is_none() {
                return fail("Unknown material preset");
            }
            if let Some(extra) = args.get("p") {
                for (k, v) in extra
                    .as_object()
                    .ok_or_else(|| Error("Expected material parameters".into()))?
                {
                    p[k] = v.clone();
                }
            }
            edit(
                json!({"operation":"update_object","target":selected,"patch":{"material":{"p":p}}}),
            )
        }
        "set_studio" => {
            let mut patch = json!({"shadowCatcher":args["on"]!=false});
            if let Some(c) = args.get("color") {
                patch["background"] = c.clone();
            }
            edit(json!({"operation":"set_environment","patch":patch}))
        }
        "light_highlight" => {
            let point = vec3(&args["at"])?;
            let normal = vec3(&args["normal"])?;
            let eye = camera.map(pos).unwrap_or([0., 0., 6.]);
            let distance = scalar(args, "distance", (length(sub(eye, point)) * 0.9).max(2.))?;
            let size = args.get("size").map(|_| scalar(args, "size", 0.)).transpose()?;
            let (at, size) = if camera.is_some_and(|c| c["d"]["data"]["environment"]["shadowCatcher"] == true) {
                crate::light_tool::highlight_above_floor(point, normal, eye, distance, size, 0.)?
            } else {
                (crate::light_tool::highlight_placement(point, normal, eye, distance)?, size.unwrap_or(distance * 0.6))
            };
            edit(
                json!({"operation":"add_light","name":args["name"].as_str().unwrap_or("Softbox"),"light":{"type":"area","p":{"x":at[0],"y":at[1],"z":at[2],"targetX":point[0],"targetY":point[1],"targetZ":point[2],"width":size,"height":size*0.62,"intensity":scalar(args,"intensity",6.)?,"color":args["color"].as_str().unwrap_or("#FFFFFF")}}}),
            )
        }
        "light_preset" => {
            let preset = args["preset"].as_str().unwrap_or("");
            let product = product_for(layers, layer)?;
            let (c, r) = product_frame(comp, product);
            let eye = camera.map(pos).unwrap_or([0., 0., 6.]);
            let placement = crate::light_tool::preset_placement(preset, c, r, eye)?;
            let color = match args.get("temperature") {
                Some(t) => crate::light_tool::kelvin_hex(
                    t.as_f64().ok_or_else(|| Error("Invalid temperature".into()))?,
                ),
                None => args["color"].as_str().unwrap_or("#FFFFFF").to_owned(),
            };
            let at = placement.at;
            edit(
                json!({"operation":"add_light","id":args["id"],"name":args["name"].as_str().unwrap_or(placement.name),"light":{"type":"area","p":{"x":at[0],"y":at[1],"z":at[2],"targetX":c[0],"targetY":c[1],"targetZ":c[2],"width":placement.width,"height":placement.height,"intensity":scalar(args,"intensity",placement.intensity)?,"color":color}}}),
            )
        }
        "aim_light" => {
            let l = layer
                .filter(|l| schema::role(l) == Some(Role::Light))
                .ok_or_else(|| Error("Choose a light to aim".into()))?;
            let at = match &args["at"] {
                Value::String(id) => {
                    let object = layers
                        .iter()
                        .find(|o| o["id"] == id.as_str() && schema::role(o) == Some(Role::Object))
                        .ok_or_else(|| Error("Aim at a model".into()))?;
                    product_frame(comp, object).0
                }
                v => vec3(v)?,
            };
            edit(
                json!({"operation":"update_light","target":l["id"],"patch":{"p":{"targetX":at[0],"targetY":at[1],"targetZ":at[2]}}}),
            )
        }
        "soften" => {
            let l = layer.ok_or_else(|| Error("Choose a softbox".into()))?;
            if l["d"]["data"]["light"]["type"] != "area" {
                return fail("Choose a softbox");
            }
            let k = scalar(args, "amount", 1.15)?.clamp(0.1, 10.);
            edit(
                json!({"operation":"update_light","target":selected,"patch":{"p":{"width":l["d"]["data"]["light"]["p"]["width"]["v"].as_f64().unwrap_or(2.)*k,"height":l["d"]["data"]["light"]["p"]["height"]["v"].as_f64().unwrap_or(1.2)*k}}}),
            )
        }
        "drop_to_floor" | "place_on" => {
            let l = layer
                .filter(|l| schema::role(l) == Some(Role::Object))
                .ok_or_else(|| Error("Choose a model to place".into()))?;

            let b = box_for(comp, l["id"].as_str().unwrap())?;
            let mut p = pos(l);
            let mut top = 0.;
            if op == "place_on" {
                let b2 = box_for(
                    comp,
                    args["on_target"]
                        .as_str()
                        .ok_or_else(|| Error("Choose a model to place it on".into()))?,
                )?;
                top = b2.max[1];
                p[0] += b2.center()[0] - b.center()[0];
                p[2] += b2.center()[2] - b.center()[2];
            }
            let delta = crate::geometry::parent_delta(
                comp,
                l,
                [p[0] - pos(l)[0], top - b.min[1], p[2] - pos(l)[2]],
            )?;
            p = add(pos(l), delta);
            edit(
                json!({"operation":"update_object","target":selected,"patch":{"p":{"x":p[0],"y":p[1],"z":p[2]}}}),
            )
        }
        "shot" => {
            let start = scalar(args, "start", comp["_scene3dTime"].as_f64().unwrap_or(0.))?;
            let duration = scalar(args, "duration", DEFAULT_SHOT_DURATION)?.max(0.1);
            if start < 0. || start + duration > 100000. {
                return fail("Shot outside supported time range");
            }
            let mut actions = vec![];
            let l = if args["shot"] == "turntable" {
                layer.ok_or_else(|| Error("Choose a model or group".into()))?
            } else if args["shot"] == "rack_focus" {
                layers
                    .iter()
                    .find(|l| {
                        schema::role(l) == Some(Role::Camera)
                            && l["on"] != false
                            && source_in_range(l, start)
                    })
                    .ok_or_else(|| Error("Choose a time with an active camera".into()))?
            } else {
                camera.ok_or_else(|| Error("Add a camera first".into()))?
            };
            let id = l["id"].as_str().unwrap().to_string();
            let mut keys = |path: &str, frames: Vec<(f64, f64)>| -> Result<()> {
                let from = l["from"].as_f64().unwrap_or(0.);
                let channel = schema::channel(json!(frames[0].1));
                let mut c = channel;
                c["kf"] = json!(
                    frames
                        .iter()
                        .map(|(t, v)| json!({"t":(t-from).max(0.),"v":v,"ease":"ease-in-out"}))
                        .collect::<Vec<_>>()
                );
                actions.push(Action::Channel {
                    id: id.clone(),
                    path: path.into(),
                    value: c,
                });
                Ok(())
            };
            match args["shot"].as_str() {
                Some("turntable") => {
                    if schema::role(l) != Some(Role::Object)
                        && !matches!(l["type"].as_str(), Some("group" | "null"))
                    {
                        return fail("A turntable needs a model, group, or null");
                    }
                    let from = l["p"]["rotation.y"]["v"].as_f64().unwrap_or(0.);
                    keys(
                        "rotation.y",
                        vec![
                            (start, from),
                            (start + duration, from + scalar(args, "degrees", 360.)?),
                        ],
                    )?;
                }
                Some("rack_focus") => {
                    let eye = pos(l);
                    let subject = layer
                        .filter(|subject| schema::role(subject) == Some(Role::Object))
                        .and_then(|subject| focus_depth(eye, target(l), pos(subject)));
                    let distance = length(sub(eye, target(l)));
                    let near = scalar(
                        args,
                        "from",
                        args["to"].as_f64().or(subject).unwrap_or(distance) * 0.7,
                    )?;
                    let far = scalar(args, "to", subject.unwrap_or(near * 1.6))?;
                    keys(
                        "camera.focusDistance",
                        vec![(start, near), (start + duration, far)],
                    )?;

                    // A focus track alone has no optical effect on a pinhole camera.
                    // Only supply the inspector's default blur for an unanimated,
                    // closed lens, and keep it off outside the shot.
                    let camera = &l["d"]["data"]["camera"];
                    let lens = &camera["p"];
                    let inactive = |c: &Value| {
                        c["v"].as_f64().unwrap_or(0.) == 0.
                            && c["kf"].as_array().is_none_or(Vec::is_empty)
                            && c["expr"].as_str().is_none_or(str::is_empty)
                    };
                    if camera["projection"] != "orthographic"
                        && inactive(&lens["blur"])
                        && inactive(&lens["fStop"])
                    {
                        if lens.get("blur").is_none() {
                            let mut data = l["d"]["data"].clone();
                            data["camera"]["p"]["blur"] = schema::channel(json!(0.));
                            actions.push(Action::Data {
                                id: id.clone(),
                                data,
                            });
                        }
                        let from = l["from"].as_f64().unwrap_or(0.);
                        let begin = (start - from).max(0.);
                        let end = start + duration - from;
                        let mut frames = vec![];
                        if begin > 0. {
                            frames.push(json!({"t":0.,"v":0.,"hold":true}));
                        }
                        frames.push(json!({"t":begin,"v":35.,"hold":true}));
                        frames.push(json!({"t":end,"v":0.,"hold":true}));
                        actions.push(Action::Channel {
                            id: id.clone(),
                            path: "camera.blur".into(),
                            value: json!({"v":0.,"kf":frames,"expr":null}),
                        });
                    }
                }
                Some(shot @ ("push_in" | "orbit" | "hero_tilt")) => {
                    let eye = pos(l);
                    let aim = target(l);
                    let offset = sub(eye, aim);
                    let count = if shot == "push_in" { 2 } else { 9 };
                    let mut frames = [vec![], vec![], vec![]];
                    for i in 0..count {
                        let k = i as f64 / (count - 1) as f64;
                        let v = if shot == "push_in" {
                            mul(offset, 1. - scalar(args, "amount", 0.3)? * k)
                        } else {
                            let axis = if shot == "orbit" {
                                [0., 1., 0.]
                            } else {
                                normalize(cross(offset, [0., 1., 0.]))
                            };
                            let angle = if shot == "orbit" {
                                scalar(args, "degrees", 90.)? * k
                            } else {
                                -scalar(args, "degrees", 25.)? * (1. - k)
                            }
                            .to_radians();
                            rotate(offset, axis, angle)
                        };
                        let p = add(aim, v);
                        for a in 0..3 {
                            frames[a].push((start + duration * k, p[a]));
                        }
                    }
                    for (a, path) in ["position.x", "position.y", "position.z"]
                        .iter()
                        .enumerate()
                    {
                        keys(path, frames[a].clone())?;
                    }
                }
                _ => return fail("Unknown shot"),
            }
            Ok(Plan {
                actions,
                id: Some(id),
            })
        }
        "auto_studio" => {
            let models = layers
                .iter()
                .filter(|l| schema::role(l) == Some(Role::Object))
                .collect::<Vec<_>>();
            let target=args["target"].as_str().or(args["id"].as_str());
            let models:Vec<_>=models.into_iter().filter(|l|target.is_none_or(|id|l["id"]==id)).collect();
            let b = union(
                models
                    .iter()
                    .map(|l| box_for(comp, l["id"].as_str().unwrap())),
            )?;
            let c = b.center();
            let r = b.radius().max(1e-3);
            let distance = r / (15f64.to_radians().sin()) * 1.15;
            let eye = add(c, mul(normalize([0.35, 0.55, 1.]), distance));
            let cam = json!({"p":{"x":eye[0],"y":eye[1],"z":eye[2],"targetX":c[0],"targetY":c[1],"targetZ":c[2],"fov":30}});
            let mut result = if let Some(camera) = camera {
                edit(json!({"operation":"set_camera","target":camera["id"],"patch":cam}))?
            } else {
                edit(
                    json!({"operation":"add_camera","camera":{"camera":cam,"environment":{"shadowCatcher":true}}}),
                )?
            };
            for (slot, name, az, el, power, scale) in [
                ("key", "Key softbox", -40f64, 50f64, 6., 1.4),
                ("fill", "Fill softbox", 60., 20., 2.2, 1.8),
                ("rim", "Rim strip", 150., 25., 7., 0.9),
            ] {
                let a = az.to_radians();
                let e = el.to_radians();
                let at = add(
                    c,
                    mul(
                        [a.sin() * e.cos(), e.sin(), a.cos() * e.cos()],
                        distance * 0.9,
                    ),
                );
                let props = json!({
                    "x":at[0],"y":at[1],"z":at[2],
                    "targetX":c[0],"targetY":c[1],"targetZ":c[2],
                    "width":r*2.2*scale,"height":r*if slot=="rim"{0.35}else{1.4}*scale,
                    "intensity":power
                });
                // Never commandeer an artist's light by its display name.
                let existing = layers.iter().find(|l| {
                    schema::role(l) == Some(Role::Light)
                        && l["d"]["data"]["light"]["studioSlot"] == slot
                });
                let p = if let Some(light) = existing {
                    edit(json!({"operation":"update_light","target":light["id"],
                        "patch":{"type":"area","p":props}}))?
                } else {
                    edit(json!({"operation":"add_light","name":name,
                        "light":{"type":"area","studioSlot":slot,"p":props}}))?
                };
                result.actions.extend(p.actions);
            }
            if camera.is_some() {
                result
                    .actions
                    .extend(edit(json!({"operation":"set_studio","on":true}))?.actions);
            }
            Ok(result)
        }
        "explode" => {
            let group = layer
                .filter(|l| l["type"] == "group")
                .ok_or_else(|| Error("Explode needs a group of models".into()))?;
            let group_id = group["id"].as_str().unwrap();
            let members = layers
                .iter()
                .filter(|l| {
                    schema::role(l) == Some(Role::Object)
                        && crate::geometry::descendants(l, group_id, layers)
                })
                .collect::<Vec<_>>();
            if members.is_empty() {
                return fail("Explode needs a group of models");
            }
            let b = union(
                members
                    .iter()
                    .map(|l| box_for(comp, l["id"].as_str().unwrap())),
            )?;
            let center = b.center();
            let size = length(sub(b.max, b.min)).max(1e-12);
            let amount = scalar(args, "amount", 0.5)? * size;
            let start = scalar(args, "start", comp["_scene3dTime"].as_f64().unwrap_or(0.))?;
            let end = start + scalar(args, "duration", 2.)?.max(0.1);
            if start < 0. || end > 100000. {
                return fail("Shot outside supported time range");
            }
            let mut actions = vec![];
            for l in members {
                let id = l["id"].as_str().unwrap();
                let own = box_for(comp, id)?.center();
                let offset = sub(own, center);
                let dir = if dot(offset, offset) < 1e-12 {
                    [0., 1., 0.]
                } else {
                    normalize(offset)
                };
                let delta = crate::geometry::parent_delta(comp, l, mul(dir, amount))?;
                let from = pos(l);
                let local_start = l["from"].as_f64().unwrap_or(0.);
                for (a, path) in ["position.x", "position.y", "position.z"]
                    .iter()
                    .enumerate()
                {
                    actions.push(Action::Channel{id:id.into(),path:(*path).into(),value:json!({"v":from[a],"kf":[{"t":(start-local_start).max(0.),"v":from[a],"ease":"ease-in-out"},{"t":(end-local_start).max(0.),"v":from[a]+delta[a],"ease":"ease-in-out"}],"expr":null})});
                }
            }
            Ok(Plan {
                actions,
                id: Some(group_id.into()),
            })
        }
        _ => fail("Unknown Studio operation"),
    }
}
fn rotate(v: Vec3, axis: Vec3, a: f64) -> Vec3 {
    add(
        add(mul(v, a.cos()), mul(cross(axis, v), a.sin())),
        mul(axis, dot(axis, v) * (1. - a.cos())),
    )
}
/// Evaluated world data is supplied by the same native evaluator that owns
/// normal layer transforms. The renderer must not apply scene parents again.
pub trait WorldEvaluator: Evaluator {
    fn world(&mut self, layer: &Value, time: f64) -> Result<[f64; 16]>;
    fn parent(&mut self, layer: &Value, time: f64) -> Result<[f64; 16]>;
    fn opacity(&mut self, layer: &Value, time: f64) -> Result<f64>;
}
/// A model's inline mesh, kept out of the scene JSON that is copied, checked
/// and evaluated for every frame. The document node is immutable and shared.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedMesh {
    /// Identifies the mesh by content, for geometry caches.
    pub key: std::sync::Arc<str>,
    pub vertices: usize,
    pub source: pm_model::Node,
}
/// Shared meshes by layer ID.
pub type SharedMeshes = std::collections::BTreeMap<String, SharedMesh>;
impl SharedMesh {
    /// Validates and identifies an inline mesh source once.
    pub fn identify(source: &Value) -> Result<(std::sync::Arc<str>, usize)> {
        use sha2::{Digest, Sha256};
        struct Hasher(Sha256);
        impl std::io::Write for Hasher {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        schema::plain(source)?;
        let vertices = schema::source(source)?;
        let mut writer = std::io::BufWriter::with_capacity(1 << 16, Hasher(Sha256::new()));
        serde_json::to_writer(&mut writer, source).map_err(|e| Error(e.to_string()))?;
        let hash = writer.into_inner().map_err(|e| Error(e.to_string()))?.0.finalize();
        Ok((format!("mesh:{hash:x}").into(), vertices))
    }
    /// Holds the mesh's place while a scene is evaluated. It has no vertices
    /// of its own; `resolve_shared` counts the shared ones.
    pub fn stand_in() -> Value {
        json!({"assetId":"shared-mesh"})
    }
}
// `parse_scene`'s own budget and message.
const MAX_VERTICES: usize = 500_000;
const VERTEX_ERROR: &str = "3D scene exceeds the geometry budget";
/// The scene's vertex budget, including the meshes `parse_scene` did not see.
fn check_shared_vertices(objects: &[Value], meshes: &SharedMeshes) -> Result<()> {
    let mut total = 0usize;
    for o in objects {
        total += if let Some(mesh) = o["id"].as_str().and_then(|id| meshes.get(id)) {
            mesh.vertices
        } else if o.get("terrain").is_some() {
            let r = o["terrain"]["p"]["resolution"]["v"].as_f64().unwrap_or(64.).round() as usize;
            (r + 1) * (r + 1)
        } else if ["world", "fog", "scatter"].iter().any(|k| o.get(k).is_some()) {
            0
        } else {
            schema::source(&o["source"])?
        };
    }
    if total > MAX_VERTICES {
        return fail(VERTEX_ERROR);
    }
    Ok(())
}
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ResolvedScene {
    pub scene: Value,
    /// Meshes whose `source` in `scene` is only `{"mesh":{"shared":key}}`.
    #[serde(skip)]
    pub meshes: std::sync::Arc<SharedMeshes>,
    pub model_worlds: std::collections::BTreeMap<String, [f64; 16]>,
    pub light_worlds: std::collections::BTreeMap<String, [f64; 16]>,
    pub null_worlds: std::collections::BTreeMap<String, [f64; 16]>,
    pub parent_worlds: std::collections::BTreeMap<String, [f64; 16]>,
    pub targets: std::collections::BTreeMap<String, Vec3>,
    pub opacities: std::collections::BTreeMap<String, f64>,
    pub occludes: std::collections::BTreeMap<String, bool>,
    pub camera_id: Option<String>,
    pub camera_position: Option<Vec3>,
    pub camera_up: Option<Vec3>,
}
impl ResolvedScene {
    /// Depth of a model's origin in the evaluated shot camera, including parenting.
    pub fn model_focus_depth(&self, model: &str) -> Option<f64> {
        let eye = self.camera_position?;
        let aim = *self.targets.get(self.camera_id.as_ref()?)?;
        let point = pm_geom3d::gltf::math::apply(self.model_worlds.get(model)?, [0.; 3]);
        focus_depth(eye, aim, point)
    }
}
pub fn resolve(comp: &Value, time: f64, ev: &mut impl WorldEvaluator) -> Result<ResolvedScene> {
    resolve_shared(comp, &Default::default(), time, ev)
}
/// [`resolve`] for a composition whose `meshes` hold [`SharedMesh::stand_in`].
pub fn resolve_shared(
    comp: &Value,
    meshes: &std::sync::Arc<SharedMeshes>,
    time: f64,
    ev: &mut impl WorldEvaluator,
) -> Result<ResolvedScene> {
    use pm_geom3d::gltf::math;
    let mut scene = composition(comp, time, ev)?;
    if !meshes.is_empty()
        && let Some(objects) = scene["objects"].as_array_mut()
    {
        check_shared_vertices(objects, meshes)?;
        for o in objects {
            if let Some(mesh) = o["id"].as_str().and_then(|id| meshes.get(id)) {
                o["source"] = json!({"mesh":{"shared":&*mesh.key}});
            }
        }
    }
    let mut result = ResolvedScene {
        scene,
        meshes: meshes.clone(),
        model_worlds: Default::default(),
        light_worlds: Default::default(),
        null_worlds: Default::default(),
        parent_worlds: Default::default(),
        targets: Default::default(),
        opacities: Default::default(),
        occludes: Default::default(),
        camera_id: None,
        camera_position: None,
        camera_up: None,
    };
    let layers = comp["layers"]
        .as_array()
        .ok_or_else(|| Error("No composition layers".into()))?;
    let sources = scatter_sources(layers, time, ev)?;
    for l in layers {
        if l["type"] == "null" && l["threeD"] == true {
            if !ev.active(l, time)? {
                continue;
            }
            let id = l["id"]
                .as_str()
                .ok_or_else(|| Error("Missing 3D layer ID".into()))?
                .to_string();
            let world = ev.world(l, time)?;
            if !world.iter().all(|v| v.is_finite()) {
                return fail("Invalid 3D world matrix");
            }
            let parent = ev.parent(l, time)?;
            if !parent.iter().all(|v| v.is_finite()) {
                return fail("Invalid 3D parent matrix");
            }
            result.null_worlds.insert(id.clone(), world);
            result.parent_worlds.insert(id, parent);
            continue;
        }
        let Some(role) = schema::role(l) else {
            continue;
        };
        if !(ev.active(l, time)?
            || role == Role::Object
                && sources.contains(l["id"].as_str().unwrap_or(""))
                && source_in_range(l, time))
        {
            continue;
        }
        let id = l["id"]
            .as_str()
            .ok_or_else(|| Error("Missing 3D layer ID".into()))?
            .to_string();
        let world = ev.world(l, time)?;
        if !world.iter().all(|v| v.is_finite()) {
            return fail("Invalid 3D world matrix");
        }
        let parent = ev.parent(l, time)?;
        if !parent.iter().all(|v| v.is_finite()) {
            return fail("Invalid 3D parent matrix");
        }
        result.parent_worlds.insert(id.clone(), parent);
        match role {
            Role::Object => {
                result.model_worlds.insert(id.clone(), world);
                let opacity = ev.opacity(l, time)?;
                if !opacity.is_finite() {
                    return fail("Invalid world opacity");
                }
                result.opacities.insert(id.clone(), opacity);
                let mut occludes = true;
                for mask in l["masks"].as_array().into_iter().flatten() {
                    let on = &mask["on"];
                    let value = if on.is_object() {
                        ev.value(
                            l,
                            &format!("m.{}.on", mask["id"].as_str().unwrap_or("")),
                            on,
                            time,
                        )?
                    } else {
                        on.clone()
                    };
                    if value != false {
                        occludes = false;
                        break;
                    }
                }
                result.occludes.insert(id, occludes);
            }
            Role::Light | Role::Camera => {
                let mut aim = [0.; 3];
                for (a, k) in ["targetX", "targetY", "targetZ"].iter().enumerate() {
                    aim[a] = ev
                        .value(
                            l,
                            &format!("{}.{k}", role.key()),
                            &l["d"]["data"][role.key()]["p"][k],
                            time,
                        )?
                        .as_f64()
                        .ok_or_else(|| Error("Invalid target channel".into()))?;
                }
                if role == Role::Light {
                    result.light_worlds.insert(id.clone(), world);
                    result.targets.insert(id, math::apply(&parent, aim));
                } else if result.camera_id.is_none() {
                    let position = math::apply(&world, [0.; 3]);
                    let mut target = math::apply(&parent, aim);
                    let distance = (0..3)
                        .map(|i| (target[i] - position[i]).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    let free_rotation = l["d"]["data"]["camera"]["autoOrient"] == "off";
                    // Auto-Orient Off (a one-node camera): it looks down its own
                    // −Z, turned by its rotation, and moving it never re-aims it.
                    // The aim point keeps the point of interest's distance, so
                    // focus and depth of field read the same.
                    if free_rotation || !(distance.is_finite() && distance > 1e-6) {
                        let forward = normalize([-world[8], -world[9], -world[10]]);
                        let d = if distance.is_finite() && distance > 1e-6 {
                            distance
                        } else {
                            10.
                        };
                        target = [0, 1, 2].map(|i| position[i] + forward[i] * d);
                    }
                    let mut up = [world[4], world[5], world[6]];
                    // Match `pm_eval::space3d::Scope::camera_3d_with_up`: apply
                    // local pitch/yaw/roll on top of the look-at frame so 3D
                    // Studio models, picking, and 2.5D layers rotate identically.
                    if !free_rotation && distance.is_finite() && distance >= 1e-6 && l["threeD"] == true {
                        let mut channel = |path: &str, default: f64| -> Result<f64> {
                            let Some(prop) = l["p"].get(path) else {
                                return Ok(default);
                            };
                            let n = ev.value(l, path, prop, time)?.as_f64().unwrap_or(default);
                            Ok(if n.is_finite() { n } else { default })
                        };
                        let mut local_rotation = [
                            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                        ];
                        let mut rotated = false;
                        for (axis, key) in [
                            (2usize, "rotation"),
                            (1, "rotation.y"),
                            (0, "rotation.x"),
                            (2, "orientation.z"),
                            (1, "orientation.y"),
                            (0, "orientation.x"),
                        ] {
                            let degrees = channel(key, 0.)?;
                            if degrees != 0. {
                                let rad = degrees.to_radians();
                                let (s, c) = (rad.sin(), rad.cos());
                                let r = match axis {
                                    0 => [1., 0., 0., 0., 0., c, s, 0., 0., -s, c, 0., 0., 0., 0., 1.],
                                    1 => [c, 0., -s, 0., 0., 1., 0., 0., s, 0., c, 0., 0., 0., 0., 1.],
                                    _ => [c, s, 0., 0., -s, c, 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.],
                                };
                                let mut prod = [0.; 16];
                                for col in 0..4 {
                                    for row in 0..4 {
                                        prod[col * 4 + row] = (0..4)
                                            .map(|k| local_rotation[k * 4 + row] * r[col * 4 + k])
                                            .sum();
                                    }
                                }
                                local_rotation = prod;
                                rotated = true;
                            }
                        }
                        if rotated {
                            let sy = channel("scale.y", 100.)? / 100.;
                            let skew_y = channel("skew", 0.)?.to_radians().tan() * sy;
                            let base_up = [0, 1, 2].map(|i| parent[i] * skew_y + parent[4 + i] * sy);
                            let forward = normalize([0, 1, 2].map(|i| target[i] - position[i]));
                            let right0 = cross(forward, [0., 1., 0.]);
                            let right0 = if dot(right0, right0) < 1e-12 {
                                [1., 0., 0.]
                            } else {
                                normalize(right0)
                            };
                            let up0 = cross(right0, forward);
                            let roll_x = -dot(base_up, right0);
                            let roll_y = dot(base_up, up0);
                            let roll = if roll_x.hypot(roll_y) < 1e-6 {
                                0.
                            } else {
                                roll_x.atan2(roll_y)
                            };
                            let (rs, rc) = roll.sin_cos();
                            let right = [0, 1, 2].map(|i| right0[i] * rc + up0[i] * rs);
                            let up_base = [0, 1, 2].map(|i| up0[i] * rc - right0[i] * rs);
                            let to_world = |v: [f64; 3]| {
                                [0, 1, 2].map(|i| right[i] * v[0] + up_base[i] * v[1] - forward[i] * v[2])
                            };
                            let [rx, ry, rz] = [local_rotation[8], local_rotation[9], local_rotation[10]];
                            if [rx, ry, rz] != [0., 0., 1.] {
                                let forward = normalize(to_world([-rx, -ry, -rz]));
                                target = [0, 1, 2].map(|i| position[i] + forward[i] * distance);
                            }
                            up = to_world([local_rotation[4], local_rotation[5], local_rotation[6]]);
                        }
                    }
                    result.camera_position = Some(position);
                    result.camera_up = Some(normalize(up));
                    result.targets.insert(id.clone(), target);
                    result.camera_id = Some(id);
                }
            }
        }
    }
    Ok(result)
}
/// Stack ordering for transparent 3D blocks; 2D blocks are left to the normal
/// compositor's own depth/order policy. Stable ties retain authored layer order.
pub fn ordered_layers(
    layers: &[Value],
    worlds: &std::collections::BTreeMap<String, [f64; 16]>,
    view: [f64; 16],
) -> Result<Vec<Value>> {
    if !view.iter().all(|v| v.is_finite()) {
        return fail("Invalid view matrix");
    }
    let mut out = vec![];
    let mut start = 0;
    let is_3d_pass = |l: &Value| {
        schema::role(l).is_some() || matches!(l["type"].as_str(), Some("null" | "audio"))
    };
    while start < layers.len() {
        let model = is_3d_pass(&layers[start]);
        let mut end = start + 1;
        while end < layers.len() && is_3d_pass(&layers[end]) == model {
            end += 1;
        }
        let mut block = layers[start..end].to_vec();
        if model {
            let depth = |l: &Value| -> Result<f64> {
                let id = l["id"].as_str().unwrap_or("");
                let Some(m) = worlds.get(id) else {
                    return Ok(0.);
                };
                let p = pm_geom3d::gltf::math::apply(&view, [m[12], m[13], m[14]]);
                if !p[2].is_finite() {
                    return fail("Invalid object depth");
                }
                Ok(p[2])
            };
            let mut keyed = block
                .into_iter()
                .map(|l| depth(&l).map(|z| (l, z)))
                .collect::<Result<Vec<_>>>()?;
            keyed.sort_by(|a, b| b.1.total_cmp(&a.1));
            block = keyed.into_iter().map(|v| v.0).collect();
        }
        out.extend(block);
        start = end;
    }
    Ok(out)
}
