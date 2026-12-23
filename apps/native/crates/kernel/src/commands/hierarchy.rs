//! The group tree of one composition, read once.
//!
//! A layer's `group` names the first layer of `type: "group"` with that id
//! (`groupAncestors` in `legacy/core/layer-groups.ts`). Commands ask for a
//! layer's ancestors, a group's members and inherited locks once per layer
//! or per selected group; here each answer follows parent or child indices
//! instead of searching the layers again.
//!
//! The answers are the old walk's for every document, malformed ones
//! included: a dangling `group`, a cycle, layers without an id, and ids that
//! repeat (a layer whose id a different group holds ends its walk at that
//! group, before visiting it).

use std::collections::{HashMap, HashSet};

use pm_model::{Node, Value};

use super::values;
use crate::model;

/// What the tree reads of one layer.
struct Head<'a> {
    id: Option<&'a str>,
    group: Option<&'a str>,
    is_group: bool,
    lock: bool,
}

#[derive(Default)]
pub(crate) struct Hierarchy {
    ids: Vec<Option<String>>,
    /// The first layer with each id.
    first: HashMap<String, usize>,
    /// Every later layer whose id an earlier one has, in stack order.
    repeats: Vec<usize>,
    /// The group each layer's `group` names.
    parent: Vec<Option<usize>>,
    /// The group holding each layer's own id (a group itself, unless the id
    /// repeats): where the walk up from the layer ends.
    own: Vec<Option<usize>>,
    /// The layers naming each group, in stack order.
    children: Vec<Vec<usize>>,
    /// Whether each layer, or a group above it, is locked.
    locked: Vec<bool>,
}

