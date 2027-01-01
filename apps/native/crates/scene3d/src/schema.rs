//! Strict authored schema and normalized channels, ported from scene3d/schema.ts.
use crate::{Error, Result, fail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
pub const SCENE: &str = "powermove.3d.scene";
pub const OBJECT: &str = "powermove.3d.object";
pub const LIGHT: &str = "powermove.3d.light";
pub const CAMERA: &str = "powermove.3d.camera";
pub const MAX_DOCUMENT: usize = 128_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Object,
    Light,
    Camera,
}
impl Role {
    pub fn definition(self) -> &'static str {
        match self {
            Self::Object => OBJECT,
            Self::Light => LIGHT,
            Self::Camera => CAMERA,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Light => "light",
            Self::Camera => "camera",
        }
    }
}
pub fn role(layer: &Value) -> Option<Role> {
    match layer["d"]["definition"].as_str()? {
        OBJECT => Some(Role::Object),
        LIGHT => Some(Role::Light),
        CAMERA => Some(Role::Camera),
        _ => None,
    }
}
pub const TRANSFORMS: &[(&str, &str)] = &[
    ("x", "position.x"),
    ("y", "position.y"),
    ("z", "position.z"),
    ("rx", "rotation.x"),
    ("ry", "rotation.y"),
    ("rz", "rotation"),
    ("sx", "scale.x"),
    ("sy", "scale.y"),
    ("sz", "scale.z"),
];
#[derive(Clone, Copy)]
enum Kind {
    Number(f64, f64),
    Color,
    Bool,
    Choice(&'static [&'static str]),
}
#[derive(Clone)]
struct Field {
    name: &'static str,
    kind: Kind,
    default: Value,
}
fn n(name: &'static str, lo: f64, hi: f64, v: f64) -> Field {
    Field {
        name,
        kind: Kind::Number(lo, hi),
        default: json!(v),
    }
}
fn color(name: &'static str, v: &str) -> Field {
    Field {
        name,
        kind: Kind::Color,
        default: json!(v),
    }
}
fn boolean(name: &'static str, v: bool) -> Field {
    Field {
        name,
        kind: Kind::Bool,
        default: json!(v),
    }
}
fn enumeration(name: &'static str, choices: &'static [&'static str], value: &str) -> Field {
    Field {
        name,
        kind: Kind::Choice(choices),
        default: json!(value),
    }
}
fn fields(group: &str) -> Vec<Field> {
    let basic = |k, v| n(k, -100000., 100000., v);
    let unit = |k, v| n(k, 0., 1., v);
    match group {
        "object" => vec![
            basic("x", 0.),
            basic("y", 0.),
            basic("z", 0.),
            n("rx", -360000., 360000., 0.),
            n("ry", -360000., 360000., 0.),
            n("rz", -360000., 360000., 0.),
            n("sx", -10000., 10000., 1.),
            n("sy", -10000., 10000., 1.),
            n("sz", -10000., 10000., 1.),
            boolean("visible", true),
        ],
        "material" => vec![
            color("color", "#C7C4FF"),
            n("roughness", 0.02, 1., 0.4),
            unit("metalness", 0.1),
            color("emissive", "#000000"),
            n("emissiveIntensity", 0., 100., 1.),
            unit("opacity", 1.),
            unit("clearcoat", 0.),
            n("clearcoatRoughness", 0.002, 1., 0.03),
            unit("transmission", 0.),
            n("ior", 1., 2.6, 1.5),
            unit("specular", 1.),
            unit("sheen", 0.),
            n("iridescence", 0., 1200., 0.),
            unit("dispersion", 0.),
            unit("droplets", 0.),
            n("anisotropy", -1., 1., 0.),
            n("subsurface", 0., 1000., 0.),
        ],
        "light" => vec![
            basic("x", -3.),
            basic("y", 5.),
            basic("z", 4.),
            basic("targetX", 0.),
            basic("targetY", 0.),
            basic("targetZ", 0.),
            color("color", "#FFFFFF"),
            n("intensity", 0., 10000., 3.),
            n("distance", 0., 100000., 0.),
            n("decay", 0., 4., 2.),
            n("angle", 1., 89., 45.),
            unit("penumbra", 0.4),
            boolean("visible", true),
            n("width", 0.001, 100000., 2.),
            n("height", 0.001, 100000., 1.2),
        ],
        "camera" => vec![
            basic("x", 0.),
            basic("y", 0.),
            basic("z", 6.),
            basic("targetX", 0.),
            basic("targetY", 0.),
            basic("targetZ", 0.),
            n("fov", 1., 150., 45.),
            n("zoom", 0.001, 1000., 1.),
            n("near", 0.0001, 10000., 0.01),
            n("far", 0.01, 100000., 1000.),
            n("fStop", 0., 64., 0.),
            n("blur", 0., 100., 0.),
            n("focusDistance", 0., 100000., 0.),
            n("irisShape", 0., 16., 0.),
            n("irisRotation", -360000., 360000., 0.),
            n("irisRoundness", 0., 1., 0.),
            n("irisAspect", 0.1, 10., 1.),
        ],
        "environment" => vec![
            n("ambient", 0., 100., 0.5),
            color("ambientColor", "#FFFFFF"),
            n("exposure", 0.01, 20., 1.),
        ],
        "world" => vec![
            n("intensity", 0., 10000., 1.),
            n("rotation", -360000., 360000., 0.),
            boolean("visible", true),
            n("metersPerUnit", 0.000001, 1000., 0.1),
            n("elevation", -90., 90., 45.),
            n("azimuth", -360000., 360000., 0.),
            n("haze", 1., 10., 2.),
            n("sunIntensity", 0., 10000., 1.),
            n("sunRadius", 0.05, 10., 0.266),
            n("overcast", 0., 1., 0.),
            color("groundColor", "#7C7C7C"),
            n("fogDensity", 0., 100., 0.),
            color("fogColor", "#E6E6E6"),
            n("fogAnisotropy", -0.95, 0.95, 0.),
            n("fogBaseHeight", -100000., 100000., 0.),
            n("fogHeightFalloff", 0., 100., 0.),
            n("fogDistance", 0.001, 100000., 10000.),
            boolean("adaptive", false),
            n("minSamples", 1., 4096., 64.),
            n("relativeError", 0.00001, 1., 0.025),
            n("absoluteError", 0.000001, 1., 0.001),
        ],
        "fog" => vec![
            enumeration("shape", &["box", "sphere"], "box"),
            n("width", 0.0001, 100000., 2.),
            n("height", 0.0001, 100000., 2.),
            n("depth", 0.0001, 100000., 2.),
            n("density", 0., 100., 0.02),
            color("color", "#E6E6E6"),
            n("anisotropy", -0.95, 0.95, 0.),
        ],
        "region" => vec![
            n("minHeight", -100000., 100000., -100000.),
            n("maxHeight", -100000., 100000., 100000.),
            n("minSlope", 0., 90., 0.),
            n("maxSlope", 0., 90., 90.),
            color("color", "#737B47"),
            n("roughness", 0.02, 1., 0.8),
            n("metalness", 0., 1., 0.),
        ],
        "terrain" => vec![
            n("width", 0.001, 10000., 20.),
            n("depth", 0.001, 10000., 20.),
            n("resolution", 2., 256., 64.),
            n("amplitude", 0., 10000., 2.),
            n("frequency", 0.00001, 1000., 0.1),
            n("octaves", 1., 12., 5.),
            n("seed", 0., 4294967295., 1.),
            boolean("ridged", false),
            n("detail", 0., 0.25, 0.),
            n("erosion", 0., 64., 0.),
            boolean("adaptive", false),
            n("blend", 0., 1., 0.),
            boolean("natural", false),
            n("waterLevel", -100000., 100000., -100000.),
            n("snowLevel", -100000., 100000., 100000.),
        ],
        "scatter" => vec![
            n("count", 0., 100000., 100.),
            n("density", 0., 1., 1.),
            n("seed", 0., 4294967295., 1.),
            n("scaleMin", 0.0001, 1000., 0.8),
            n("scaleMax", 0.0001, 1000., 1.2),
            n("rotationMin", -360000., 360000., 0.),
            n("rotationMax", -360000., 360000., 360.),
            n("minHeight", -100000., 100000., -100000.),
            n("maxHeight", -100000., 100000., 100000.),
            n("minSlope", 0., 90., 0.),
            n("maxSlope", 0., 90., 60.),
        ],
        "materialOptions" => vec![
            enumeration("castsShadows", &["off", "on", "only"], "on"),
            boolean("acceptsShadows", true),
            boolean("acceptsLights", true),
            boolean("appearsInReflections", true),
        ],
        "intrinsic" => vec![
            color("color", "#FFFFFF"),
            n("opacity", 0., 100., 100.),
            n("roughness", 0., 1., 0.4),
            n("metallic", 0., 1., 0.),
            n("clearcoat", 0., 1., 0.),
            n("clearcoatRoughness", 0., 1., 0.03),
            n("transmission", 0., 1., 0.),
            n("ior", 1., 2.6, 1.5),
            n("iridescence", 0., 1200., 0.),
            color("emissionColor", "#000000"),
            n("emissionIntensity", 0., 100., 1.),
            n("ambientResponse", 0., 100., 1.),
        ],
        "extrusion" => vec![
            n("depth", 0., 10000., 0.),
            enumeration("bevelStyle", &["none", "angular", "concave", "convex"], "none"),
            n("bevelDepth", 0., 1000., 2.),
            n("holeBevelDepth", 0., 100., 100.),
            enumeration("quality", &["draft", "standard", "high"], "standard"),
        ],
        "surface" => vec![
            color("color", "#E8E2CF"), n("opacity", 0., 100., 100.),
            n("roughness", 0., 1., 0.4), n("metallic", 0., 1., 0.),
            color("emissionColor", "#000000"), n("emissionIntensity", 0., 100., 0.),
            n("ambientResponse", 0., 100., 100.),
        ],
        "part" => vec![
            basic("x", 0.),
            basic("y", 0.),
            basic("z", 0.),
            n("rx", -360000., 360000., 0.),
            n("ry", -360000., 360000., 0.),
            n("rz", -360000., 360000., 0.),
            n("scale", 0., 10000., 100.),
            boolean("visible", true),
        ],
        _ => vec![],
    }
}
pub(crate) fn strict(v: &Value, allowed: &[&str]) -> Result<()> {
    let m = v
        .as_object()
        .ok_or_else(|| Error("Expected a JSON object".into()))?;
    if let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str())) {
        return fail(format!("Unknown 3D field: {k}"));
    }
    Ok(())
}
fn number(v: &Value, lo: f64, hi: f64, integer: bool) -> Result<f64> {
    let x = v
        .as_f64()
        .filter(|x| x.is_finite() && *x >= lo && *x <= hi && (!integer || x.fract() == 0.))
        .ok_or_else(|| {
            Error(format!(
                "Expected {}number in {lo}..={hi}",
                if integer { "integer " } else { "" }
            ))
        })?;
    Ok(x)
}
fn text(v: &Value, min: usize, max: usize) -> Result<&str> {
    v.as_str()
        .filter(|x| (min..=max).contains(&x.encode_utf16().count()))
        .ok_or_else(|| Error("Invalid 3D string".into()))
}
fn id(v: &Value) -> Result<&str> {
    let s = text(v, 1, 64)?;
    if !s.as_bytes()[0].is_ascii_alphabetic()
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return fail("Invalid 3D id");
    }
    Ok(s)
}
fn check(v: &Value, k: Kind) -> Result<()> {
    match k {
        Kind::Number(lo, hi) => {
            number(v, lo, hi, false)?;
        }
        Kind::Choice(choices) => choice(v, choices)?,
        Kind::Bool => {
            if !v.is_boolean() {
                return fail("Expected boolean");
            }
        }
        Kind::Color => {
            let c = text(v, 7, 7)?;
            if !c.starts_with('#') || !c[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
                return fail("Expected #RRGGBB");
            }
        }
    }
    Ok(())
}
pub fn channel(v: Value) -> Value {
    // Move the evaluated value directly into its channel. The JSON macro
    // would serialize it again, once for every field of every visible model.
    let mut fields = serde_json::Map::with_capacity(3);
    fields.insert("v".into(), v);
    fields.insert("kf".into(), Value::Array(Vec::new()));
    fields.insert("expr".into(), Value::Null);
    Value::Object(fields)
}
fn normalize_channel(v: Value, k: Kind) -> Result<Value> {
    if !v.is_object() {
        check(&v, k)?;
        return Ok(channel(v));
    }
    check(&v["v"], k)?;
    let a = v["kf"]
        .as_array()
        .filter(|a| a.len() <= 2400)
        .ok_or_else(|| Error("Invalid keyframes (maximum 2400)".into()))?;
    for f in a {
        number(&f["t"], -100000., 100000., false)?;
        check(&f["v"], k)?;
    }
    if !v["expr"].is_null() {
        text(&v["expr"], 0, 2000)?;
    }
    let mut v = v;
    if v.get("expr").is_none() {
        v["expr"] = Value::Null;
    }
    Ok(v)
}
pub fn properties(group: &str, raw: Option<&Value>) -> Result<Value> {
    let empty = json!({});
    let raw = raw.unwrap_or(&empty);
    let fs = fields(group);
    strict(raw, &fs.iter().map(|f| f.name).collect::<Vec<_>>())?;
    let mut out = serde_json::Map::with_capacity(fs.len());
    for f in fs {
        // Preserve the old document's normalized shape when new optional
        // camera controls are absent; rendering supplies their defaults.
        if group == "camera"
            && (f.name == "blur" || f.name.starts_with("iris"))
            && raw.get(f.name).is_none()
        {
            continue;
        }
        let mut value=raw.get(f.name).cloned().unwrap_or(f.default);
        if matches!(group,"extrusion"|"surface") && value.is_object() && value.get("kf").is_none(){value["kf"]=json!([]);}
        out.insert(f.name.into(), normalize_channel(value, f.kind)?);
    }
    Ok(Value::Object(out))
}
fn default(v: &mut Value, k: &str, fallback: Value) {
    if v.get(k).is_none() {
        v[k] = fallback;
    }
}
fn choice(v: &Value, choices: &[&str]) -> Result<()> {
    if !v.as_str().is_some_and(|x| choices.contains(&x)) {
        return fail("Unknown 3D enum value");
    }
    Ok(())
}
fn flag(v: &mut Value, k: &str, d: bool) -> Result<()> {
    default(v, k, json!(d));
    check(&v[k], Kind::Bool)
}
pub fn material(mut v: Value) -> Result<Value> {
    strict(&v, &["p", "maps", "doubleSided", "screen"])?;
    v["p"] = properties("material", v.get("p"))?;
    default(&mut v, "maps", json!({}));
    strict(
        &v["maps"],
        &[
            "color",
            "normal",
            "roughness",
            "metalness",
            "emissive",
            "ao",
        ],
    )?;
    for (slot, s) in v["maps"].as_object().unwrap() {
        crate::contract::source(s, false)?;
        if s.is_object() && !matches!(slot.as_str(), "color" | "emissive") {
            return fail("Live sources support color and emissive maps");
        }
    }
    flag(&mut v, "doubleSided", true)?;
    default(&mut v, "screen", Value::Null);
    if !v["screen"].is_null() {
        text(&v["screen"], 1, 160)?;
    }
    Ok(v)
}
pub fn source(v: &Value) -> Result<usize> {
    if v.get("code").is_some() {
        strict(v, &["code"])?;
        text(&v["code"], 1, pm_code3d::MAX_SOURCE)?;
        return Ok(0);
    }
    if v.get("nature").is_some() {
        strict(v, &["nature", "seed"])?;
        choice(
            &v["nature"],
            &["conifer", "broadleaf", "birch", "bush", "grass", "rock"],
        )?;
        if let Some(seed) = v.get("seed") {
            number(seed, 0., 4294967295., true)?;
        }
        return Ok(0);
    }
    if v.get("primitive").is_some() {
        strict(v, &["primitive", "parameters"])?;
        choice(
            &v["primitive"],
            &[
                "box",
                "roundedBox",
                "sphere",
                "plane",
                "cylinder",
                "cone",
                "torus",
                "capsule",
                "icosahedron",
            ],
        )?;
        let e = json!({});
        let p = v.get("parameters").unwrap_or(&e);
        strict(
            p,
            &[
                "width",
                "height",
                "depth",
                "radius",
                "radiusTop",
                "radiusBottom",
                "tube",
                "segments",
                "detail",
            ],
        )?;
        for (k, x) in p.as_object().unwrap() {
            match k.as_str() {
                "segments" => {
                    number(x, 3., 128., true)?;
                }
                "detail" => {
                    number(x, 0., 5., true)?;
                }
                "radiusTop" | "radiusBottom" => {
                    number(x, 0., 10000., false)?;
                }
                _ => {
                    number(x, 0.0001, 10000., false)?;
                }
            }
        }
        let s = p["segments"].as_f64().unwrap_or(48.) as usize;
        return Ok(match v["primitive"].as_str().unwrap() {
            "box" => 24,
            "roundedBox" => 6 * (2 * p["segments"].as_f64().unwrap_or(6.) as usize + 1).pow(2),
            "plane" => 4,
            "icosahedron" => 60 * 4usize.pow(p["detail"].as_f64().unwrap_or(2.) as u32),
            "sphere" | "torus" => (s + 1) * (8.max(s / 2) + 1),
            _ => (s + 1) * 12,
        });
    }
    if v.get("assetId").is_some() {
        strict(v, &["assetId"])?;
        text(&v["assetId"], 1, 160)?;
        return Ok(0);
    }
    if let Some(m) = v.get("mesh") {
        strict(v, &["mesh"])?;
        strict(m, &["positions", "indices", "normals", "uvs", "colors"])?;
        let a = m["positions"]
            .as_array()
            .filter(|a| a.len() >= 9 && a.len() <= 300000 && a.len() % 3 == 0)
            .ok_or_else(|| Error("Positions must contain xyz triples".into()))?;
        for n in a {
            number(n, -100000., 100000., false)?;
        }
        let count = a.len() / 3;
        if let Some(indices) = m.get("indices") {
            let a = indices
                .as_array()
                .filter(|a| a.len() >= 3 && a.len() <= 300000 && a.len() % 3 == 0)
                .ok_or_else(|| Error("Invalid triangles".into()))?;
            for i in a {
                number(i, 0., (count - 1) as f64, true)?;
            }
        } else if count % 3 != 0 {
            return fail("Faces must contain valid triangles");
        }
        for (key, len, lo, hi) in [
            ("normals", a.len(), -1., 1.),
            ("colors", a.len(), 0., 1.),
            ("uvs", count * 2, -100000., 100000.),
        ] {
            if let Some(v) = m.get(key) {
                let a = v
                    .as_array()
                    .filter(|a| a.len() == len)
                    .ok_or_else(|| Error(format!("Invalid {key} count")))?;
                for n in a {
                    number(n, lo, hi, false)?;
                }
            }
        }
        return Ok(count);
    }
    let (key, min) = if v.get("lathe").is_some() {
        strict(v, &["lathe", "segments"])?;
        ("lathe", 2)
    } else {
        strict(v, &["extrude", "depth", "bevel"])?;
        number(&v["depth"], 0.0001, 10000., false)?;
        if let Some(b) = v.get("bevel") {
            number(b, 0., 100., false)?;
        }
        ("extrude", 3)
    };
    let pts = v[key]
        .as_array()
        .filter(|a| a.len() >= min && a.len() <= 1024)
        .ok_or_else(|| Error("Invalid profile".into()))?;
    for p in pts {
        let p = p
            .as_array()
            .filter(|p| p.len() == 2)
            .ok_or_else(|| Error("Expected profile pair".into()))?;
        number(
            &p[0],
            if key == "lathe" { 0. } else { -100000. },
            100000.,
            false,
        )?;
        number(&p[1], -100000., 100000., false)?;
    }
    if key == "lathe" {
        let s = if let Some(s) = v.get("segments") {
            number(s, 3., 128., true)? as usize
        } else {
            48
        };
        Ok(pts.len() * s)
    } else {
        Ok(pts.len()
            * if v["bevel"].as_f64().unwrap_or(0.) != 0. {
                60
            } else {
                12
            })
    }
}
pub fn object(mut v: Value) -> Result<Value> {
    strict(
        &v,
        &[
            "id",
            "name",
            "parent",
            "source",
            "modeling",
            "p",
            "material",
            "useSourceMaterials",
            "castShadow",
            "receiveShadow",
            "world",
            "fog",
            "terrain",
            "scatter",
            "materialOptions",
            "code",
            "materialProperties",
            "sourceMaterialProperties",
            "sourceMaterials",
            "parts",
        ],
    )?;
    id(&v["id"])?;
    default(&mut v, "name", json!("Object"));
    text(&v["name"], 1, 160)?;
    default(&mut v, "parent", Value::Null);
    if !v["parent"].is_null() {
        id(&v["parent"])?;
    }
    crate::contract::normalize_object(&mut v)?;
    source(&v["source"])?;
    // Optional authoring metadata. Rendering only consumes the baked mesh.
    // Never evaluate project data as a script, including when opening a file.
    if let Some(recipe) = v.get("modeling") {
        strict(recipe, &["version", "solid", "at", "on", "floor"])?;
        if recipe["version"] != 1 || !recipe["solid"].is_object()
            || !v["source"]["mesh"].is_object()
            || recipe.to_string().len() > 32768
        {
            return fail("Expected a version 1 model recipe and baked mesh");
        }
        if let Some(base) = recipe.get("on") { id(base)?; }
        if let Some(at) = recipe.get("at") {
            let xyz = at.as_array().filter(|a| a.len() == 3)
                .ok_or_else(|| Error("Expected a 3D offset".into()))?;
            for value in xyz { number(value, -100000., 100000., false)?; }
        }
        if recipe.get("floor").is_some_and(|v| !v.is_boolean())
            || recipe["floor"] == true && recipe.get("on").is_some()
        {
            return fail("Choose floor or a support model");
        }
    }
    v["p"] = properties("object", v.get("p"))?;
    let raw = v.get_mut("material").map(Value::take).unwrap_or_else(|| json!({}));
    v["material"] = material(raw)?;
    for (k, b) in [
        ("useSourceMaterials", false),
        ("castShadow", true),
        ("receiveShadow", true),
    ] {
        flag(&mut v, k, b)?;
    }
    Ok(v)
}
pub fn light(mut v: Value) -> Result<Value> {
    strict(&v, &["id", "name", "type", "p", "castShadow", "world", "studioSlot"])?;
    id(&v["id"])?;
    default(&mut v, "name", json!("Light"));
    text(&v["name"], 1, 160)?;
    default(&mut v, "type", json!("sun"));
    choice(
        &v["type"],
        &[
            "sun",
            "parallel",
            "point",
            "spot",
            "area",
            "ambient",
            "environment",
        ],
    )?;
    if let Some(world) = v.get("world").cloned() {
        v["world"] = crate::contract::node("world", world)?;
    }
    if let Some(slot) = v.get("studioSlot") {
        choice(slot, &["key", "fill", "rim"])?;
    }
    v["p"] = properties("light", v.get("p"))?;
    flag(&mut v, "castShadow", true)?;
    Ok(v)
}
pub fn camera(mut v: Value) -> Result<Value> {
    strict(&v, &["projection", "autoOrient", "p"])?;
    default(&mut v, "projection", json!("perspective"));
    choice(&v["projection"], &["perspective", "orthographic"])?;
    // Absent means "target": the two-node camera every earlier project has.
    if v.get("autoOrient").is_some() {
        choice(&v["autoOrient"], &["target", "off"])?;
    }
    v["p"] = properties("camera", v.get("p"))?;
    if v["p"]["far"]["v"].as_f64() <= v["p"]["near"]["v"].as_f64() {
        return fail("Camera far plane must be beyond its near plane");
    }
    Ok(v)
}
pub fn environment(mut v: Value) -> Result<Value> {
    strict(
        &v,
        &["p", "background", "shadows", "shadowCatcher", "samples"],
    )?;
    v["p"] = properties("environment", v.get("p"))?;
    default(&mut v, "background", Value::Null);
    if !v["background"].is_null() {
        check(&v["background"], Kind::Color)?;
    }
    flag(&mut v, "shadows", true)?;
    flag(&mut v, "shadowCatcher", false)?;
    default(&mut v, "samples", json!(64));
    number(&v["samples"], 4., 4096., true)?;
    Ok(v)
}
pub fn parse_scene(mut v: Value) -> Result<Value> {
    plain(&v)?;
    strict(
        &v,
        &["version", "objects", "lights", "camera", "environment"],
    )?;
    default(&mut v, "version", json!(1));
    if v["version"].as_f64() != Some(1.) {
        return fail("Unknown 3D scene version");
    }
    for (k, max) in [("objects", 512), ("lights", 4096)] {
        default(&mut v, k, json!([]));
        let entries = v[k]
            .as_array_mut()
            .filter(|a| a.len() <= max)
            .ok_or_else(|| Error(format!("Too many or invalid {k}")))?;
        let normalize = if k == "objects" { object } else { light };
        for entry in entries {
            *entry = normalize(entry.take())?;
        }
    }
    v["camera"] = camera(v.get("camera").cloned().unwrap_or(json!({})))?;
    v["environment"] = environment(v.get("environment").cloned().unwrap_or(json!({})))?;
    let mut ids = HashSet::from(["camera".to_string()]);
    for n in v["objects"]
        .as_array()
        .unwrap()
        .iter()
        .chain(v["lights"].as_array().unwrap())
    {
        let i = n["id"].as_str().unwrap();
        if !ids.insert(i.into()) {
            return fail(format!("Duplicate 3D id: {i}"));
        }
    }
    let objects = v["objects"].as_array().unwrap();
    let by: HashMap<_, _> = objects
        .iter()
        .map(|n| (n["id"].as_str().unwrap(), n))
        .collect();
    let mut vertices = 0;
    if objects.iter().filter(|o| o.get("world").is_some()).count() > 1 {
        return fail("A composition has one World layer");
    }
    if objects.iter().filter(|o| o.get("fog").is_some()).count() > 32 {
        return fail("At most 32 fog volumes");
    }
    let count: f64 = objects
        .iter()
        .filter_map(|o| o["scatter"]["p"]["count"]["v"].as_f64())
        .sum();
    if count > 1000000. {
        return fail("At most one million scattered placements per composition");
    }
    for o in objects {
        vertices += if o.get("terrain").is_some() {
            let r = o["terrain"]["p"]["resolution"]["v"]
                .as_f64()
                .unwrap_or(64.)
                .round() as usize;
            (r + 1) * (r + 1)
        } else if ["world", "fog", "scatter"]
            .iter()
            .any(|k| o.get(k).is_some())
        {
            0
        } else {
            source(&o["source"])?
        };
        let mut chain = HashSet::from([o["id"].as_str().unwrap()]);
        let mut p = o["parent"].as_str();
        while let Some(parent) = p {
            if !chain.insert(parent) {
                return fail("3D object parenting contains a cycle");
            }
            p = by
                .get(parent)
                .ok_or_else(|| Error(format!("Missing 3D parent: {parent}")))?["parent"]
                .as_str();
        }
    }
    if vertices > 500000 {
        return fail("3D scene exceeds the geometry budget");
    }
    Ok(v)
}
pub fn plain(v: &Value) -> Result<()> {
    fn walk(v: &Value, depth: usize, bytes: &mut usize) -> Result<()> {
        if depth > 32 {
            return fail("3D edit is too deeply nested");
        }
        let add = match v {
            Value::Null => 4,
            Value::Bool(b) => if *b { 4 } else { 5 },
            Value::Number(_) => 16,
            Value::String(s) => s.len().saturating_add(2),
            Value::Array(a) => a.len().saturating_add(2),
            Value::Object(m) => m.len().saturating_mul(4).saturating_add(2),
        };
        *bytes = bytes.saturating_add(add);
        if *bytes > MAX_DOCUMENT {
            return fail("3D document exceeds the 128 MB geometry budget");
        }
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    if ["__proto__", "prototype", "constructor"].contains(&k.as_str()) {
                        return fail("Unsafe 3D field");
                    }
                    *bytes = bytes.saturating_add(k.len());
                    if *bytes > MAX_DOCUMENT {
                        return fail("3D document exceeds the 128 MB geometry budget");
                    }
                    walk(v, depth + 1, bytes)?;
                }
            }
            Value::Array(a) => {
                for v in a {
                    walk(v, depth + 1, bytes)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut bytes = 0usize;
    walk(v, 0, &mut bytes)
}
pub fn layer_data(r: Role, raw: Value) -> Result<Value> {
    plain(&raw)?;
    match r {
        Role::Object => {
            strict(&raw, &["object"])?;
            strict(
                &raw["object"],
                &[
                    "source",
                    "modeling",
                    "material",
                    "useSourceMaterials",
                    "castShadow",
                    "receiveShadow",
                    "world",
                    "fog",
                    "terrain",
                    "scatter",
                    "materialOptions",
                    "code",
                    "materialProperties",
                    "sourceMaterialProperties",
                    "sourceMaterials",
                    "parts",
                ],
            )?;
            let mut o = raw["object"].clone();
            o["id"] = json!("model");
            if let Some(code) = o.get("code") {
                strict(code, &["p"])?;
            }
            let mut o = object(o)?;
            for k in ["id", "name", "parent", "p"] {
                o.as_object_mut().unwrap().remove(k);
            }
            Ok(json!({"object":o}))
        }
        Role::Light => {
            strict(&raw, &["light"])?;
            strict(&raw["light"], &["type", "p", "castShadow", "world", "studioSlot"])?;
            for k in ["x", "y", "z", "visible"] {
                if raw["light"]["p"].get(k).is_some() {
                    return fail("Use the light layer transform for position and visibility");
                }
            }
            let mut l = raw["light"].clone();
            l["id"] = json!("light");
            let mut l = light(l)?;
            for k in ["id", "name"] {
                l.as_object_mut().unwrap().remove(k);
            }
            for k in ["x", "y", "z", "visible"] {
                l["p"].as_object_mut().unwrap().remove(k);
            }
            Ok(json!({"light":l}))
        }
        Role::Camera => {
            strict(&raw, &["camera", "environment"])?;
            for k in ["x", "y", "z"] {
                if raw["camera"]["p"].get(k).is_some() {
                    return fail("Use the camera layer transform for position");
                }
            }
            let mut c = camera(raw.get("camera").cloned().unwrap_or(json!({})))?;
            for k in ["x", "y", "z"] {
                c["p"].as_object_mut().unwrap().remove(k);
            }
            Ok(
                json!({"camera":c,"environment":environment(raw.get("environment").cloned().unwrap_or(json!({})))?}),
            )
        }
    }
}
/// The initial scalar, including optional fields omitted from older records.
pub fn channel_default(group: &str, key: &str) -> Option<Value> {
    fields(group).into_iter().find(|f| f.name == key).map(|f| f.default)
}

/// Validate an authored channel without losing keyframe metadata.
pub fn validate_channel(group: &str, key: &str, mut v: Value) -> Result<Value> {
    if matches!(group,"extrusion"|"surface") && v.is_object() && v.get("kf").is_none(){v["kf"]=json!([]);}
    if group == "code" {
        let color = v.is_string() || v["v"].is_string();
        return normalize_channel(v, if color { Kind::Color } else { Kind::Number(-1e9, 1e9) });
    }
    let known = fields(group);
    let Some(f) = known.iter().position(|f| f.name == key) else {
        let names: Vec<_> = known.iter().map(|f| f.name).collect();
        return fail(format!("Unknown 3D channel: {group}.{key} (it has {})", names.join(", ")));
    };
    normalize_channel(v, known.into_iter().nth(f).unwrap().kind)
}
