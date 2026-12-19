//! The canonical project form: every composition stored uniformly.
//!
//! A stored project keeps the open composition at its top level (`w`, `h`,
//! `fps`, `layers`, ..., plus `compId` and `compName`) and every other
//! composition in `comps` (`legacy/core/compositions.ts`). Opening a
//! composition swaps it with the top level. The engine works on the canonical
//! form instead, where the open composition lives in `comps[compId]` like the
//! others:
//!
//! ```text
//! stored:    { id, name, compId: "C1", compName: "Main", w, h, fps, layers, ..., comps: { C2 } }
//! canonical: { id, name, compId: "C1", comps: { C1: { id: "C1", name: "Main", w, h, fps, layers, ... }, C2 } }
//! ```
//!
//! [`canonical_project`] is normative and matches `canonicalProject` in
//! `apps/desktop/src/shared/canonical-json.ts` byte for byte under the
//! canonical serialization:
//!
//! 1. A value that is not an object, or has no non-empty string `compId`, or
//!    has a `comps` member that is not an object, is returned unchanged.
//! 2. The open composition becomes `{ id: compId, name: compName (when
//!    present), ...each of COMP_FIELDS present on the project }`.
//! 3. The result keeps every other top-level member (including `compId`, the
//!    pointer), drops `compName` and the composition fields, and stores
//!    `comps` with the open composition under `compId`, replacing a stale
//!    entry with that id if one exists.
//!
//! Patches canonicalized by `PM.Comps.canonicalize` ([`canonicalize_patches`])
//! address this form directly, so the engine mirror never needs to know which
//! composition is open. [`realize_project`] inverts the form for well-formed
//! projects (a non-empty string `compId` and a `comps` object without the open
//! composition).
//!
//! The legacy helpers that move between the forms are ported too:
//! [`canonical_path`], [`canonicalize_patches`], [`realize_patches`],
//! [`rotate_project`], and [`normalize_compositions`]. They follow the
//! TypeScript except where it depends on object insertion order, which the
//! engine does not keep (noted on each function).

use crate::json::{JsString, Map, Value, js_trim};
use crate::patch::{Patch, PathPart};

/// Fields that belong to a composition rather than to the project. Must equal
/// `COMP_FIELDS` in `legacy/core/compositions.ts` (a test reads that file).
pub const COMP_FIELDS: [&str; 12] = [
    "w",
    "h",
    "fps",
    "fpsRational",
    "dur",
    "bg",
    "backgroundFill",
    "layers",
    "markers",
    "work",
    "shutter",
    "audioGain",
];

/// Native Studio extends the frozen legacy field set with composition quality,
/// the master limiter's ceiling (`audioLimit`) and the master bus's effects
/// (`audioFx`).
/// Keep COMP_FIELDS as the v1 reference inventory; all persistence/projection
/// paths use COMPOSITION_FIELDS so the current composition retains this data.
pub const COMPOSITION_FIELDS: [&str; 15] = [
    "w",
    "h",
    "fps",
    "fpsRational",
    "dur",
    "bg",
    "backgroundFill",
    "layers",
    "markers",
    "work",
    "shutter",
    "audioGain",
    "audioLimit",
    "audioFx",
    "studioQuality",
];

fn is_comp_field(key: &str) -> bool {
    COMPOSITION_FIELDS.contains(&key)
}

/// Key on a stored composition for a top-level project key (`ROOT_TO_COMP`).
fn root_to_comp(key: &str) -> Option<&'static str> {
    match key {
        "compId" => Some("id"),
        "compName" => Some("name"),
        _ => COMPOSITION_FIELDS.iter().copied().find(|f| *f == key),
    }
}

/// The open composition id of a project: a non-empty string `compId`.
pub fn open_comp_id(project: &Value) -> Option<&str> {
    match project.get("compId") {
        Some(Value::String(s)) if !s.as_bytes().is_empty() => s.as_str(),
        _ => None,
    }
}

