//! Ids both sides made for different objects.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};

use super::{
    File, MergeError, Object, REFERENCES, Shape, comp_digest, comp_file, comp_of, comps_in,
    expression_layers, key_of, layer_file, layer_of, layers_in, name_of, order_of, places, put_at,
    quoted, read, under, value_at, write,
};
use crate::hash::sha256;
use crate::json::{JsString, Map, Value, to_canonical_string};
use crate::patch::PathPart;
use crate::shared_tree::Files;

/// Data the app doesn't read, where an extension may keep ids.
const OPAQUE: &[(File, &str)] = &[
    (File::Layer, "value/d/data"),
    (File::Layer, "value/d/params"),
    (File::Layer, "value/ext"),
    (File::Asset, "value/ext"),
];

/// An id for the incoming object: the same every time these inputs merge.
fn fresh(old: &str, object: &[u8]) -> String {
    let mut seed = old.as_bytes().to_vec();
    seed.push(0);
    seed.extend_from_slice(object);
    let digest = sha256(&seed);
    let tail = digest[..8]
        .iter()
        .map(|b| char::from(b"abcdefghijklmnopqrstuvwxyz012345"[usize::from(b % 32)]));
    old.chars().chain(tail).collect()
}

/// Old id to new.
#[derive(Default)]
pub(super) struct Renames {
    pub objects: HashMap<(Object, String), String>,
    /// Ids inside one layer (effects, masks, paths): (layer, id).
    inner: HashMap<(String, String), String>,
    /// New ids by the file the object has now.
    pub files: HashMap<String, String>,
}

impl Renames {
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.inner.is_empty() && self.files.is_empty()
    }

    /// Ids inside one layer, and those they are now.
    pub fn inside(&mut self, layer: &str, old: &[String], new: &[String]) {
        let ids = old.iter().zip(new).filter(|(old, new)| old != new);
        let ids = ids.map(|(old, new)| ((layer.to_owned(), old.clone()), new.clone()));
        self.inner.extend(ids);
    }

    fn of(&self, kind: Object, id: &str) -> Option<&String> {
        self.objects.get(&(kind, id.to_owned()))
    }

    /// Whether a file may name something that has a new id: most don't, and
    /// a project's largest needn't be read to know.
    fn named_in(&self, file: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(file) else {
            return true;
        };
        let objects = self.objects.keys().map(|(_, id)| id);
        objects
            .chain(self.inner.keys().map(|(layer, _)| layer))
            .any(|id| {
                let plain = |c: char| c.is_ascii_graphic() && c != '"' && c != '\\';
                !id.chars().all(plain) || text.contains(id.as_str())
            })
    }
}

