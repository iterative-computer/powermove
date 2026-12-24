//! Id-keyed structural operations (docs/rust-engine.md, section 26,
//! amendment 3; contract 5, `docs/engine/rfcs/05-patches.md`).
//!
//! `diffPatches` replaces an array whole when its length or its `id` order
//! changes, so reordering, inserting, or deleting one layer of an 884-layer
//! composition sends (and re-serializes) the whole `layers` array: S5 measured
//! `JSON.stringify` of that array alone at 2.1 ms, over the 2 ms structural
//! budget. The operations here send only what moved:
//!
//! | Operation | Effect on the array at `path` |
//! |---|---|
//! | [`Op::Order`] `{ ids }` | Permutes the elements into the order of `ids` |
//! | [`Op::Insert`] `{ index, value }` | `splice(index, 0, value)`; `value` is an object with a new string `id` |
//! | [`Op::Delete`] `{ id }` | Removes the element whose `id` is `id` |
//! | [`Op::Leaf`] | A `shared/patch.ts` leaf patch, with `applyPatch` semantics |
//!
//! An id-keyed operation requires the array at `path` to be **id-keyed**:
//! every element an object with a string `id`, no two alike. `Order` names
//! every element exactly once; `Insert` adds an id the array does not have;
//! `Delete` names an id it has. Anything else (a missing path, a non-array,
//! an element without an id, an unknown or duplicate id, an index past the
//! end) fails with [`PatchErrorKind::Mismatch`]: the mirror has diverged from
//! the renderer and resynchronizes. As with leaf patches, a failing operation
//! leaves the earlier operations of its batch applied.
//!
//! Revisions: on the revisioned [`crate::Document`], `Order` keeps every
//! element's node (and revision) and stamps the array only when the order
//! actually changes; `Insert` creates one node; `Delete` drops one. The array
//! and its ancestors are stamped whenever it changed. The tree that results is
//! identical, revisions included, to the one id-keyed reconciliation builds
//! from the equivalent whole-array leaf patch (tested).
//!
//! # The generator
//!
//! [`diff_ops`] is `diffPatches` with id-keyed arrays: where `diffPatches`
//! would replace an array whole, and both the old and the new array are
//! id-keyed and share at least one id, it emits, in this order:
//!
//! 1. a `Delete` for each old id the new array lacks, in old order;
//! 2. an `Order` of the surviving ids, when their relative order changed;
//! 3. an `Insert` for each new id, in ascending final index;
//! 4. the ops that turn each surviving element into its new value, addressed
//!    by its final index (recursively, so nested id-keyed arrays get the same
//!    treatment).
//!
//! Arrays that are not id-keyed on both sides, or share no id, fall back to
//! the leaf patch `diffPatches` emits. Object members are visited in UTF-16
//! code unit order (the canonical key order) rather than insertion order, so
//! the generated list is canonical: the same edit always produces the same
//! operations. `apps/desktop/src/shared/patch-ids.ts` is the same generator in
//! TypeScript; the cross-language vectors check that both emit identical
//! lists.

use std::collections::HashMap;

use crate::doc::{Node, NodeKind};
use crate::json::write::{JsonTree, View};
use crate::json::{self, JsString, Map, Value};
use crate::patch::{
    self, MAX_ARRAY_LENGTH, NodeMut, Patch, PatchDecodeError, PatchError, PatchErrorKind, PathPart,
    Tree, clone_patch_value, record_id,
};

/// One operation of a patch stream: a leaf patch or an id-keyed structural
/// operation (see the module documentation).
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// A leaf patch, applied with `applyPatch` semantics.
    Leaf(Patch),
    /// Permute the id-keyed array at `path` into the order of `ids`.
    Order {
        path: Vec<PathPart>,
        ids: Vec<JsString>,
    },
    /// Insert `value` (an object with a string `id` the array lacks) at
    /// `index` of the id-keyed array at `path`.
    Insert {
        path: Vec<PathPart>,
        index: u32,
        value: Value,
    },
    /// Remove the element with `id` from the id-keyed array at `path`.
    Delete { path: Vec<PathPart>, id: JsString },
}

impl From<Patch> for Op {
    fn from(patch: Patch) -> Op {
        Op::Leaf(patch)
    }
}

impl Op {
    /// The path the operation addresses.
    pub fn path(&self) -> &[PathPart] {
        match self {
            Op::Leaf(patch) => &patch.path,
            Op::Order { path, .. } | Op::Insert { path, .. } | Op::Delete { path, .. } => path,
        }
    }

