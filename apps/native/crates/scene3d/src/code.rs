//! A model written as code: `source.code` holds the words, `code.p` the
//! controls its top lines name. Nothing here runs a script; the language is
//! arithmetic only (see `pm-code3d`).
use crate::{Error, Result, fail, schema, service::Evaluator};
use pm_code3d::{Geo, Inputs, Knob, Scene};
#[cfg(target_os = "linux")]
pub use pm_code3d::text_fonts;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub fn of(object: &Value) -> Option<&str> {
    object["source"]["code"].as_str()
}
fn plain(knob: &Knob) -> Value {
    match knob {
        Knob::Number(v) => json!(v),
        Knob::Color(c) if c.len() == 4 => {
            json!(c.chars().flat_map(|c| if c == '#' { vec![c] } else { vec![c, c] }).collect::<String>())
        }
        Knob::Color(c) => json!(c),
    }
}
/// One channel for each control the code names, keeping values and keys.
/// Code this version cannot read keeps its channels, so opening never fails.
pub(crate) fn normalize(object: &mut Value) -> Result<()> {
    let Some(code) = of(object).map(str::to_owned) else {
        return if object.get("code").is_some() { fail("Controls need their code") } else { Ok(()) };
    };
    let mut node = object.get("code").cloned().unwrap_or_else(|| json!({}));
    schema::strict(&node, &["p", "time", "duration", "tracks"])?;
    let raw = node["p"].take();
    let raw = raw.as_object().cloned().unwrap_or_default();
    let mut p = serde_json::Map::new();
    match pm_code3d::knobs(&code) {
        Ok(knobs) => {
            for (name, knob) in knobs {
                let own = plain(&knob);
                let kept = raw.get(&name).filter(|v| {
                    let v = if v.is_object() { &v["v"] } else { *v };
                    v.is_string() == own.is_string()
                });
                p.insert(name.clone(), schema::validate_channel("code", &name, kept.cloned().unwrap_or(own))?);
            }
        }
        Err(_) => {
            for (name, value) in raw {
                p.insert(name.clone(), schema::validate_channel("code", &name, value)?);
            }
        }
    }
    node["p"] = Value::Object(p);
    object["code"] = node;
    Ok(())
}
fn moving(channel: &Value) -> bool {
    channel["kf"].as_array().is_some_and(|k| !k.is_empty()) || channel["expr"].as_str().is_some_and(|e| !e.trim().is_empty())
}
/// How often a moving control is read for code that steps through time.
const RATE: f64 = 30.;
/// The time and moving controls this layer's code sees at `time`.
pub(crate) fn clock(layer: &Value, stored: &Value, time: f64, ev: &mut impl Evaluator, out: &mut Value) -> Result<()> {
    let Some(code) = of(stored) else { return Ok(()) };
    let from = layer["from"].as_f64().unwrap_or(0.);
    let duration = layer["dur"].as_f64().unwrap_or(0.);
    out["code"]["time"] = json!(time - from);
    out["code"]["duration"] = json!(duration);
    let mut tracks = json!({});
    if let Some(p) = stored["code"]["p"].as_object() {
        for (name, channel) in p.iter().filter(|(_, c)| moving(c)) {
            // Its first value settles where strands grow; only a simulation
            // needs the rest.
            let steps = if code.contains("sim") { (duration * RATE).ceil().clamp(1., 9000.) as usize } else { 0 };
            let path = format!("code.{name}");
            tracks[name] = (0..=steps).map(|k| ev.value(layer, &path, channel, from + k as f64 / RATE)).collect::<Result<_>>()?;
        }
    }
    out["code"]["tracks"] = tracks;
    Ok(())
}
fn knob(v: &Value) -> Option<Knob> {
    let v = if v.is_object() { &v["v"] } else { v };
    v.as_f64().map(Knob::Number).or_else(|| v.as_str().map(|s| Knob::Color(s.into())))
}
/// What the code sees, from an object's stored or evaluated channels.
/// `light` is for a picture that is moving, see `Inputs::light`.
pub fn inputs(object: &Value, layers: BTreeMap<String, Arc<Geo>>, light: bool) -> Inputs {
    let node = &object["code"];
    let tracks = node["tracks"].clone();
    let moving: Vec<String> = tracks.as_object().into_iter().flatten().map(|(k, _)| k.clone()).collect();
    let key = tracks.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    Inputs {
        time: node["time"].as_f64().unwrap_or(0.),
        duration: node["duration"].as_f64().unwrap_or(5.),
        knobs: node["p"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), knob(v)?))).collect(),
        track_key: if moving.is_empty() { 0 } else { key },
        track: (!moving.is_empty()).then(|| {
            Arc::new(move |name: &str, time: f64| {
                let values = tracks[name].as_array().filter(|v| !v.is_empty())?;
                let at = (time * RATE).clamp(0., (values.len() - 1) as f64);
                let (a, b) = (&values[at as usize], &values[(at as usize + 1).min(values.len() - 1)]);
                match (a.as_f64(), b.as_f64()) {
                    (Some(a), Some(b)) => Some(Knob::Number(a + (b - a) * at.fract())),
                    _ => knob(a),
                }
            }) as pm_code3d::Track
        }),
        moving,
        layers,
        light,
        until: None,
    }
}

