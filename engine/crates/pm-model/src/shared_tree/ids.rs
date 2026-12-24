//! Ids for the records a merge tells apart by one.

use std::collections::HashSet;

use super::fields::{self, Record, Rule};
use super::{layers, threads};
use crate::canonical::canonical_project;
use crate::hash::sha256;
use crate::json::{JsString, Map, Value};

/// Whether a record that becomes a file lacks an id of its own.
pub(super) fn needs_file_ids(project: &Value) -> bool {
    let unnamed = |records: &[Value]| {
        let mut seen = HashSet::new();
        records.iter().any(|record| match record.get("id") {
            Some(Value::String(id)) => !seen.insert(id),
            _ => record.as_object().is_some(),
        })
    };
    let Some(root) = project.as_object() else {
        return false;
    };
    let comps = root.get("comps").and_then(Value::as_object);
    unnamed(threads(root))
        || comps.is_some_and(|comps| {
            comps
                .values()
                .filter_map(Value::as_object)
                .any(|comp| unnamed(layers(comp)))
        })
}

/// Gives those records ids, and leaves the rest alone.
pub(super) fn assign_file_ids(project: &mut Value) {
    walk(project, false);
}

/// Gives every record a merge tells apart by id one that is its own, for a
/// project about to be shared for the first time: old files have keyframes and
/// path points without. The same project gets the same ids on every Mac, and
/// an id there is stays unless an earlier record in the list has it. Returns
/// whether anything changed; `project` is then in its canonical form, and has
/// to be saved before it is shared.
pub fn assign_ids(project: &mut Value) -> bool {
    // Taken twice, the canonical form loses the open composition.
    if !super::is_canonical(project) {
        *project = canonical_project(std::mem::take(project));
    }
    walk(project, true)
}

/// Says who wrote the messages a person left on this Mac, for the first push
/// from their account: without it, `"user"` means whoever is at the Mac.
/// Returns whether anything changed.
pub fn claim_comments(project: &mut Value, account: &str, name: &str) -> bool {
    let mut changed = false;
    let threads = project
        .as_object_mut()
        .and_then(|p| p.get_mut("comments"))
        .and_then(Value::as_array_mut);
    for thread in threads
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if thread.get("resolvedBy").and_then(Value::as_str) == Some("user")
            && thread.get("resolvedByAccount").is_none()
        {
            thread.insert("resolvedByAccount", Value::from(account));
            changed = true;
        }
        let messages = thread.get_mut("messages").and_then(Value::as_array_mut);
        for message in messages
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            if message.get("author").and_then(Value::as_str) == Some("user")
                && message.get("account").is_none()
            {
                message.insert("account", Value::from(account));
                if message.get("name").is_none() {
                    message.insert("name", Value::from(name));
                }
                changed = true;
            }
        }
    }
    changed
}

/// Where a record is, for an id that every Mac works out alike.
struct Place<'a> {
    within: Option<&'a Place<'a>>,
    step: At<'a>,
}

enum At<'a> {
    Member(&'a [u8]),
    Item(usize),
}

impl Place<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        if let Some(within) = self.within {
            within.write(out);
        }
        match self.step {
            At::Member(name) => out.extend_from_slice(name),
            At::Item(index) => out.extend_from_slice(index.to_string().as_bytes()),
        }
        out.push(0);
    }

    fn member<'a>(&'a self, name: &'a [u8]) -> Place<'a> {
        Place {
            within: Some(self),
            step: At::Member(name),
        }
    }

    /// Twelve characters like a new object's, from the place alone.
    fn id(&self, taken: &HashSet<JsString>) -> JsString {
        let mut seed = Vec::new();
        self.write(&mut seed);
        loop {
            let digest = sha256(&seed);
            let id: String = digest[..12]
                .iter()
                .map(|b| char::from(b"abcdefghijklmnopqrstuvwxyz012345"[usize::from(b % 32)]))
                .collect();
            let id = JsString::from(id);
            if !taken.contains(&id) {
                return id;
            }
            seed.push(1);
        }
    }
}

fn walk(project: &mut Value, deep: bool) -> bool {
    static LAYERS: Rule = Rule::List {
        id: Some("id"),
        of: &Rule::Of(&fields::LAYER),
    };
    static THREADS: Rule = Rule::List {
        id: Some("id"),
        of: &Rule::Of(&fields::COMMENT),
    };
    let mut namer = Namer {
        deep,
        changed: false,
    };
    let Some(root) = project.as_object_mut() else {
        return false;
    };
    let top = Place {
        within: None,
        step: At::Member(b""),
    };
    if deep {
        namer.members(root, &fields::PROJECT, &top);
    }
    if let Some(threads) = root.get_mut("comments") {
        namer.value(threads, &THREADS, &top.member(b"comments"));
    }
    let comps = top.member(b"comps");
    let all = root.get_mut("comps").and_then(Value::as_object_mut);
    for (id, comp) in all.into_iter().flat_map(|c| c.iter_mut()) {
        let Some(comp) = comp.as_object_mut() else {
            continue;
        };
        let place = comps.member(id.as_bytes());
        if deep {
            namer.members(comp, &fields::COMP, &place);
        }
        if let Some(layers) = comp.get_mut("layers") {
            namer.value(layers, &LAYERS, &place.member(b"layers"));
        }
    }
    namer.changed
}

struct Namer {
    /// Whether the lists inside a layer or a comment are looked at too.
    deep: bool,
    changed: bool,
}

impl Namer {
    fn members(&mut self, map: &mut Map, record: &'static Record, place: &Place<'_>) {
        for (key, value) in map.iter_mut() {
            if !matches!(value, Value::Object(_) | Value::Array(_)) {
                continue;
            }
            if let Some(rule) = key.as_str().and_then(|key| record.rule(key)) {
                self.value(value, rule, &place.member(key.as_bytes()));
            }
        }
    }

    fn value(&mut self, value: &mut Value, rule: &'static Rule, place: &Place<'_>) {
        match (rule, value) {
            (Rule::Of(record), Value::Object(map)) => self.members(map, record, place),
            (Rule::Prop | Rule::OpenProp, Value::Object(map)) if super::is_channel(map) => {
                self.members(map, &fields::CHANNEL, place);
            }
            (Rule::Map(of), Value::Object(map)) => {
                for (key, child) in map.iter_mut() {
                    self.value(child, of, &place.member(key.as_bytes()));
                }
            }
            (Rule::List { id, of }, Value::Array(items)) => {
                if let Some(key) = id {
                    self.name(items, key, place);
                }
                if self.deep {
                    for (index, item) in items.iter_mut().enumerate() {
                        let place = Place {
                            within: Some(place),
                            step: At::Item(index),
                        };
                        self.value(item, of, &place);
                    }
                }
            }
            _ => {}
        }
    }

    fn name(&mut self, items: &mut [Value], key: &str, place: &Place<'_>) {
        let mut seen = HashSet::new();
        let nameless: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| match item.get(key) {
                Some(Value::String(id)) => !seen.insert(id),
                _ => item.as_object().is_some(),
            })
            .map(|(index, _)| index)
            .collect();
        if nameless.is_empty() {
            return;
        }
        let mut taken: HashSet<JsString> = seen.into_iter().cloned().collect();
        for index in nameless {
            let id = Place {
                within: Some(place),
                step: At::Item(index),
            }
            .id(&taken);
            if let Some(item) = items[index].as_object_mut() {
                item.insert(key, Value::String(id.clone()));
            }
            taken.insert(id);
            self.changed = true;
        }
    }
}