/// `theirs` with an id of its own for every object whose id both sides made
/// for different things, and everything of theirs that refers to it
/// following. Merging the result finds nothing more to rename.
pub fn separate<'t>(
    base: &Files,
    ours: &Files,
    theirs: &'t Files,
) -> Result<Cow<'t, Files>, MergeError> {
    let mut renames = Renames::default();
    let mut rename = |kind: Option<Object>, path: &str, object: &[u8]| -> Result<(), MergeError> {
        let file = read(theirs, path)?.ok_or_else(|| MergeError::Malformed(path.to_owned()))?;
        let id = file.get("id").and_then(Value::as_str);
        let id = id.ok_or_else(|| MergeError::Malformed(path.to_owned()))?;
        let new = fresh(id, object);
        if let Some(kind) = kind {
            renames.objects.insert((kind, id.to_owned()), new.clone());
        }
        renames.files.insert(path.to_owned(), new);
        Ok(())
    };

    let old_comps = comps_in(base);
    let mut new_comps = BTreeSet::new();
    for comp in comps_in(theirs) {
        let path = comp_file(comp);
        if !old_comps.contains(comp) && ours.contains_key(&path) {
            let digest = comp_digest(theirs, comp);
            if digest != comp_digest(ours, comp) {
                rename(Some(Object::Comp), &path, digest.as_bytes())?;
                new_comps.insert(comp);
            }
        }
    }
    let (old_layers, our_layers) = (layers_in(base), layers_in(ours));
    for (layer, comps) in layers_in(theirs) {
        if old_layers.contains_key(layer) || !our_layers.contains_key(layer) {
            continue;
        }
        let paths: Vec<String> = comps.iter().map(|c| layer_file(c, layer)).collect();
        let made_once = our_layers[layer] == comps
            && !comps.iter().any(|c| new_comps.contains(c))
            && paths.iter().all(|p| ours.get(p) == theirs.get(p));
        if !made_once {
            for path in &paths {
                rename(Some(Object::Layer), path, &theirs[&paths[0]])?;
            }
        }
    }
    for (dir, kind) in [("assets/", Some(Object::Asset)), ("comments/", None)] {
        for (path, bytes) in under(theirs, dir) {
            if !base.contains_key(path) && ours.get(path).is_some_and(|o| o != bytes) {
                rename(kind, path, bytes)?;
            }
        }
    }

    // Ids inside objects both sides changed.
    let mut edited: HashMap<String, Value> = HashMap::new();
    for (path, bytes) in theirs {
        let Some(file @ (File::Layer | File::Comp | File::Comment | File::Project)) =
            File::of(path)
        else {
            continue;
        };
        let changed = |o: &Vec<u8>, b: &Vec<u8>| b != bytes && o != bytes && o != b;
        if !matches!((ours.get(path), base.get(path)), (Some(o), Some(b)) if changed(o, b)) {
            continue;
        }
        let (Some(b), Some(o), Some(mut t)) =
            (read(base, path)?, read(ours, path)?, read(theirs, path)?)
        else {
            continue;
        };
        let mut found = Vec::new();
        rename_items(
            file,
            Shape::of_file(file),
            [&b, &o],
            &mut t,
            &mut Vec::new(),
            &mut found,
        );
        if file == File::Project {
            let folders = folders_made_twice([&b, &o], &mut t);
            if found.is_empty() && folders.is_empty() {
                continue;
            }
            for (old, new) in folders {
                renames.objects.insert((Object::Folder, old), new);
            }
        } else if found.is_empty() {
            continue;
        }
        if file == File::Layer
            && let Some(layer) = t.get("id").and_then(Value::as_str)
        {
            let (old, new): (Vec<_>, Vec<_>) = found.into_iter().unzip();
            renames.inside(layer, &old, &new);
        }
        edited.insert(path.clone(), t);
    }

    if renames.is_empty() && edited.is_empty() {
        return Ok(Cow::Borrowed(theirs));
    }
    Ok(Cow::Owned(rewrite(theirs, &renames, edited)?))
}

/// Points everything that names one of these layers at another; their own
/// files stay as they are.
pub fn point_layers(files: &Files, ids: &[(String, String)]) -> Result<Files, MergeError> {
    let ids = ids.iter().cloned();
    let renames = Renames {
        objects: ids.map(|(old, new)| ((Object::Layer, old), new)).collect(),
        ..Renames::default()
    };
    rewrite(files, &renames, HashMap::new())
}

/// The files with every object under its new id, and everything that refers
/// to it following. `edited` are those already changed, by path.
pub(super) fn rewrite(
    all: &Files,
    renames: &Renames,
    mut edited: HashMap<String, Value>,
) -> Result<Files, MergeError> {
    let files = &renames.files;
    let mut out = Files::new();
    for (path, bytes) in all {
        let Some(file) = File::of(path) else {
            return Err(MergeError::Malformed(path.clone()));
        };
        if file == File::Lock {
            out.insert(path.clone(), bytes.clone());
            continue;
        }
        let new = files.get(path);
        let mut value = match edited.remove(path) {
            Some(value) => Some(value),
            None if new.is_some() || renames.named_in(bytes) => read(all, path)?,
            None => None,
        };
        if let (Some(new), Some(m)) = (new, value.as_mut().and_then(Value::as_object_mut)) {
            m.insert("id", Value::from(new.as_str()));
            let record = m.get_mut("value").and_then(Value::as_object_mut);
            if let Some(record) = record.filter(|r| r.contains_key("id")) {
                record.insert("id", Value::from(new.as_str()));
            }
        }
        if let Some(value) = &mut value {
            follow(file, value, renames);
        }
        let comp = comp_of(path).map(|comp| {
            files
                .get(&comp_file(comp))
                .map_or(comp.to_owned(), |c| name_of(c))
        });
        let to = match (comp, layer_of(path), new) {
            (Some(comp), Some(layer), new) => {
                layer_file(&comp, &new.map_or(layer.to_owned(), |l| name_of(l)))
            }
            (Some(comp), None, _) => comp_file(&comp),
            (None, _, Some(new)) => {
                let dir = path.split('/').next().unwrap_or_default();
                format!("{dir}/{}.json", name_of(new))
            }
            (None, _, None) => path.clone(),
        };
        out.insert(
            to,
            value.map_or_else(|| bytes.clone(), |value| write(&value)),
        );
    }
    Ok(out)
}