struct Kept {
    fonts: [u64; 3],
    code: String,
    inputs: Inputs,
    scene: Arc<Scene>,
}
static BUILT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
fn same(a: &Inputs, b: &Inputs, scene: &Scene) -> bool {
    // The full shape also serves a moving picture: it is here already, and
    // usually on the graphics chip too.
    (!a.light || b.light || !scene.heavy)
        && a.knobs == b.knobs
        && a.track_key == b.track_key
        && (!scene.moves || a.time == b.time)
        && (!scene.lasts || a.duration == b.duration)
        && a.layers.len() == b.layers.len()
        && a.layers.iter().zip(&b.layers).all(|((a, x), (b, y))| a == b && (Arc::ptr_eq(x, y) || x == y))
}
/// Build the scene, or take the one the last frames already built.
pub fn build(code: &str, inputs: Inputs) -> Result<Arc<Scene>> {
    let fonts = crate::letters::version();
    let find = |kept: &[Kept]| kept.iter().position(|k| {
        k.code == code && (k.scene.letters.is_empty() || k.fonts == fonts) && same(&k.inputs, &inputs, &k.scene)
    });
    if let Ok(mut kept) = BUILT.lock()
        && let Some(at) = find(&kept)
    {
        let entry = kept.remove(at);
        let scene = entry.scene.clone();
        kept.push(entry);
        return Ok(scene);
    }
    crate::letters::install();
    let scene = Arc::new(pm_code3d::build(code, &inputs).map_err(|e| Error(e.0))?);
    if let Ok(mut kept) = BUILT.lock() {
        // Frames of one moving model replace each other; others stay.
        let older: Vec<usize> = kept.iter().enumerate().filter(|(_, k)| k.scene.moves && k.code == code).map(|(i, _)| i).collect();
        if older.len() >= 2 {
            kept.remove(older[0]);
        }
        kept.push(Kept { fonts, code: code.into(), inputs, scene: scene.clone() });
        let weight = |k: &Kept| k.scene.parts.iter().map(|p| p.geo.triangles.len()).sum::<usize>();
        while kept.len() > 12 || kept.len() > 1 && kept.iter().map(weight).sum::<usize>() > 4_000_000 {
            kept.remove(0);
        }
    }
    Ok(scene)
}
/// The words with each control's present value written in.
pub fn current(object: &Value) -> Option<String> {
    let code = of(object)?;
    let values: Vec<(String, String)> = object["code"]["p"].as_object()?.iter().filter(|(_, c)| !moving(c)).filter_map(|(k, c)| {
        let v = if c.is_object() { &c["v"] } else { c };
        Some((k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_owned)))
    }).collect();
    Some(pm_code3d::with_knobs(code, &values))
}
/// New words for a model: a control whose own number changed takes it, and
/// every other control keeps its value and keys.
pub fn revise(object: &Value, code: &str) -> Result<Value> {
    let old = pm_code3d::knobs(of(object).unwrap_or("")).unwrap_or_default();
    let new = pm_code3d::knobs(code).map_err(|e| Error(e.0))?;
    let mut p = object["code"]["p"].clone();
    if p.is_null() {
        p = json!({});
    }
    for (name, knob) in &new {
        let changed = old.iter().find(|(n, _)| n == name).is_none_or(|(_, k)| k != knob);
        if changed && !moving(&p[name]) {
            p[name] = schema::channel(plain(knob));
        }
    }
    let mut next = json!({"id": "model", "source": {"code": code}, "code": {"p": p}});
    normalize(&mut next)?;
    Ok(next["code"].take())
}
/// The box a model written as code fills at a time since its start.
/// `object` holds the source and, when there are any, its controls.
pub fn bounds(object: &Value, time: f64, duration: f64) -> Result<crate::navigation::Bounds> {
    static KNOWN: Mutex<Vec<(String, crate::navigation::Bounds)>> = Mutex::new(Vec::new());
    let code = of(object).unwrap_or("");
    let mut node = object["code"].clone();
    let key = format!("{time} {duration} {} {code}", node["p"]);
    if let Some((_, found)) = KNOWN.lock().ok().and_then(|k| k.iter().find(|(k, _)| *k == key).cloned()) {
        return Ok(found);
    }
    node["time"] = json!(time);
    node["duration"] = json!(duration);
    let inputs = inputs(&json!({"code": node}), BTreeMap::new(), true);
    let (min, max) = match build(code, inputs) {
        Ok(scene) => scene.bounds().unwrap_or_default(),
        // A model made from other layers is measured once it is drawn.
        Err(_) if !pm_code3d::layers(code).is_empty() => ([-1.; 3], [1.; 3]),
        Err(e) => return Err(e),
    };
    let bounds = crate::navigation::Bounds { min: min.map(f64::from), max: max.map(f64::from) };
    if let Ok(mut known) = KNOWN.lock() {
        if known.len() >= 64 {
            known.remove(0);
        }
        known.push((key, bounds));
    }
    Ok(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_shape_serves_a_moving_picture_but_not_the_other_way_round() {
        let at = |light| Inputs { time: 1., duration: 5., light, ..Inputs::default() };
        let make = |code: &str, light| pm_code3d::build(code, &at(light)).unwrap();
        // Tests share what is kept, so this asks the rule itself.
        let fine = "surf((u,v)=>[u*3,sin(u*4+t),v*3],{n:400})";
        let (coarse, full) = (make(fine, true), make(fine, false));
        assert!(full.triangles() > 2 * coarse.triangles());
        assert!(same(&at(false), &at(true), &full));
        assert!(same(&at(true), &at(true), &coarse));
        assert!(!same(&at(true), &at(false), &coarse));
        // One that is light already is made once for both.
        assert!(same(&at(true), &at(false), &make("surf((u,v)=>[u,sin(u+t),v])", true)));
    }
}