impl Hierarchy {
    pub(crate) fn of_nodes<'a>(layers: impl Iterator<Item = &'a Node>) -> Hierarchy {
        let text = |layer: &'a Node, key: &str| layer.get(key).and_then(model::str_of);
        Self::new(layers.map(|layer| Head {
            id: text(layer, "id"),
            group: text(layer, "group"),
            is_group: text(layer, "type") == Some("group"),
            lock: layer.get("lock").and_then(model::bool_of) == Some(true),
        }))
    }

    pub(crate) fn of_values(layers: &[Value]) -> Hierarchy {
        Self::new(layers.iter().map(|layer| Head {
            id: values::text(layer, "id"),
            group: values::text(layer, "group"),
            is_group: values::text(layer, "type") == Some("group"),
            lock: values::flag(layer, "lock"),
        }))
    }

    fn new<'a>(heads: impl Iterator<Item = Head<'a>>) -> Hierarchy {
        let heads: Vec<Head<'a>> = heads.collect();
        visit(heads.len());
        let mut first = HashMap::with_capacity(heads.len());
        let mut repeats = Vec::new();
        let mut groups: HashMap<&str, usize> = HashMap::new();
        for (layer, head) in heads.iter().enumerate() {
            let Some(id) = head.id else { continue };
            match first.entry(id.to_owned()) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(layer);
                }
                std::collections::hash_map::Entry::Occupied(_) => repeats.push(layer),
            }
            if head.is_group {
                groups.entry(id).or_insert(layer);
            }
        }
        let group_of = |id: Option<&str>| id.and_then(|id| groups.get(id).copied());
        let parent: Vec<Option<usize>> = heads
            .iter()
            .map(|head| group_of(head.group.filter(|g| !g.is_empty())))
            .collect();
        let mut children = vec![Vec::new(); heads.len()];
        for (layer, group) in parent.iter().enumerate() {
            if let Some(group) = group {
                children[*group].push(layer);
            }
        }
        let mut tree = Hierarchy {
            own: heads.iter().map(|head| group_of(head.id)).collect(),
            ids: heads
                .iter()
                .map(|head| head.id.map(str::to_owned))
                .collect(),
            locked: heads.iter().map(|head| head.lock).collect(),
            first,
            repeats,
            parent,
            children,
        };
        // Until here `locked` holds each layer's own lock.
        let locked_groups = (0..heads.len())
            .filter(|&group| heads[group].lock && !tree.children[group].is_empty())
            .collect();
        for layer in tree.below(locked_groups, |group| heads[group].lock) {
            tree.locked[layer] = true;
        }
        tree
    }

    pub(crate) fn id(&self, layer: usize) -> Option<&str> {
        self.ids[layer].as_deref()
    }

    /// The first layer with `id`.
    pub(crate) fn index_of(&self, id: &str) -> Option<usize> {
        self.first.get(id).copied()
    }

    /// `groupAncestors(layer, layers)` for the layer at an index: the groups
    /// that contain it, nearest first.
    pub(crate) fn ancestors(&self, layer: usize) -> Vec<usize> {
        self.walk(self.own[layer], self.parent[layer])
    }

    /// [`Hierarchy::ancestors`] for a layer by what the walk reads of it,
    /// its `id` and `group`: an edited copy need not be in the stack.
    pub(crate) fn ancestors_of(&self, layer: &Value) -> Vec<usize> {
        let group_of = |id: &str| self.index_of(id).and_then(|layer| self.own[layer]);
        self.walk(
            values::text(layer, "id").and_then(group_of),
            values::text(layer, "group")
                .filter(|g| !g.is_empty())
                .and_then(group_of),
        )
    }

    /// The groups from `next` up, ending before `end` or a group already
    /// passed (a cycle).
    fn walk(&self, end: Option<usize>, mut next: Option<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        while let Some(group) = next {
            visit(1);
            if Some(group) == end || out.contains(&group) {
                break;
            }
            out.push(group);
            next = self.parent[group];
        }
        out
    }

    /// Whether a group above the layer has one of `ids`.
    pub(crate) fn inside(&self, layer: usize, ids: &HashSet<&str>) -> bool {
        self.ancestors(layer)
            .into_iter()
            .any(|group| self.named(group, ids))
    }

    fn named(&self, layer: usize, ids: &HashSet<&str>) -> bool {
        self.id(layer).is_some_and(|id| ids.contains(id))
    }

    /// Whether the layer or a group above it is locked.
    pub(crate) fn locked(&self, layer: usize) -> bool {
        self.locked[layer]
    }

    /// `PM.expandGroups(ids)`: the ids of the layers named and of every
    /// member of the groups among them, in stack order.
    pub(crate) fn expand_groups(&self, ids: &HashSet<&str>) -> Vec<String> {
        let mut hit = Vec::new();
        let mut groups = Vec::new();
        for id in ids {
            if let Some(layer) = self.index_of(id) {
                hit.push(layer);
                groups.extend(self.own[layer]);
            }
        }
        hit.extend(
            self.repeats
                .iter()
                .copied()
                .filter(|&layer| self.named(layer, ids)),
        );
        hit.extend(self.below(groups, |group| self.named(group, ids)));
        hit.sort_unstable();
        hit.dedup();
        hit.into_iter()
            .filter_map(|layer| self.ids[layer].clone())
            .collect()
    }

    /// Every layer with one of `roots` among its ancestors, each once, in no
    /// order. `is_root` says whether a group is one of `roots`.
    fn below(&self, roots: Vec<usize>, is_root: impl Fn(usize) -> bool) -> Vec<usize> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut pending = roots;
        while let Some(group) = pending.pop() {
            if !seen.insert(group) {
                continue;
            }
            for &child in &self.children[group] {
                visit(1);
                // Its walk may end before the group that led here.
                let cut_short = self.own[child].is_some_and(|own| own != child);
                if cut_short && !self.ancestors(child).into_iter().any(&is_root) {
                    continue;
                }
                out.push(child);
                if !self.children[child].is_empty() {
                    pending.push(child);
                }
            }
        }
        out
    }
}