    /// Decodes the JSON form: a `shared/patch.ts` patch object, or an object
    /// with `op` (`"order"`, `"insert"`, `"delete"`) and `path`, plus `ids`,
    /// `index` and `value`, or `id`.
    pub fn from_value(value: &Value) -> Result<Op, PatchDecodeError> {
        let map = value
            .as_object()
            .ok_or(PatchDecodeError("an operation must be an object"))?;
        let Some(kind) = map.get("op") else {
            return Patch::from_value(value).map(Op::Leaf);
        };
        let path = map
            .get("path")
            .and_then(Value::as_array)
            .ok_or(PatchDecodeError("an operation needs a path array"))?
            .iter()
            .map(|part| match part {
                Value::String(s) => Ok(PathPart::Key(s.clone())),
                Value::Number(n) => Ok(PathPart::Index(*n)),
                _ => Err(PatchDecodeError("path parts must be strings or numbers")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let string = |v: Option<&Value>, what: &'static str| {
            v.and_then(Value::as_js_string)
                .cloned()
                .ok_or(PatchDecodeError(what))
        };
        match kind.as_str() {
            Some("order") => {
                let ids = map
                    .get("ids")
                    .and_then(Value::as_array)
                    .ok_or(PatchDecodeError("order needs an ids array"))?
                    .iter()
                    .map(|id| string(Some(id), "order ids must be strings"))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Op::Order { path, ids })
            }
            Some("insert") => {
                let index = map
                    .get("index")
                    .and_then(Value::as_f64)
                    .filter(|n| *n >= 0.0 && n.fract() == 0.0 && *n <= u32::MAX as f64)
                    .ok_or(PatchDecodeError("insert needs a 32-bit index"))?;
                let value = map
                    .get("value")
                    .cloned()
                    .ok_or(PatchDecodeError("insert needs a value"))?;
                Ok(Op::Insert {
                    path,
                    index: index as u32,
                    value,
                })
            }
            Some("delete") => Ok(Op::Delete {
                path,
                id: string(map.get("id"), "delete needs a string id")?,
            }),
            _ => Err(PatchDecodeError("unknown operation")),
        }
    }

    /// The JSON form (see [`Op::from_value`]).
    pub fn to_value(&self) -> Value {
        let (kind, path) = match self {
            Op::Leaf(patch) => return patch.to_value(),
            Op::Order { path, .. } => ("order", path),
            Op::Insert { path, .. } => ("insert", path),
            Op::Delete { path, .. } => ("delete", path),
        };
        let mut map = Map::new();
        map.insert("op", Value::String(kind.into()));
        map.insert(
            "path",
            Value::Array(path.iter().map(PathPart::to_value).collect()),
        );
        match self {
            Op::Order { ids, .. } => {
                map.insert(
                    "ids",
                    Value::Array(ids.iter().cloned().map(Value::String).collect()),
                );
            }
            Op::Insert { index, value, .. } => {
                map.insert("index", Value::Number(*index as f64));
                map.insert("value", value.clone());
            }
            Op::Delete { id, .. } => {
                map.insert("id", Value::String(id.clone()));
            }
            Op::Leaf(_) => unreachable!(),
        }
        Value::Object(map)
    }
}

/// Decodes a JSON list of operations.
pub fn ops_from_value(value: &Value) -> Result<Vec<Op>, PatchDecodeError> {
    value
        .as_array()
        .ok_or(PatchDecodeError("operations must be an array"))?
        .iter()
        .map(Op::from_value)
        .collect()
}

/// Encodes operations in their JSON form.
pub fn ops_to_value(ops: &[Op]) -> Value {
    Value::Array(ops.iter().map(Op::to_value).collect())
}


/// Applies operations in place to a plain document (`None` is `undefined`).
/// Returns whether the JSON-visible document changed.
pub fn apply_ops(root: &mut Option<Value>, ops: &[Op]) -> Result<bool, PatchError> {
    apply_batch(root, ops, 0)
}

/// Applies a batch in order, each operation as [`apply_op`] applies it. A
/// run of deletes on one array is one pass over it ([`delete_run`]), not a
/// search of the array per delete.
pub(crate) fn apply_batch<T: Tree>(
    root: &mut Option<T>,
    ops: &[Op],
    rev: u64,
) -> Result<bool, PatchError> {
    let mut changed = false;
    let mut index = 0;
    while index < ops.len() {
        let length = match &ops[index] {
            Op::Delete { path, .. } => ops[index..]
                .iter()
                .take_while(|op| matches!(op, Op::Delete { path: next, .. } if next == path))
                .count(),
            _ => 1,
        };
        if length == 1 {
            changed |= apply_op(root, &ops[index], index, rev)?;
        } else {
            let run = &ops[index..index + length];
            let Some(node) = root.as_mut() else {
                return Err(mismatch(index, "the document is undefined"));
            };
            let (removed, result) = structural(node, run[0].path(), index, rev, &mut |items| {
                delete_run(items, run, index, rev)
            });
            changed |= removed;
            result?;
        }
        index += length;
    }
    Ok(changed)
}

fn mismatch(index: usize, message: impl Into<String>) -> PatchError {
    PatchError {
        index,
        kind: PatchErrorKind::Mismatch,
        message: message.into(),
    }
}

/// One operation on any tree. Nodes that change are stamped with `rev`.
pub(crate) fn apply_op<T: Tree>(
    root: &mut Option<T>,
    op: &Op,
    index: usize,
    rev: u64,
) -> Result<bool, PatchError> {
    if let Op::Leaf(patch) = op {
        return patch::apply_one(root, patch, index, rev);
    }
    let Some(node) = root.as_mut() else {
        return Err(mismatch(index, "the document is undefined"));
    };
    let mut edit = |items: &mut Vec<T>| match apply_to_array(items, op, index, rev) {
        Ok(changed) => (changed, Ok(())),
        Err(error) => (false, Err(error)),
    };
    let (changed, result) = structural(node, op.path(), index, rev, &mut edit);
    result.map(|()| changed)
}

/// Whether an edit changed its array, and how it ended: a run of deletes that
/// fails part way has still removed the elements before the failure.
type Edited = (bool, Result<(), PatchError>);

/// Runs `edit` on the array at `path`, stamping it and the nodes above it
/// with `rev` when it changed.
fn structural<T: Tree>(
    node: &mut T,
    path: &[PathPart],
    index: usize,
    rev: u64,
    edit: &mut dyn FnMut(&mut Vec<T>) -> Edited,
) -> Edited {
    let edited = match path.split_first() {
        Some((first, rest)) => {
            let key = first.property_key();
            let child = match node.node_mut() {
                NodeMut::Object(map) => map.get_mut(&key),
                NodeMut::Array(items) => key
                    .as_str()
                    .and_then(json::array_index)
                    .and_then(|i| items.get_mut(i as usize)),
                _ => None,
            };
            let Some(child) = child else {
                let message = format!("no member '{}' on the path", key.to_string_lossy());
                return (false, Err(mismatch(index, message)));
            };
            structural(child, rest, index, rev, edit)
        }
        None => match node.node_mut() {
            NodeMut::Array(items) => edit(items),
            _ => {
                let message = "the path does not address an array";
                return (false, Err(mismatch(index, message)));
            }
        },
    };
    if edited.0 {
        node.touch(rev);
    }
    edited
}

/// A run of deletes on one array (`first` is the batch index of the first),
/// with the outcome of applying them one at a time: each id is found in a map
/// of the array read once, and the elements go in one pass at the end.
fn delete_run<T: Tree>(items: &mut Vec<T>, run: &[Op], first: usize, rev: u64) -> Edited {
    // Each id's place, and whether another element has the id too.
    let mut places: HashMap<&JsString, (usize, bool)> = HashMap::with_capacity(items.len());
    for (place, item) in items.iter().enumerate() {
        read_id();
        let Some(id) = item.record_id() else {
            // An element without an id fails a delete on its own terms.
            drop(places);
            return one_at_a_time(items, run, first, rev);
        };
        places
            .entry(id)
            .and_modify(|(_, repeated)| *repeated = true)
            .or_insert((place, false));
    }
    let mut gone = vec![false; items.len()];
    let mut result = Ok(());
    for (offset, op) in run.iter().enumerate() {
        let Op::Delete { id, .. } = op else {
            unreachable!("a run holds deletes only")
        };
        match places.get(id) {
            Some((_, true)) => {
                result = Err(mismatch(first + offset, "the array has duplicate ids"));
                break;
            }
            Some(&(place, false)) if !gone[place] => gone[place] = true,
            // An id the array never had, or one an earlier delete took.
            _ => {
                let message = format!("delete of unknown id '{}'", id.to_string_lossy());
                result = Err(mismatch(first + offset, message));
                break;
            }
        }
    }
    drop(places);
    let removed = gone.contains(&true);
    if removed {
        let mut gone = gone.into_iter();
        items.retain(|_| !gone.next().expect("one flag an element"));
    }
    (removed, result)
}

fn one_at_a_time<T: Tree>(items: &mut Vec<T>, run: &[Op], first: usize, rev: u64) -> Edited {
    let mut changed = false;
    for (offset, op) in run.iter().enumerate() {
        match apply_to_array(items, op, first + offset, rev) {
            Ok(removed) => changed |= removed,
            Err(error) => return (changed, Err(error)),
        }
    }
    (changed, Ok(()))
}

#[cfg(test)]
thread_local! {
    static IDS_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts element ids read by deletes, for the test that holds a batch of
/// deletes to one read of its array.
fn read_id() {
    #[cfg(test)]
    IDS_READ.with(|n| n.set(n.get() + 1));
}

/// The ids of an id-keyed array, or a mismatch.
fn element_id<T: Tree>(item: &T, index: usize) -> Result<&JsString, PatchError> {
    item.record_id()
        .ok_or_else(|| mismatch(index, "an element of the array has no string id"))
}

fn apply_to_array<T: Tree>(
    items: &mut Vec<T>,
    op: &Op,
    index: usize,
    rev: u64,
) -> Result<bool, PatchError> {
    match op {
        Op::Order { ids, .. } => {
            if ids.len() != items.len() {
                return Err(mismatch(
                    index,
                    format!("order names {} ids for {} elements", ids.len(), items.len()),
                ));
            }
            let mut position: HashMap<&JsString, usize> = HashMap::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                if position.insert(element_id(item, index)?, i).is_some() {
                    return Err(mismatch(index, "the array has duplicate ids"));
                }
            }
            let mut source = Vec::with_capacity(ids.len());
            for id in ids {
                // Removing claims the id, so a repeated id is unknown the second time.
                match position.remove(id) {
                    Some(i) => source.push(i),
                    None => {
                        return Err(mismatch(
                            index,
                            format!(
                                "order names unknown or repeated id '{}'",
                                id.to_string_lossy()
                            ),
                        ));
                    }
                }
            }
            if source.iter().enumerate().all(|(to, from)| to == *from) {
                return Ok(false);
            }
            let mut pool: Vec<Option<T>> = std::mem::take(items).into_iter().map(Some).collect();
            items.extend(
                source
                    .into_iter()
                    .map(|from| pool[from].take().expect("each element moves once")),
            );
            Ok(true)
        }
        Op::Insert {
            index: at, value, ..
        } => {
            let at = *at as usize;
            if at > items.len() {
                return Err(mismatch(
                    index,
                    format!("insert at {at} past the end ({})", items.len()),
                ));
            }
            if items.len() >= MAX_ARRAY_LENGTH {
                return Err(patch::limit(index));
            }
            let value = clone_patch_value(Some(value)).unwrap_or(Value::Null);
            let Some(id) = record_id(&value) else {
                return Err(mismatch(index, "an inserted element needs a string id"));
            };
            for item in items.iter() {
                if element_id(item, index)? == id {
                    return Err(mismatch(
                        index,
                        format!("insert of id '{}' already present", id.to_string_lossy()),
                    ));
                }
            }
            items.insert(at, T::create(value, rev));
            Ok(true)
        }
        Op::Delete { id, .. } => {
            let mut found = None;
            for (i, item) in items.iter().enumerate() {
                read_id();
                if element_id(item, index)? == id {
                    if found.is_some() {
                        return Err(mismatch(index, "the array has duplicate ids"));
                    }
                    found = Some(i);
                }
            }
            match found {
                Some(i) => {
                    items.remove(i);
                    Ok(true)
                }
                None => Err(mismatch(
                    index,
                    format!("delete of unknown id '{}'", id.to_string_lossy()),
                )),
            }
        }
        Op::Leaf(_) => unreachable!("leaf patches never reach an array operation"),
    }
}

/// A tree [`diff_ops`] can compare: plain [`Value`]s, and the revisioned
/// document tree ([`crate::doc::Node`]), whose untouched subtrees two
/// versions of a document share.
pub(crate) trait DiffTree: JsonTree + Tree {
    /// The subtree as the JSON value an operation carries (normalized as
    /// `clone_patch_value` normalizes it).
    fn normalized(&self) -> Value;
    /// Whether `other` is this very subtree (shared, so equal without a
    /// look inside). Never true for plain values.
    fn shares(&self, _other: &Self) -> bool {
        false
    }
}

impl DiffTree for Value {
    fn normalized(&self) -> Value {
        self.json_normalized()
    }
}

impl DiffTree for Node {
    fn normalized(&self) -> Value {
        self.to_value().json_normalized()
    }
    fn shares(&self, other: &Node) -> bool {
        match (self.kind(), other.kind()) {
            (NodeKind::Array(x), NodeKind::Array(y)) => std::sync::Arc::ptr_eq(x, y),
            (NodeKind::Object(x), NodeKind::Object(y)) => std::sync::Arc::ptr_eq(x, y),
            _ => false,
        }
    }
}

/// Operations turning `before` into `after` (see the module documentation).
/// `None` is `undefined`.
pub fn diff_ops(before: Option<&Value>, after: Option<&Value>) -> Vec<Op> {
    let mut out = Vec::new();
    diff_into(before, after, &mut Vec::new(), &mut out);
    out
}

/// [`diff_ops`] of two versions of a document subtree: the same operations,
/// without converting either tree. Subtrees the versions share are equal
/// and skipped, so the cost follows what changed, not the subtree's size
/// (a kernel's edit of one layer of a composition with 770,000 keyframes
/// diffed the whole composition as values: 1.6 s).
pub fn diff_node_ops(before: Option<&Node>, after: Option<&Node>) -> Vec<Op> {
    let mut out = Vec::new();
    diff_into(before, after, &mut Vec::new(), &mut out);
    out
}

fn id_keyed<T: DiffTree>(items: &[T]) -> bool {
    let mut seen = std::collections::HashSet::with_capacity(items.len());
    items
        .iter()
        .all(|item| item.record_id().is_some_and(|id| seen.insert(id)))
}

/// `object_is` (SameValue for primitives; never for containers).
fn same_primitive<T: DiffTree>(a: Option<&T>, b: Option<&T>) -> bool {
    match (a.map(JsonTree::view), b.map(JsonTree::view)) {
        (None, None) => true,
        (Some(View::Null), Some(View::Null)) => true,
        (Some(View::Bool(x)), Some(View::Bool(y))) => x == y,
        (Some(View::Number(x)), Some(View::Number(y))) => {
            x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
        }
        (Some(View::String(x)), Some(View::String(y))) => x == y,
        _ => false,
    }
}

fn leaf_set<T: DiffTree>(path: &[PathPart], value: Option<&T>) -> Op {
    Op::Leaf(Patch {
        path: path.to_vec(),
        exists: true,
        value: value.map(T::normalized),
    })
}

fn diff_into<T: DiffTree>(
    before: Option<&T>,
    after: Option<&T>,
    path: &mut Vec<PathPart>,
    out: &mut Vec<Op>,
) {
    if same_primitive(before, after) {
        return;
    }
    if let (Some(b), Some(a)) = (before, after)
        && b.shares(a)
    {
        return;
    }
    match (before.map(JsonTree::view), after.map(JsonTree::view)) {
        (Some(View::Array(b)), Some(View::Array(a))) => diff_arrays(b, a, path, out),
        (Some(View::Object(b)), Some(View::Object(a))) => {
            let mut keys: Vec<&JsString> = b
                .keys()
                .chain(a.keys().filter(|k| b.get(*k).is_none()))
                .collect();
            keys.sort_by(|x, y| x.cmp_utf16(y));
            for key in keys {
                let (x, y) = (b.get(key), a.get(key));
                path.push(PathPart::Key(key.clone()));
                match (x, y) {
                    (Some(_), Some(_)) => diff_into(x, y, path, out),
                    (_, Some(y)) => out.push(Op::Leaf(Patch::set(path.clone(), y.normalized()))),
                    _ => out.push(Op::Leaf(Patch::delete(path.clone()))),
                }
                path.pop();
            }
        }
        _ => out.push(leaf_set(path, after)),
    }
}

fn diff_arrays<T: DiffTree>(b: &[T], a: &[T], path: &mut Vec<PathPart>, out: &mut Vec<Op>) {
    let identity_order_changed = b.len() == a.len()
        && b.iter()
            .zip(a)
            .any(|(x, y)| matches!((x.record_id(), y.record_id()), (Some(i), Some(j)) if i != j));
    if b.len() == a.len() && !identity_order_changed {
        for (i, (x, y)) in b.iter().zip(a).enumerate() {
            path.push(PathPart::Index(i as f64));
            diff_into(Some(x), Some(y), path, out);
            path.pop();
        }
        return;
    }
    let whole = |path: &[PathPart]| {
        Op::Leaf(Patch {
            path: path.to_vec(),
            exists: true,
            value: Some(Value::Array(a.iter().map(T::normalized).collect())),
        })
    };
    if !(id_keyed(b) && id_keyed(a)) {
        out.push(whole(path));
        return;
    }
    let old: HashMap<&JsString, usize> = b
        .iter()
        .enumerate()
        .map(|(i, item)| (item.record_id().expect("id-keyed"), i))
        .collect();
    let new: HashMap<&JsString, usize> = a
        .iter()
        .enumerate()
        .map(|(i, item)| (item.record_id().expect("id-keyed"), i))
        .collect();
    if !b
        .iter()
        .any(|item| new.contains_key(item.record_id().expect("id-keyed")))
    {
        out.push(whole(path));
        return;
    }
    // 1. Deletes, in old order.
    for item in b {
        let id = item.record_id().expect("id-keyed");
        if !new.contains_key(id) {
            out.push(Op::Delete {
                path: path.clone(),
                id: id.clone(),
            });
        }
    }
    // 2. The survivors' new order, when it changed.
    let survivors_old: Vec<&JsString> = b
        .iter()
        .map(|item| item.record_id().expect("id-keyed"))
        .filter(|id| new.contains_key(id))
        .collect();
    let survivors_new: Vec<&JsString> = a
        .iter()
        .map(|item| item.record_id().expect("id-keyed"))
        .filter(|id| old.contains_key(id))
        .collect();
    if survivors_old != survivors_new {
        out.push(Op::Order {
            path: path.clone(),
            ids: survivors_new.into_iter().cloned().collect(),
        });
    }
    // 3. Inserts, in ascending final index.
    for (i, item) in a.iter().enumerate() {
        if !old.contains_key(item.record_id().expect("id-keyed")) {
            out.push(Op::Insert {
                path: path.clone(),
                index: i as u32,
                value: item.normalized(),
            });
        }
    }
    // 4. The survivors' content, at their final indices.
    for (i, item) in a.iter().enumerate() {
        if let Some(&j) = old.get(item.record_id().expect("id-keyed")) {
            path.push(PathPart::Index(i as f64));
            diff_into(Some(&b[j]), Some(item), path, out);
            path.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;
    use crate::path;

    fn v(text: &str) -> Value {
        parse(text).unwrap()
    }

    #[test]
    fn reorder_insert_delete() {
        let before = v(r#"{"layers":[{"id":"a","x":1},{"id":"b"},{"id":"c"}]}"#);
        let after = v(r#"{"layers":[{"id":"c"},{"id":"n","y":2},{"id":"a","x":2}]}"#);
        let ops = diff_ops(Some(&before), Some(&after));
        assert_eq!(
            ops,
            vec![
                Op::Delete {
                    path: path!["layers"].to_vec(),
                    id: "b".into()
                },
                Op::Order {
                    path: path!["layers"].to_vec(),
                    ids: vec!["c".into(), "a".into()]
                },
                Op::Insert {
                    path: path!["layers"].to_vec(),
                    index: 1,
                    value: v(r#"{"id":"n","y":2}"#)
                },
                Op::Leaf(Patch::set(path!["layers", 2, "x"], Value::Number(2.0))),
            ]
        );
        let mut root = Some(before);
        assert!(apply_ops(&mut root, &ops).unwrap());
        assert_eq!(root, Some(after));
    }

    /// `diff_node_ops` of a document and a copy that applied `ops` gives
    /// what `diff_ops` of their values gives.
    fn node_diff_matches(before: &str, ops: &[Op]) -> Vec<Op> {
        let original = crate::Document::new(Some(v(before)), 1);
        let mut edited = original.clone();
        edited.apply_ops_at(ops, 2).unwrap();
        let by_node = diff_node_ops(original.root(), edited.root());
        let by_value = diff_ops(
            original.root().map(Node::to_value).as_ref(),
            edited.root().map(Node::to_value).as_ref(),
        );
        assert_eq!(by_node, by_value);
        by_node
    }

    #[test]
    fn document_versions_diff_as_their_values() {
        let doc = r#"{"layers":[{"id":"a","p":{"x":[{"t":0,"v":1},{"t":1,"v":-0.0}]},"name":"A"},{"id":"b","n":null},{"id":"c","s":"x"}],"w":1920}"#;
        // A leaf, a member added and one removed, a value of another kind.
        node_diff_matches(
            doc,
            &[
                Op::Leaf(Patch::set(
                    path!["layers", 0, "p", "x", 1, "v"],
                    Value::Number(3.0),
                )),
                Op::Leaf(Patch::set(path!["layers", 1, "fresh"], v(r#"{"k":[1,2]}"#))),
                Op::Leaf(Patch::delete(path!["layers", 2, "s"])),
                Op::Leaf(Patch::set(path!["w"], v("[1920]"))),
            ],
        );
        // Id-keyed structure: a delete, an order change, an insert.
        node_diff_matches(
            doc,
            &[
                Op::Delete {
                    path: path!["layers"].to_vec(),
                    id: "b".into(),
                },
                Op::Order {
                    path: path!["layers"].to_vec(),
                    ids: vec!["c".into(), "a".into()],
                },
                Op::Insert {
                    path: path!["layers"].to_vec(),
                    index: 1,
                    value: v(r#"{"id":"n","y":2}"#),
                },
            ],
        );
        // Rewriting a value with itself changes nothing.
        assert!(
            node_diff_matches(
                doc,
                &[Op::Leaf(Patch::set(
                    path!["layers", 0, "name"],
                    v(r#""A""#)
                ))]
            )
            .is_empty()
        );
    }

    #[test]
    fn document_versions_compare_only_what_changed() {
        // A composition far too large to walk: one changed leaf is one op,
        // found without visiting the shared layers.
        let layers: Vec<Value> = (0..2000)
            .map(|i| {
                v(&format!(
                    r#"{{"id":"L{i}","k":[{}]}}"#,
                    (0..200)
                        .map(|t| format!(r#"{{"t":{t},"v":{t}}}"#))
                        .collect::<Vec<_>>()
                        .join(",")
                ))
            })
            .collect();
        let mut root = Map::new();
        root.insert("layers", Value::Array(layers));
        let original = crate::Document::new(Some(Value::Object(root)), 1);
        let mut edited = original.clone();
        edited
            .apply_at(
                &[Patch::set(
                    path!["layers", 1500, "k", 3, "v"],
                    Value::Number(9.0),
                )],
                2,
            )
            .unwrap();
        let started = std::time::Instant::now();
        let ops = diff_node_ops(original.root(), edited.root());
        let took = started.elapsed();
        assert_eq!(
            ops,
            vec![Op::Leaf(Patch::set(
                path!["layers", 1500, "k", 3, "v"],
                Value::Number(9.0)
            ))]
        );
        // Converting and diffing the 400,000 keyframes takes far longer.
        assert!(took < std::time::Duration::from_millis(50), "{took:?}");
    }

    #[test]
    fn falls_back_without_ids() {
        let before =
            v(r#"{"a":[1,2],"b":[{"id":"x"},{"name":"no id"}],"c":[{"id":"x"},{"id":"x"}]}"#);
        let after = v(r#"{"a":[2],"b":[{"name":"no id"}],"c":[{"id":"x"}]}"#);
        let ops = diff_ops(Some(&before), Some(&after));
        assert!(ops.iter().all(|op| matches!(op, Op::Leaf(_))), "{ops:?}");
        assert_eq!(ops.len(), 3);
    }

    #[test]
    fn mismatches() {
        let doc = v(r#"{"l":[{"id":"a"},{"id":"b"}],"n":[{"x":1}],"o":{}}"#);
        let cases = [
            Op::Delete {
                path: path!["l"].to_vec(),
                id: "z".into(),
            },
            Op::Delete {
                path: path!["n"].to_vec(),
                id: "a".into(),
            },
            Op::Delete {
                path: path!["o"].to_vec(),
                id: "a".into(),
            },
            Op::Delete {
                path: path!["missing"].to_vec(),
                id: "a".into(),
            },
            Op::Order {
                path: path!["l"].to_vec(),
                ids: vec!["a".into()],
            },
            Op::Order {
                path: path!["l"].to_vec(),
                ids: vec!["a".into(), "a".into()],
            },
            Op::Insert {
                path: path!["l"].to_vec(),
                index: 3,
                value: v(r#"{"id":"c"}"#),
            },
            Op::Insert {
                path: path!["l"].to_vec(),
                index: 0,
                value: v(r#"{"id":"a"}"#),
            },
            Op::Insert {
                path: path!["l"].to_vec(),
                index: 0,
                value: v(r#"{"id":1}"#),
            },
        ];
        for op in cases {
            let mut root = Some(doc.clone());
            let err = apply_ops(&mut root, std::slice::from_ref(&op)).unwrap_err();
            assert_eq!(err.kind, PatchErrorKind::Mismatch, "{op:?}");
            assert_eq!(
                root.as_ref(),
                Some(&doc),
                "{op:?} left the document unchanged"
            );
        }
        let mut undefined = None;
        let op = Op::Delete {
            path: vec![],
            id: "a".into(),
        };
        assert_eq!(
            apply_ops(&mut undefined, &[op]).unwrap_err().kind,
            PatchErrorKind::Mismatch
        );
    }

    /// The batch as it was applied before runs of deletes: every operation
    /// on its own.
    fn one_by_one<T: Tree>(root: &mut Option<T>, ops: &[Op], rev: u64) -> Result<bool, PatchError> {
        let mut changed = false;
        for (index, op) in ops.iter().enumerate() {
            changed |= apply_op(root, op, index, rev)?;
        }
        Ok(changed)
    }

    /// Every node's revision, in document order.
    fn revisions(node: &Node, out: &mut Vec<u64>) {
        out.push(node.rev());
        match node.kind() {
            NodeKind::Array(items) => items.iter().for_each(|item| revisions(item, out)),
            NodeKind::Object(map) => map.iter().for_each(|(_, member)| revisions(member, out)),
            _ => {}
        }
    }

    /// Both ways of applying `ops` to `doc`, as plain values and as a
    /// revisioned tree, end the same: result, document and revisions.
    fn same_as_one_by_one(doc: &Value, ops: &[Op]) -> Result<bool, PatchError> {
        let (mut batched, mut single) = (Some(doc.clone()), Some(doc.clone()));
        let result = apply_ops(&mut batched, ops);
        assert_eq!(
            result,
            one_by_one(&mut single, ops, 0),
            "{ops:?} on {doc:?}"
        );
        assert_eq!(batched, single, "{ops:?} on {doc:?}");

        let node = Some(Node::from_value(doc.clone(), 1));
        let (mut batched, mut single) = (node.clone(), node);
        assert_eq!(apply_batch(&mut batched, ops, 2), result);
        assert_eq!(one_by_one(&mut single, ops, 2), result);
        let stamps = |root: &Option<Node>| {
            let mut out = Vec::new();
            revisions(root.as_ref().unwrap(), &mut out);
            (root.as_ref().unwrap().to_value(), out)
        };
        assert_eq!(stamps(&batched), stamps(&single), "{ops:?} on {doc:?}");
        result
    }

    fn delete(array: &str, id: &str) -> Op {
        Op::Delete {
            path: path![array].to_vec(),
            id: id.into(),
        }
    }

    #[test]
    fn a_run_of_deletes_ends_as_each_delete_alone() {
        let doc = v(r#"{"l":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"d"}],"m":[{"id":"a"}]}"#);
        let run = |ids: &[&str]| ids.iter().map(|id| delete("l", id)).collect::<Vec<_>>();
        assert_eq!(same_as_one_by_one(&doc, &run(&["c", "a", "d"])), Ok(true));
        // An unknown id, and an id an earlier delete took: the deletes before
        // it stay applied.
        let unknown = same_as_one_by_one(&doc, &run(&["b", "x", "a"])).unwrap_err();
        assert_eq!((unknown.index, unknown.kind), (1, PatchErrorKind::Mismatch));
        let twice = same_as_one_by_one(&doc, &run(&["b", "a", "b", "c"])).unwrap_err();
        assert_eq!(twice.index, 2);
        // A run ends where the array changes.
        let mut mixed = run(&["a", "b"]);
        mixed.push(delete("m", "a"));
        mixed.extend(run(&["c", "d"]));
        assert_eq!(same_as_one_by_one(&doc, &mixed), Ok(true));
        // A repeated id fails the delete that names it, wherever it sits.
        let repeated = v(r#"{"l":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"b"}]}"#);
        let failed = same_as_one_by_one(&repeated, &run(&["a", "b", "c"])).unwrap_err();
        assert_eq!(failed.index, 1);
        // An element without an id fails the first delete, unless the id it
        // names repeats before that element.
        for doc in [
            r#"{"l":[{"id":"a"},{"n":1},{"id":"b"}]}"#,
            r#"{"l":[{"id":"a"},{"id":"a"},{"n":1}]}"#,
            r#"{"l":[{"id":"a"},7,{"id":"a"}]}"#,
            r#"{"l":[{"id":1},{"id":"a"}]}"#,
        ] {
            let failed = same_as_one_by_one(&v(doc), &run(&["a", "b"])).unwrap_err();
            assert_eq!(failed.index, 0);
        }
        for doc in [r#"{"l":{"id":"a"}}"#, r#"{"k":[]}"#, r#"{"l":[]}"#] {
            let failed = same_as_one_by_one(&v(doc), &run(&["a", "b"])).unwrap_err();
            assert_eq!(failed.index, 0);
        }
        let mut undefined = None;
        assert_eq!(
            apply_ops(&mut undefined, &run(&["a", "b"])),
            one_by_one(&mut None::<Value>, &run(&["a", "b"]), 0)
        );
    }

    #[test]
    fn batches_end_as_their_operations_one_by_one() {
        // splitmix64.
        let mut state = 11u64;
        let mut below = |n: u64| {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % n
        };
        const IDS: [&str; 5] = ["a", "b", "c", "d", "e"];
        const ARRAYS: [&str; 3] = ["l", "m", "gone"];
        for _ in 0..40_000 {
            // Arrays of up to seven elements: ids repeat, and now and then an
            // element has none.
            let mut array = |below: &mut dyn FnMut(u64) -> u64| {
                let items = (0..below(8))
                    .map(|_| match below(24) {
                        0 => v(r#"{"n":1}"#),
                        1 => v("7"),
                        2 => v(r#"{"id":3}"#),
                        n => v(&format!(r#"{{"id":"{}","n":{n}}}"#, IDS[(n % 5) as usize])),
                    })
                    .collect();
                Value::Array(items)
            };
            let mut doc = Map::new();
            doc.insert("l", array(&mut below));
            doc.insert("m", array(&mut below));
            let ops: Vec<Op> = (0..below(9))
                .map(|_| {
                    let id = IDS[below(5) as usize];
                    match below(12) {
                        0 => Op::Insert {
                            path: path!["l"].to_vec(),
                            index: below(4) as u32,
                            value: v(&format!(r#"{{"id":"{id}"}}"#)),
                        },
                        1 => Op::Leaf(Patch::set(path!["l", 0, "n"], Value::Number(9.0))),
                        2 => Op::Order {
                            path: path!["l"].to_vec(),
                            ids: vec![id.into()],
                        },
                        3 | 4 => delete(ARRAYS[below(3) as usize], id),
                        _ => delete("l", id),
                    }
                })
                .collect();
            let _ = same_as_one_by_one(&Value::Object(doc), &ops);
        }
    }

    #[test]
    fn a_run_of_deletes_reads_its_array_once() {
        for count in [10_000usize, 20_000] {
            let items = (0..count)
                .map(|n| v(&format!(r#"{{"id":"i{n}"}}"#)))
                .collect();
            let mut doc = Map::new();
            doc.insert("l", Value::Array(items));
            let mut root = Some(Value::Object(doc));
            // Every other element, last first.
            let ops: Vec<Op> = (0..count)
                .rev()
                .step_by(2)
                .map(|n| delete("l", &format!("i{n}")))
                .collect();
            let before = IDS_READ.with(std::cell::Cell::get);
            assert_eq!(apply_ops(&mut root, &ops), Ok(true));
            assert_eq!(IDS_READ.with(std::cell::Cell::get) - before, count as u64);
            let left = root.unwrap();
            let left = left.get("l").unwrap().as_array().unwrap();
            assert_eq!(left.len(), count / 2);
            assert!(left.iter().enumerate().all(|(n, item)| {
                item.get("id").and_then(Value::as_str) == Some(format!("i{}", 2 * n).as_str())
            }));
        }
    }

    #[test]
    fn json_form_round_trips() {
        let ops = vec![
            Op::Leaf(Patch::set(path!["a", 0], Value::Bool(true))),
            Op::Leaf(Patch::delete(path!["b"])),
            Op::Leaf(Patch {
                path: path!["c"].to_vec(),
                exists: true,
                value: None,
            }),
            Op::Order {
                path: path!["l"].to_vec(),
                ids: vec!["x".into(), "y".into()],
            },
            Op::Insert {
                path: path!["l"].to_vec(),
                index: 4,
                value: v(r#"{"id":"q"}"#),
            },
            Op::Delete {
                path: vec![],
                id: "x".into(),
            },
        ];
        let value = ops_to_value(&ops);
        assert_eq!(ops_from_value(&value).unwrap(), ops);
        assert!(Op::from_value(&v(r#"{"op":"move","path":[]}"#)).is_err());
        assert!(Op::from_value(&v(r#"{"op":"insert","path":[],"index":-1,"value":{}}"#)).is_err());
    }
}