/// Renames items of theirs whose key both sides added to one list for
/// different things.
fn rename_items(
    file: File,
    shape: Shape,
    [base, ours]: [&Value; 2],
    theirs: &mut Value,
    path: &mut Vec<PathPart>,
    found: &mut Vec<(String, String)>,
) {
    if let Shape::Keyed([key], _) = shape {
        let none = Vec::new();
        let (Some(o), Some(t)) = (ours.as_array(), theirs.as_array_mut()) else {
            return;
        };
        let b = base.as_array().unwrap_or(&none);
        let find = |items: &[Value], id: &str| {
            items
                .iter()
                .position(|i| i.get(key).and_then(Value::as_str) == Some(id))
        };
        for item in t {
            let Some(id) = key_of(&[key], item) else {
                continue;
            };
            let Some(at_ours) = find(o, &id) else {
                continue;
            };
            match find(b, &id) {
                Some(at_base) => {
                    path.push(PathPart::from(id.as_str()));
                    let inside = shape.inside(file, path);
                    rename_items(file, inside, [&b[at_base], &o[at_ours]], item, path, found);
                    path.pop();
                }
                None if !item.identical(&o[at_ours]) => {
                    let new = fresh(&id, to_canonical_string(item).as_bytes());
                    if let Some(m) = item.as_object_mut() {
                        m.insert(*key, Value::from(new.as_str()));
                    }
                    found.push((id, new));
                }
                None => {}
            }
        }
        return;
    }
    if matches!(shape, Shape::One | Shape::Order) {
        return;
    }
    let (Some(b), Some(o), Some(t)) = (base.as_object(), ours.as_object(), theirs.as_object_mut())
    else {
        return;
    };
    for (key, value) in t
        .iter_mut()
        .filter(|(_, v)| v.as_array().is_some() || v.as_object().is_some())
    {
        let Some(ours) = o.get_key(key) else { continue };
        path.push(PathPart::Key(key.clone()));
        // A list neither side had before is still one both can add to.
        let base = b.get_key(key).unwrap_or(&Value::Null);
        rename_items(
            file,
            shape.inside(file, path),
            [base, ours],
            value,
            path,
            found,
        );
        path.pop();
    }
}

/// Media folders are members of the project, by id.
fn folders_made_twice(sides: [&Value; 2], theirs: &mut Value) -> Vec<(String, String)> {
    let folders = |v: &Value| {
        v.get("value")
            .and_then(|v| v.get("assetFolders")?.as_object().cloned())
    };
    let [b, o] = sides.map(|side| folders(side).unwrap_or_default());
    let path = ["value", "assetFolders"].map(PathPart::from);
    let Some(mut t) = value_at(theirs, &path).and_then(Value::as_object).cloned() else {
        return Vec::new();
    };
    let twice: Vec<JsString> = t
        .iter()
        .filter(|(id, v)| b.get_key(id).is_none() && o.get_key(id).is_some_and(|o| !o.identical(v)))
        .map(|(id, _)| id.clone())
        .collect();
    let mut out = Vec::new();
    for id in twice {
        let Some(old) = id.as_str() else { continue };
        let mut folder = t.remove_key(&id).expect("listed above");
        let new = fresh(old, to_canonical_string(&folder).as_bytes());
        if let Some(m) = folder.as_object_mut().filter(|m| m.contains_key("id")) {
            m.insert("id", Value::from(new.as_str()));
        }
        t.insert(new.as_str(), folder);
        out.push((old.to_owned(), new));
    }
    if !out.is_empty() {
        put_at(theirs, &path, Some(Value::Object(t)));
    }
    out
}