#[cfg(test)]
thread_local! {
    static VISITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts layers read and steps walked, for the tests that hold a command's
/// work to the size of its composition.
fn visit(_layers: usize) {
    #[cfg(test)]
    VISITS.with(|v| v.set(v.get() + _layers as u64));
}

#[cfg(test)]
pub(crate) fn visits() -> u64 {
    VISITS.with(std::cell::Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{Command, LayerCommand, Origin};

    /// The walk the tree replaces: a search of the layers for each group.
    fn searched_ancestors(layers: &[Value], layer: &Value) -> Vec<usize> {
        let mut out = Vec::new();
        let mut seen: Vec<&str> = values::text(layer, "id").into_iter().collect();
        let mut next = values::text(layer, "group").filter(|g| !g.is_empty());
        while let Some(id) = next {
            if seen.contains(&id) {
                break;
            }
            seen.push(id);
            let Some(group) = layers.iter().position(|l| {
                values::text(l, "id") == Some(id) && values::text(l, "type") == Some("group")
            }) else {
                break;
            };
            out.push(group);
            next = values::text(&layers[group], "group").filter(|g| !g.is_empty());
        }
        out
    }

    fn searched_lock(layers: &[Value], layer: &Value) -> bool {
        values::flag(layer, "lock")
            || searched_ancestors(layers, layer)
                .into_iter()
                .any(|g| values::flag(&layers[g], "lock"))
    }

    fn searched_expansion(layers: &[Value], ids: &HashSet<&str>) -> Vec<String> {
        let named = |l: &Value| values::text(l, "id").is_some_and(|i| ids.contains(i));
        layers
            .iter()
            .filter(|l| {
                named(l)
                    || searched_ancestors(layers, l)
                        .into_iter()
                        .any(|g| named(&layers[g]))
            })
            .filter_map(|l| values::text(l, "id").map(str::to_owned))
            .collect()
    }

    /// splitmix64.
    struct Random(u64);
    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) % n
        }
    }

    const IDS: [&str; 6] = ["a", "b", "c", "d", "e", ""];

    /// A stack of up to twelve layers over six ids, so ids repeat, groups
    /// name each other in cycles, name layers that are no group, or nothing.
    fn stack(random: &mut Random) -> Vec<Value> {
        (0..random.below(13))
            .map(|_| {
                let mut layer = pm_model::Map::new();
                if random.below(8) > 0 {
                    layer.insert("id", values::s(IDS[random.below(6) as usize]));
                }
                let kind = if random.below(2) == 0 {
                    "group"
                } else {
                    "solid"
                };
                layer.insert("type", values::s(kind));
                match random.below(9) {
                    0 => {}
                    1 => drop(layer.insert("group", Value::Null)),
                    2 => drop(layer.insert("group", values::s("gone"))),
                    n => drop(layer.insert("group", values::s(IDS[(n - 3) as usize]))),
                }
                if random.below(5) == 0 {
                    layer.insert("lock", Value::Bool(true));
                }
                Value::Object(layer)
            })
            .collect()
    }

    #[test]
    fn answers_match_a_search_of_the_layers_on_any_stack() {
        let mut random = Random(7);
        for case in 0..30_000 {
            let layers = stack(&mut random);
            let nodes = Node::from_value(Value::Array(layers.clone()), 0);
            let pm_model::NodeKind::Array(nodes) = nodes.kind() else {
                unreachable!()
            };
            for tree in [
                Hierarchy::of_values(&layers),
                Hierarchy::of_nodes(nodes.iter()),
            ] {
                for (index, layer) in layers.iter().enumerate() {
                    let above = searched_ancestors(&layers, layer);
                    assert_eq!(tree.ancestors(index), above, "case {case}: {layers:?}");
                    assert_eq!(tree.ancestors_of(layer), above, "case {case}: {layers:?}");
                    assert_eq!(
                        tree.locked(index),
                        searched_lock(&layers, layer),
                        "case {case}: {layers:?}"
                    );
                    assert_eq!(tree.id(index), values::text(layer, "id"));
                }
                // A layer that is not in the stack (a copy being edited).
                for outsider in stack(&mut random) {
                    assert_eq!(
                        tree.ancestors_of(&outsider),
                        searched_ancestors(&layers, &outsider),
                        "case {case}: {outsider:?} over {layers:?}"
                    );
                }
                for _ in 0..4 {
                    let ids: HashSet<&str> = IDS
                        .iter()
                        .copied()
                        .chain(["gone"])
                        .filter(|_| random.below(3) == 0)
                        .collect();
                    assert_eq!(
                        tree.expand_groups(&ids),
                        searched_expansion(&layers, &ids),
                        "case {case}: {ids:?} of {layers:?}"
                    );
                    for (index, layer) in layers.iter().enumerate() {
                        let inside = searched_ancestors(&layers, layer).into_iter().any(|g| {
                            values::text(&layers[g], "id").is_some_and(|i| ids.contains(i))
                        });
                        assert_eq!(tree.inside(index, &ids), inside);
                    }
                }
                for id in IDS {
                    let first = layers
                        .iter()
                        .position(|l| values::text(l, "id") == Some(id));
                    assert_eq!(tree.index_of(id), first);
                }
            }
        }
    }

    /// `groups` groups of 24 members each, then one layer outside them.
    fn grouped(groups: usize) -> crate::DocumentStore {
        let mut layers = String::new();
        for g in 0..groups {
            layers += &format!(r#"{{"id":"g{g}","type":"group","from":0,"dur":9,"p":{{}}}},"#);
            for m in 0..24 {
                layers += &format!(
                    r#"{{"id":"g{g}m{m}","type":"solid","group":"g{g}","from":0,"dur":9,"p":{{}},"d":{{}}}},"#
                );
            }
        }
        let project = pm_model::json::parse(&format!(
            r#"{{"id":"p","name":"Groups","compId":"c","fps":30,"w":200,"h":100,"dur":9,"layers":[{layers}{{"id":"last","type":"solid","from":0,"dur":9,"p":{{}},"d":{{}}}}]}}"#
        ))
        .unwrap();
        crate::DocumentStore::new_untitled(project)
    }

    /// The layers read and steps walked to plan `command` over `groups`
    /// groups, and how many operations it staged.
    fn planned(groups: usize, command: Command) -> (u64, usize) {
        let store = grouped(groups);
        let snapshot = store.snapshot();
        let before = visits();
        let ops = command
            .plan(snapshot.document.root().unwrap(), Origin::Interface)
            .unwrap();
        (visits() - before, ops.len())
    }

    #[test]
    fn deleting_a_hundred_groups_reads_each_layer_and_each_deleted_member_once() {
        let delete = || -> Command {
            LayerCommand::Delete {
                layer_ids: (0..100).map(|g| format!("g{g}")).collect(),
            }
            .into()
        };
        // 2,501 and 5,001 layers: the same hundred groups of 25 go from each.
        let (small, ops) = planned(100, delete());
        assert_eq!(ops, 2_500);
        let (large, ops) = planned(200, delete());
        assert_eq!(ops, 2_500);
        assert_eq!(small, 2_501 + 2_400);
        assert_eq!(large, 5_001 + 2_400);
    }

    #[test]
    fn moving_a_group_in_the_stack_reads_each_layer_once() {
        let reorder = |index: usize| -> Command {
            LayerCommand::Reorder {
                layer_id: "g0".into(),
                index,
                time: 0.0,
            }
            .into()
        };
        let (small, ops) = planned(100, reorder(2_500));
        assert_eq!(ops, 1);
        let (large, ops) = planned(200, reorder(5_000));
        assert_eq!(ops, 1);
        assert_eq!(small, 2_501 + 24);
        assert_eq!(large, 5_001 + 24);
    }
}
