//! Three-way store merge over supplied snapshots.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub type Store = BTreeMap<String, Value>;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Conflict {
    /// Components, not dotted paths: extension keys may themselves contain dots.
    pub path: Vec<String>,
    pub base: Option<Value>,
    pub current: Option<Value>,
    pub incoming: Option<Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub values: Store,
    pub conflicts: Vec<Conflict>,
}
/// Three-way algorithm over supplied snapshots: `current` is the destination's latest
/// state, `incoming` is the other application's CURRENT state, never its backup.
/// Missing differs from JSON null. Extension objects merge one member at a time;
/// arrays/projects/history/workspaces remain atomic to preserve authored intent.
pub fn merge(base: &Store, current: &Store, incoming: &Store) -> Plan {
    let keys: BTreeSet<_> = base
        .keys()
        .chain(current.keys())
        .chain(incoming.keys())
        .collect();
    let mut plan = Plan {
        values: Store::new(),
        conflicts: Vec::new(),
    };
    for key in keys {
        let value = merge_value(
            base.get(key),
            current.get(key),
            incoming.get(key),
            vec![key.clone()],
            key.starts_with("ext."),
            &mut plan.conflicts,
        );
        if let Some(value) = value {
            plan.values.insert(key.clone(), value);
        }
    }
    plan
}
fn merge_value(
    base: Option<&Value>,
    current: Option<&Value>,
    incoming: Option<&Value>,
    path: Vec<String>,
    members: bool,
    conflicts: &mut Vec<Conflict>,
) -> Option<Value> {
    if current == incoming || incoming == base {
        return current.cloned();
    }
    if current == base {
        return incoming.cloned();
    }
    if members
        && let (Some(Value::Object(b)), Some(Value::Object(c)), Some(Value::Object(i))) =
            (base, current, incoming)
    {
        let mut out = serde_json::Map::new();
        let keys: BTreeSet<_> = b.keys().chain(c.keys()).chain(i.keys()).collect();
        for key in keys {
            let mut child = path.clone();
            child.push(key.clone());
            if let Some(value) =
                merge_value(b.get(key), c.get(key), i.get(key), child, false, conflicts)
            {
                out.insert(key.clone(), value);
            }
        }
        return Some(Value::Object(out));
    }
    conflicts.push(Conflict {
        path,
        base: base.cloned(),
        current: current.cloned(),
        incoming: incoming.cloned(),
    });
    current.cloned()
}
