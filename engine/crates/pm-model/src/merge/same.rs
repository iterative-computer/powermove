//! The same thing made on both sides.
//!
//! Two people who add one effect, one caption or one layer each make it under
//! an id of its own. Where the two are the same in all but their ids they are
//! one thing, and both sides take the smaller id, so it doesn't matter who
//! merges. What one side made twice stays twice.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::separate::{Renames, rewrite};
use super::{
    File, MergeError, Object, Shape, comp_file, comps_in, key_of, layer_file, layers_in, put_at,
    read, under, value_at,
};
use crate::json::{JsString, Map, Value, to_canonical_string};
use crate::patch::PathPart;
use crate::shared_tree::Files;

/// The lists a person adds to, whose items' ids say nothing.
const MADE: [&str; 11] = [
    "animators",
    "audioFx",
    "cues",
    "fx",
    "markers",
    "masks",
    "paths",
    "shapeAnimators",
    "stops",
    "styles",
    "vertices",
];

/// One side, as far as it was changed here.
type Sides<'f> = [Cow<'f, Files>; 2];

/// What a side made, by its text without ids: each one's id, and the ids
/// inside it in order.
type Made = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// Both sides with one id for what they both made.
pub(super) fn unite<'f>(base: &Files, mut sides: Sides<'f>) -> Result<Sides<'f>, MergeError> {
    // What refers to it is the same only once it is: a layer in a new group.
    loop {
        let mut renames = [Renames::default(), Renames::default()];
        let mut edited = [HashMap::new(), HashMap::new()];
        items(base, &sides, &mut renames, &mut edited)?;
        let kept = objects(base, &sides, &mut renames)?;
        if renames.iter().all(Renames::is_empty) && edited.iter().all(HashMap::is_empty) {
            return Ok(sides);
        }
        for ((side, renames), edited) in sides.iter_mut().zip(renames).zip(edited) {
            if !renames.is_empty() || !edited.is_empty() {
                *side = Cow::Owned(rewrite(side, &renames, edited)?);
            }
        }
        // Their inner ids too.
        for (from, dir) in kept {
            let files = under(&sides[from], &dir);
            let files: Vec<_> = files.map(|(p, b)| (p.clone(), b.clone())).collect();
            sides[1 - from].to_mut().extend(files);
        }
    }
}

/// Pairs what both sides made: calls `one` with the side whose ids go, its
/// ids and those that stay, the thing's own first.
fn pair([ours, theirs]: [Made; 2], mut one: impl FnMut(usize, &[String], &[String])) {
    for (text, o) in &ours {
        let there = theirs.get(text).into_iter().flatten();
        for ((o, inside_o), (t, inside_t)) in o.iter().zip(there) {
            let all = |id: &String, inside: &[String]| [std::slice::from_ref(id), inside].concat();
            let (o, t) = (all(o, inside_o), all(t, inside_t));
            if o[0] < t[0] {
                one(1, &t, &o);
            } else {
                one(0, &o, &t);
            }
        }
    }
}