fn open_comp_key(project: &Value) -> Option<JsString> {
    match project.get("compId") {
        Some(Value::String(s)) if !s.as_bytes().is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// The project inside a saved document: `document.proj || document`.
pub fn project_of(document: &Value) -> &Value {
    match document.get("proj") {
        Some(proj) if proj.is_truthy() => proj,
        _ => document,
    }
}

/// The canonical project form (see the module documentation).
pub fn canonical_project(project: Value) -> Value {
    let Some(id) = open_comp_key(&project) else {
        return project;
    };
    let Value::Object(map) = project else {
        unreachable!("open_comp_key only succeeds on objects")
    };
    if map.get("comps").is_some_and(|c| c.as_object().is_none()) {
        return Value::Object(map);
    }
    let mut out = Map::new();
    let mut comp = Map::new();
    let mut comps = Map::new();
    comp.insert("id", Value::String(id.clone()));
    for (key, value) in map {
        match key.as_str() {
            Some("compName") => {
                comp.insert("name", value);
            }
            Some("comps") => {
                if let Value::Object(stored) = value {
                    for (cid, c) in stored {
                        if cid != id {
                            comps.insert(cid, c);
                        }
                    }
                }
            }
            Some(k) if is_comp_field(k) => {
                comp.insert(key, value);
            }
            _ => {
                out.insert(key, value);
            }
        }
    }
    comps.insert(id, Value::Object(comp));
    out.insert("comps", Value::Object(comps));
    Value::Object(out)
}

/// The inverse of [`canonical_project`] for well-formed projects. Returns the
/// input unchanged when `comps[compId]` is not an object. Members of
/// `comps[compId]` other than `name` and the composition fields are dropped
/// (as `realizePatches` drops patches to them).
pub fn realize_project(canonical: Value) -> Value {
    let Some(id) = open_comp_key(&canonical) else {
        return canonical;
    };
    let is_realizable = canonical
        .get("comps")
        .and_then(Value::as_object)
        .and_then(|comps| comps.get_key(&id))
        .is_some_and(|c| c.as_object().is_some());
    if !is_realizable {
        return canonical;
    }
    let Value::Object(mut map) = canonical else {
        unreachable!()
    };
    let Some(Value::Object(mut comps)) = map.remove("comps") else {
        unreachable!()
    };
    let Some(Value::Object(comp)) = comps.remove_key(&id) else {
        unreachable!()
    };
    for (key, value) in comp {
        match key.as_str() {
            Some("name") => {
                map.insert("compName", value);
            }
            Some(k) if is_comp_field(k) => {
                map.insert(key, value);
            }
            _ => {}
        }
    }
    map.insert("comps", Value::Object(comps));
    Value::Object(map)
}

/// `canonicalPath(path, rootId)`: a top-level composition path recorded while
/// `root_id` was open, as `['comps', rootId, field, ...]`.
pub fn canonical_path(path: &[PathPart], root_id: Option<&str>) -> Vec<PathPart> {
    let (Some(root), Some(PathPart::Key(first))) =
        (root_id.filter(|r| !r.is_empty()), path.first())
    else {
        return path.to_vec();
    };
    match first.as_str().and_then(root_to_comp) {
        Some(field) => {
            let mut out = vec![
                PathPart::from("comps"),
                PathPart::from(root),
                PathPart::from(field),
            ];
            out.extend_from_slice(&path[1..]);
            out
        }
        None => path.to_vec(),
    }
}

fn is_whole_comps(patch: Option<&Patch>) -> bool {
    matches!(patch, Some(p) if p.path.len() == 1 && matches!(&p.path[0], PathPart::Key(k) if k == "comps"))
}

/// `canonicalizePatches(forward, backward, rootId)`: canonical paths, with
/// whole-map `['comps']` pairs split per composition (the stored map never
/// holds the open composition, so replaying it wholesale after a switch would
/// drop one).
///
/// Differences from the TypeScript, neither of which changes the document a
/// pair produces: split pairs come out in code-point order of composition id
/// rather than insertion order, and a composition counts as unchanged when its
/// canonical serializations match, where TypeScript compares
/// `JSON.stringify` output (which also differs when only key order does).
pub fn canonicalize_patches(
    forward: &[Patch],
    backward: &[Patch],
    root_id: Option<&str>,
) -> (Vec<Patch>, Vec<Patch>) {
    let Some(root) = root_id.filter(|r| !r.is_empty()) else {
        return (forward.to_vec(), backward.to_vec());
    };
    let (mut f, mut b) = (Vec::new(), Vec::new());
    for index in 0..forward.len().max(backward.len()) {
        let (fp, bp) = (forward.get(index), backward.get(index));
        if is_whole_comps(fp) && is_whole_comps(bp) {
            let record = |p: &Patch| -> Map {
                match (&p.exists, &p.value) {
                    (true, Some(Value::Object(m))) => m.clone(),
                    _ => Map::new(),
                }
            };
            let (after, before) = (record(fp.unwrap()), record(bp.unwrap()));
            let mut ids: Vec<&JsString> = after
                .keys()
                .chain(before.keys().filter(|k| after.get_key(k).is_none()))
                .collect();
            ids.sort();
            for id in ids {
                if id == root {
                    continue;
                }
                let (has, had) = (after.get_key(id), before.get_key(id));
                if let (Some(x), Some(y)) = (has, had)
                    && crate::json::to_canonical_string(x) == crate::json::to_canonical_string(y)
                {
                    continue;
                }
                let path = vec![PathPart::from("comps"), PathPart::Key(id.clone())];
                f.push(match has {
                    Some(v) => Patch::set(path.clone(), v.clone()),
                    None => Patch::delete(path.clone()),
                });
                b.push(match had {
                    Some(v) => Patch::set(path.clone(), v.clone()),
                    None => Patch::delete(path),
                });
            }
            continue;
        }
        if let Some(p) = fp {
            f.push(Patch {
                path: canonical_path(&p.path, Some(root)),
                ..p.clone()
            });
        }
        if let Some(p) = bp {
            b.push(Patch {
                path: canonical_path(&p.path, Some(root)),
                ..p.clone()
            });
        }
    }
    (f, b)
}

/// `normalizeCompositions(project, uid)`: gives the open composition an id
/// and name and flattens nested `comp.comps` maps from older files into the
/// project's one `comps` map.
///
/// When the same composition id appears more than once across nesting levels,
/// TypeScript keeps the first in depth-first insertion order; this keeps the
/// first in depth-first code-point order of ids.
pub fn normalize_compositions(project: &mut Value, mut uid: impl FnMut(&str) -> String) {
    let Value::Object(map) = project else {
        return;
    };
    if open_comp_key(&Value::Object(map.clone())).is_none() {
        map.insert("compId", Value::from(uid("C")));
    }
    let name_ok = matches!(map.get("compName"), Some(Value::String(s)) if s.as_str().is_none_or(|t| !js_trim(t).is_empty()));
    if !name_ok {
        let name = match map.get("name") {
            Some(n) if n.is_truthy() => n.to_js_string(),
            _ => JsString::from("Comp 1"),
        };
        map.insert("compName", Value::String(name));
    }
    let open = open_comp_key(&Value::Object(map.clone())).expect("set above");
    let mut flat = Map::new();
    fn visit(comps: Value, open: &JsString, flat: &mut Map) {
        let Value::Object(comps) = comps else { return };
        for (id, comp) in comps {
            let Value::Object(mut comp) = comp else {
                continue;
            };
            if id == *open {
                continue;
            }
            let nested = comp.insert("comps", Value::Object(Map::new()));
            comp.insert("id", Value::String(id.clone()));
            let first = flat.get_key(&id).is_none();
            if first {
                flat.insert(id.clone(), Value::Object(comp));
            }
            if let Some(nested) = nested {
                visit(nested, open, flat);
            }
        }
    }
    if let Some(comps) = map.remove("comps") {
        visit(comps, &open, &mut flat);
    }
    map.insert("comps", Value::Object(flat));
}
