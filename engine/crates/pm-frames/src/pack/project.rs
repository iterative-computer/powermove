//! What a composition is drawn from: the project without what it doesn't
//! reach, and without what stays on the Mac.

use std::collections::HashSet;

use pm_model::canonical::{canonical_project, project_of};
use pm_model::json::{JsString, Map, Value};
use pm_model::shared_tree;

/// The members of a project that decide a picture or a sound. The rest is
/// about the project: notes, history, folders, the library.
const ROOT: [&str; 10] = [
    "id",
    "color",
    "colorDepth",
    "params",
    "render3d",
    "requiresEngine",
    "minReaderVersion",
    "compId",
    "comps",
    "assets",
];

/// The project `composition` is drawn from, and the fields in what it reaches
/// that no version of the app writes, which aren't in it.
pub fn drawn(project: &Value, composition: &str) -> Result<(Value, Vec<String>), String> {
    let mut project = project_of(project).clone();
    if project.get("layers").is_some() {
        project = canonical_project(project);
    }
    let Value::Object(map) = &mut project else {
        return Err("the document isn't a project".into());
    };
    map.as_members_mut().retain(|key, _| key.as_str().is_some_and(|key| ROOT.contains(&key)));
    // The open composition is one a person looks at. All that others take
    // from it is its frame rate, when they have none.
    let open = map.remove("compId");
    let open = open.as_ref().and_then(Value::as_js_string).cloned();
    let rate = open.as_ref().and_then(|id| map.get("comps")?.as_object()?.get_key(id)?.get("fps").cloned());
    reached(map, &JsString::from(composition))?;
    if let (Some(id), Some(Value::Object(comps))) = (&open, map.get_mut("comps"))
        && !comps.contains_key(&id.to_string_lossy())
    {
        let mut only = Map::new();
        only.insert("layers", Value::Array(vec![]));
        if let Some(rate) = rate {
            only.insert("fps", rate);
        }
        comps.insert(id.clone(), Value::Object(only));
    }
    let open = Value::String(open.unwrap_or_else(|| JsString::from(composition)));
    map.insert("compId", open.clone());
    // The table of what may leave this Mac decides the rest.
    let split = shared_tree::split(&project).map_err(|e| e.to_string())?;
    let mut project =
        shared_tree::join(&split.files, &Value::Null).map_err(|e| e.to_string())?;
    if let Value::Object(map) = &mut project {
        map.insert("compId", open);
    }
    Ok((project, split.unknown))
}

/// Keeps the compositions and assets that `open` names, or that something it
/// names does.
fn reached(project: &mut Map, open: &JsString) -> Result<(), String> {
    let take = |project: &mut Map, key: &str| match project.remove(key) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let (mut comps, mut assets) = (take(project, "comps"), take(project, "assets"));
    let start = comps
        .get_key(open)
        .ok_or_else(|| format!("there is no composition {}", open.to_string_lossy()))?;
    // Every string there is may be an id.
    let mut kept = HashSet::from([open.clone()]);
    let mut look: Vec<&Value> = project.values().chain([start]).collect();
    while let Some(value) = look.pop() {
        match value {
            Value::String(s) if !kept.contains(s) => {
                let named = [comps.get_key(s), assets.get_key(s)].into_iter().flatten();
                let before = look.len();
                look.extend(named);
                if look.len() > before {
                    kept.insert(s.clone());
                }
            }
            Value::Array(items) => look.extend(items),
            Value::Object(map) => look.extend(map.values()),
            _ => {}
        }
    }
    comps.as_members_mut().retain(|id, _| kept.contains(id));
    assets.as_members_mut().retain(|id, _| kept.contains(id));
    project.insert("comps", Value::Object(comps));
    project.insert("assets", Value::Object(assets));
    Ok(())
}