/// The ids of what a person made inside `value`, in order.
fn inner(file: File, shape: Shape, value: &Value, path: &mut Vec<PathPart>, out: &mut Vec<String>) {
    match (shape, value) {
        (Shape::Keyed(keys, _), Value::Array(items)) => {
            let made = is_made(path) || path.last().is_some_and(|p| is(p, "kf"));
            for item in items {
                let Some(id) = key_of(keys, item) else {
                    continue;
                };
                if made {
                    out.push(id.clone());
                }
                path.push(PathPart::from(id.as_str()));
                inner(file, shape.inside(file, path), item, path, out);
                path.pop();
            }
        }
        (Shape::One | Shape::Order | Shape::Data, _) => {}
        (_, Value::Object(members)) => {
            for (key, member) in members.iter() {
                path.push(PathPart::Key(key.clone()));
                inner(file, shape.inside(file, path), member, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

fn is(part: &PathPart, name: &str) -> bool {
    matches!(part, PathPart::Key(key) if key == name)
}

fn is_made(path: &[PathPart]) -> bool {
    path.last()
        .is_some_and(|part| MADE.iter().any(|name| is(part, name)))
}

/// What a person wrote, which refers to nothing.
const WORDS: [&str; 3] = ["label", "name", "text"];

/// `value` as text, with a number for each of `ids`.
fn text(value: &Value, ids: &HashMap<&str, usize>) -> String {
    fn blank(value: &mut Value, ids: &HashMap<&str, usize>) {
        match value {
            Value::Object(m) => {
                let written = |key: &JsString| WORDS.iter().any(|word| key == word);
                let rest = m.iter_mut().filter(|(key, _)| !written(key));
                rest.for_each(|(_, v)| blank(v, ids));
            }
            Value::Array(items) => items.iter_mut().for_each(|v| blank(v, ids)),
            Value::String(s) => {
                let Some(s) = s.as_str() else { return };
                // A published control's address: `<effect>.<parameter>`.
                if s.split('.').any(|part| ids.contains_key(part)) {
                    let known = |part: &str| ids.get(part).map(|n| format!("#{n}"));
                    let parts = s
                        .split('.')
                        .map(|part| known(part).unwrap_or(part.to_owned()));
                    *value = Value::from(parts.collect::<Vec<_>>().join("."));
                }
            }
            _ => {}
        }
    }
    let mut value = value.clone();
    blank(&mut value, ids);
    to_canonical_string(&value)
}

fn numbered(ids: &[String]) -> HashMap<&str, usize> {
    let ids = ids.iter().enumerate();
    ids.map(|(n, id)| (id.as_str(), n)).collect()
}

/// An object's file, the ids in it and its text.
fn whole(
    files: &Files,
    path: &str,
    file: File,
) -> Result<(String, Vec<String>, String), MergeError> {
    let value = read(files, path)?.ok_or_else(|| MergeError::Malformed(path.to_owned()))?;
    let id = value.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| MergeError::Malformed(path.to_owned()))?;
    let mut ids = vec![id.to_owned()];
    inner(
        file,
        Shape::of_file(file),
        &value,
        &mut Vec::new(),
        &mut ids,
    );
    let text = text(&value, &numbered(&ids));
    Ok((ids.remove(0), ids, text))
}

/// Compositions, layers and assets both sides made. Gives the files to take
/// from the side whose ids stay.
fn objects(
    base: &Files,
    sides: &Sides<'_>,
    renames: &mut [Renames; 2],
) -> Result<Vec<(usize, String)>, MergeError> {
    let mut kept = Vec::new();
    let known = [base, &sides[0], &sides[1]].map(comps_in);
    let new_comps = [1, 2].map(|side| {
        let elsewhere = |c: &&str| known[0].contains(c) || known[3 - side].contains(c);
        let new = known[side].iter().copied().filter(|c| !elsewhere(c));
        new.collect::<BTreeSet<&str>>()
    });
    if new_comps.iter().all(|new| !new.is_empty()) {
        // By the names of the files: a composition's id, then each layer's in
        // the order it has them, each followed by the ids in it.
        let mut made = [Made::new(), Made::new()];
        let mut layers: HashMap<String, Vec<(String, Vec<String>)>> = HashMap::new();
        for (side, made) in made.iter_mut().enumerate() {
            for comp in &new_comps[side] {
                let (id, inside, text, list) = composition(&sides[side], comp)?;
                layers.insert(id.clone(), list);
                made.entry(text).or_default().insert(id, inside);
            }
        }
        pair(made, |side, gone, stay| {
            let renames = &mut renames[side];
            let to = |id: &str| (Object::Comp, id.to_owned());
            renames.objects.insert(to(&gone[0]), stay[0].clone());
            let [from, into] = [gone, stay].map(|ids| super::comp_path(&ids[0]));
            renames.files.insert(from.clone(), stay[0].clone());
            let dir = from.trim_end_matches("comp.json");
            for ((old, inside), (new, instead)) in layers[&gone[0]].iter().zip(&layers[&stay[0]]) {
                let to = (Object::Layer, old.clone());
                renames.objects.insert(to, new.clone());
                let file = format!("{dir}layers/{}.json", super::name_of(old));
                renames.files.insert(file, new.clone());
                renames.inside(old, inside, instead);
            }
            kept.push((1 - side, into.trim_end_matches("comp.json").to_owned()));
        });
    }

    let at = [base, &sides[0], &sides[1]].map(layers_in);
    let mut made = [Made::new(), Made::new()];
    let new_layers = [1, 2].map(|side| {
        let mut new = Vec::new();
        for (layer, comps) in &at[side] {
            if let [comp] = comps[..]
                && !at[0].contains_key(layer)
                && !at[3 - side].contains_key(layer)
                && known[3 - side].contains(comp)
            {
                new.push((comp, layer_file(comp, layer)));
            }
        }
        new
    });
    if new_layers.iter().all(|new| !new.is_empty()) {
        let mut paths = HashMap::new();
        for (side, made) in made.iter_mut().enumerate() {
            for (comp, path) in &new_layers[side] {
                let (id, inside, text) = whole(&sides[side], path, File::Layer)?;
                paths.insert(id.clone(), path);
                let text = format!("{comp} {text}");
                made.entry(text).or_default().insert(id, inside);
            }
        }
        pair(made, |side, gone, stay| {
            let renames = &mut renames[side];
            let to = (Object::Layer, gone[0].clone());
            renames.objects.insert(to, stay[0].clone());
            let file = paths[&gone[0]].clone();
            renames.files.insert(file, stay[0].clone());
            renames.inside(&gone[0], &gone[1..], &stay[1..]);
            kept.push((1 - side, paths[&stay[0]].clone()));
        });
    }

    let mut made = [Made::new(), Made::new()];
    let new_assets = [0, 1].map(|side| {
        let new =
            |path: &&String| !base.contains_key(*path) && !sides[1 - side].contains_key(*path);
        let assets = under(&sides[side], "assets/").map(|(path, _)| path);
        assets.filter(new).collect::<Vec<_>>()
    });
    if new_assets.iter().all(|new| !new.is_empty()) {
        let mut paths = HashMap::new();
        for (side, made) in made.iter_mut().enumerate() {
            for path in &new_assets[side] {
                let (id, _, text) = whole(&sides[side], path, File::Asset)?;
                paths.insert(id.clone(), *path);
                made.entry(text).or_default().insert(id, Vec::new());
            }
        }
        pair(made, |side, gone, stay| {
            let to = (Object::Asset, gone[0].clone());
            renames[side].objects.insert(to, stay[0].clone());
            let file = paths[&gone[0]].clone();
            renames[side].files.insert(file, stay[0].clone());
        });
    }
    Ok(kept)
}

/// A composition with its layers: its id, every id in it, its text, and each
/// layer's id with those in it.
#[allow(clippy::type_complexity)]
fn composition(
    files: &Files,
    comp: &str,
) -> Result<(String, Vec<String>, String, Vec<(String, Vec<String>)>), MergeError> {
    let path = comp_file(comp);
    let (id, inside, _) = whole(files, &path, File::Comp)?;
    let value = read(files, &path)?.expect("just read");
    let listed = value.get("layers").and_then(Value::as_array);
    let mut layers = Vec::new();
    let mut ids = [std::slice::from_ref(&id), &inside].concat();
    for layer in listed.into_iter().flatten().filter_map(Value::as_str) {
        let file = layer_file(comp, &super::name_of(layer));
        let (layer, inside, _) = whole(files, &file, File::Layer)?;
        ids.push(layer.clone());
        layers.push((layer, inside));
    }
    let mut all = text(&value, &numbered(&ids));
    for (layer, inside) in &layers {
        let file = read(files, &layer_file(comp, &super::name_of(layer)))?.expect("just read");
        // Ids inside a layer are its own: a copy keeps the effects' ids.
        let ids = [&ids, &inside[..]].concat();
        all.push_str(&text(&file, &numbered(&ids)));
    }
    Ok((id, inside, all, layers))
}

/// Effects, captions, markers and the like that both sides added to one
/// object, and media folders.
fn items(
    base: &Files,
    sides: &Sides<'_>,
    renames: &mut [Renames; 2],
    edited: &mut [HashMap<String, Value>; 2],
) -> Result<(), MergeError> {
    for (path, b) in base {
        let Some(file @ (File::Layer | File::Comp | File::Project)) = File::of(path) else {
            continue;
        };
        let [Some(o), Some(t)] = [0, 1].map(|side| sides[side].get(path)) else {
            continue;
        };
        if o == b || t == b || o == t {
            continue;
        }
        let base = read(base, path)?.expect("listed");
        let mut now = [0, 1].map(|side| read(&sides[side], path));
        let [Ok(Some(o)), Ok(Some(t))] = &mut now else {
            return Err(MergeError::Malformed(path.clone()));
        };
        let mut found = [Vec::new(), Vec::new()];
        let shape = Shape::of_file(file);
        lists(
            file,
            shape,
            &base,
            [&mut *o, &mut *t],
            &mut Vec::new(),
            &mut found,
        );
        let layer = o.get("id").and_then(Value::as_str).unwrap_or_default();
        for (side, found) in found.iter().enumerate() {
            for (gone, stay) in found.iter().filter(|_| file == File::Layer) {
                renames[side].inside(layer, gone, stay);
            }
        }
        let mut changed = found.map(|found| !found.is_empty());
        if file == File::Project {
            for (side, old, new) in folders(&base, [&mut *o, &mut *t]) {
                renames[side].objects.insert((Object::Folder, old), new);
                changed[side] = true;
            }
        }
        for (side, value) in now.into_iter().enumerate() {
            if let (true, Ok(Some(value))) = (changed[side], value) {
                edited[side].insert(path.clone(), value);
            }
        }
    }
    Ok(())
}

/// Gives each item both sides added to a list inside `sides` the ids one of
/// them has, and says which went: the side's ids, and those instead.
fn lists(
    file: File,
    shape: Shape,
    base: &Value,
    sides: [&mut Value; 2],
    path: &mut Vec<PathPart>,
    found: &mut [Vec<(Vec<String>, Vec<String>)>; 2],
) {
    let [ours, theirs] = sides;
    if let Shape::Keyed([key], _) = shape {
        let none = Vec::new();
        let b = base.as_array().unwrap_or(&none);
        let (Some(o), Some(t)) = (ours.as_array_mut(), theirs.as_array_mut()) else {
            return;
        };
        let place = |items: &[Value], id: &str| {
            let is = |item: &Value| item.get(key).and_then(Value::as_str) == Some(id);
            items.iter().position(is)
        };
        for item in o.iter_mut() {
            let Some(id) = key_of(&[key], item) else {
                continue;
            };
            let Some(there) = place(t, &id) else { continue };
            path.push(PathPart::from(id.as_str()));
            let base = place(b, &id).map_or(&Value::Null, |at| &b[at]);
            let inside = shape.inside(file, path);
            lists(file, inside, base, [item, &mut t[there]], path, found);
            path.pop();
        }
        if !is_made(path) {
            return;
        }
        let mut made = [Made::new(), Made::new()];
        for (made, [here, there]) in made.iter_mut().zip([[&*o, &*t], [&*t, &*o]]) {
            for item in here {
                let Some(id) = key_of(&[key], item) else {
                    continue;
                };
                if place(b, &id).is_some() || place(there, &id).is_some() {
                    continue;
                }
                let mut ids = vec![id.clone()];
                path.push(PathPart::from(id.as_str()));
                inner(file, shape.inside(file, path), item, path, &mut ids);
                path.pop();
                let text = text(item, &numbered(&ids));
                made.entry(text).or_default().insert(id, ids.split_off(1));
            }
        }
        let mut one = Vec::new();
        pair(made, |side, gone, stay| {
            one.push((side, gone.to_vec(), stay.to_vec()));
        });
        for (side, gone, stay) in one {
            let (from, into) = if side == 0 {
                (&*t, &mut *o)
            } else {
                (&*o, &mut *t)
            };
            let item = place(from, &stay[0]).map(|at| from[at].clone());
            if let (Some(item), Some(at)) = (item, place(into, &gone[0])) {
                into[at] = item;
                found[side].push((gone, stay));
            }
        }
        return;
    }
    if matches!(shape, Shape::One | Shape::Order | Shape::Data) {
        return;
    }
    let (Some(o), Some(t)) = (ours.as_object_mut(), theirs.as_object_mut()) else {
        return;
    };
    for (key, ours) in o.iter_mut() {
        let Some(theirs) = t.get_key_mut(key) else {
            continue;
        };
        path.push(PathPart::Key(key.clone()));
        // A list neither side had before is still one both can add to.
        let base = base.as_object().and_then(|b| b.get_key(key));
        let inside = shape.inside(file, path);
        lists(
            file,
            inside,
            base.unwrap_or(&Value::Null),
            [ours, theirs],
            path,
            found,
        );
        path.pop();
    }
}

/// Media folders are members of the project, by id.
fn folders(base: &Value, sides: [&mut Value; 2]) -> Vec<(usize, String, String)> {
    let path = ["value", "assetFolders"].map(PathPart::from);
    let all = |project: &Value| value_at(project, &path).and_then(Value::as_object).cloned();
    let b = all(base).unwrap_or_default();
    let [Some(o), Some(t)] = sides.each_ref().map(|side| all(side)) else {
        return Vec::new();
    };
    let made = [[&o, &t], [&t, &o]].map(|[here, there]| {
        let mut made = Made::new();
        let new = |id: &JsString| b.get_key(id).is_none() && there.get_key(id).is_none();
        for (id, folder) in here.iter().filter(|(id, _)| new(id)) {
            if let Some(id) = id.as_str() {
                let text = text(folder, &HashMap::from([(id, 0)]));
                made.entry(text)
                    .or_default()
                    .insert(id.to_owned(), Vec::new());
            }
        }
        made
    });
    let mut out = Vec::new();
    pair(made, |side, gone, stay| {
        out.push((side, gone[0].clone(), stay[0].clone()));
    });
    for (side, project) in sides.into_iter().enumerate() {
        let gone: HashMap<&str, &str> = out
            .iter()
            .filter(|(s, ..)| *s == side)
            .map(|(_, old, new)| (old.as_str(), new.as_str()))
            .collect();
        if gone.is_empty() {
            continue;
        }
        let [here, there] = if side == 0 { [&o, &t] } else { [&t, &o] };
        let folders =
            here.iter().map(
                |(id, folder)| match id.as_str().and_then(|id| gone.get(id)) {
                    Some(new) => (
                        JsString::from(*new),
                        there.get(new).cloned().unwrap_or_default(),
                    ),
                    None => (id.clone(), folder.clone()),
                },
            );
        let folders: Map = folders.collect();
        put_at(project, &path, Some(Value::Object(folders)));
    }
    out
}