/// Points everything in one file at the renamed objects.
fn follow(file: File, value: &mut Value, renames: &Renames) {
    // Ids inside a layer first: which layer they are in is still the old id.
    if file == File::Layer && !renames.inner.is_empty() {
        follow_inner(value, renames);
    }
    for reference in REFERENCES.iter().filter(|r| r.file == file) {
        for path in places(value, reference.path) {
            let id = value_at(value, &path).and_then(Value::as_str);
            if let Some(new) = id.and_then(|id| renames.of(reference.to, id)) {
                put_at(value, &path, Some(Value::from(new.as_str())));
            }
        }
    }
    let (list, kind) = match file {
        File::Comp => ("layers", Object::Layer),
        _ => ("assets", Object::Asset),
    };
    for item in order_of(value, list).into_iter().flatten() {
        if let Some(new) = item.as_str().and_then(|id| renames.of(kind, id)) {
            *item = Value::from(new.as_str());
        }
    }
    if file == File::MediaVersions {
        follow_baselines(value, renames);
    }
    if file == File::Layer {
        for (path, id) in expression_layers(value) {
            if let Some(new) = renames.of(Object::Layer, &id)
                && let Some(source) = value_at(value, &path).and_then(Value::as_str)
            {
                let mut text = source.to_owned();
                for (a, b) in quoted(source).into_iter().rev() {
                    if source[a..b] == id {
                        text.replace_range(a..b, new);
                    }
                }
                put_at(value, &path, Some(Value::from(text)));
            }
        }
    }
    for (_, pattern) in OPAQUE.iter().filter(|(f, _)| *f == file) {
        for path in places(value, pattern) {
            if let Some(mut data) = value_at(value, &path).cloned() {
                follow_opaque(&mut data, renames);
                put_at(value, &path, Some(data));
            }
        }
    }
}

/// What an asset was before it named an original is kept by its id.
fn follow_baselines(value: &mut Value, renames: &Renames) {
    let path = ["value", "baselines"].map(PathPart::from);
    let Some(baselines) = value_at(value, &path).and_then(Value::as_object) else {
        return;
    };
    let id = |id: &JsString| {
        let new = id.as_str().and_then(|id| renames.of(Object::Asset, id));
        new.map_or_else(|| id.clone(), |new| JsString::from(new.as_str()))
    };
    let moved: Map = baselines.iter().map(|(k, v)| (id(k), v.clone())).collect();
    put_at(value, &path, Some(Value::Object(moved)));
}

/// A string that is exactly a renamed id. Only ids the app made, long
/// enough that no one's own text is one.
fn follow_opaque(value: &mut Value, renames: &Renames) {
    match value {
        Value::Object(m) => m.iter_mut().for_each(|(_, v)| follow_opaque(v, renames)),
        Value::Array(items) => items.iter_mut().for_each(|v| follow_opaque(v, renames)),
        Value::String(s) => {
            let kinds = [Object::Layer, Object::Comp, Object::Asset];
            let id = s.as_str().filter(|s| s.len() >= 8);
            if let Some(new) =
                id.and_then(|id| kinds.into_iter().find_map(|kind| renames.of(kind, id)))
            {
                *value = Value::from(new.as_str());
            }
        }
        _ => {}
    }
}

/// `pathId` beside a `layerId`, a layer's own path ids, and the addresses of
/// published controls (`<effect>.<parameter>`).
fn follow_inner(value: &mut Value, renames: &Renames) {
    let own = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let new = |layer: &str, id: &str| {
        renames
            .inner
            .get(&(layer.to_owned(), id.to_owned()))
            .cloned()
    };
    for pattern in ["value/followPath", "value/fx/*/inputs/*"] {
        for mut path in places(value, pattern) {
            let at = value_at(value, &path);
            let id = |k: &str| at.and_then(|v| v.get(k)).and_then(Value::as_str);
            if let (Some(layer), Some(id)) = (id("layerId"), id("pathId"))
                && let Some(new) = new(layer, id)
            {
                path.push(PathPart::from("pathId"));
                put_at(value, &path, Some(Value::from(new)));
            }
        }
    }
    for pattern in ["value/d/paths/*/parent", "value/d/shapeAnimators/*/pathId"] {
        for path in places(value, pattern) {
            let id = value_at(value, &path).and_then(Value::as_str);
            if let Some(new) = id.and_then(|id| new(&own, id)) {
                put_at(value, &path, Some(Value::from(new)));
            }
        }
    }
    let controls = value
        .as_object_mut()
        .and_then(|m| m.get_mut("value")?.as_object_mut());
    let controls = controls.and_then(|m| m.get_mut("smartControls")?.as_array_mut());
    for control in controls.into_iter().flatten() {
        let text = |k: &str| control.get(k).and_then(Value::as_str);
        let (Some(layer), Some(path)) = (text("layer"), text("path")) else {
            continue;
        };
        let parts = path
            .split('.')
            .map(|part| new(layer, part).unwrap_or_else(|| part.to_owned()));
        let moved = parts.collect::<Vec<_>>().join(".");
        if let Some(m) = control.as_object_mut() {
            m.insert("path", Value::from(moved));
        }
    }
}
