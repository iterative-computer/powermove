//! A held agent write that landed on values the person changed while it
//! waited. The write still lands; the person is told, and Undo puts their
//! values back wherever the agent's are still there.
use pm_kernel::Snapshot;
use pm_model::{Node, Op, Patch, PathPart, Value};
use serde_json::json;

/// What one held write replaced.
#[derive(Clone, Debug)]
pub struct Overwrite {
    pub project: String,
    /// The document session the values belong to.
    pub document: u64,
    /// The agent that wrote them ("Claude", "Codex", "An agent").
    pub agent: &'static str,
    /// The layers it changed, by name, in document order.
    pub layers: Vec<String>,
    changes: Vec<Change>,
}

#[derive(Clone, Debug)]
struct Change {
    path: Vec<PathPart>,
    /// The person's value (`None`: there was none).
    yours: Option<Value>,
    /// The agent's value that replaced it.
    agents: Option<Value>,
    layer: Option<String>,
    property: Option<String>,
}

fn overlaps(a: &[PathPart], b: &[PathPart]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn node_at<'a>(root: Option<&'a Node>, path: &[PathPart]) -> Option<&'a Node> {
    let mut node = root?;
    for part in path {
        node = match part {
            PathPart::Key(key) => node.get(key.as_str()?)?,
            PathPart::Index(i) if *i >= 0. && i.fract() == 0. => node.at(*i as usize)?,
            PathPart::Index(_) => return None,
        };
    }
    Some(node)
}

fn value_at(root: Option<&Node>, path: &[PathPart]) -> Option<Value> {
    node_at(root, path).map(Node::to_value)
}

fn same(a: &Option<Value>, b: &Option<Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.identical(b),
        (None, None) => true,
        _ => false,
    }
}

/// The innermost layer `path` is in, and the property under it (`p.<name>`).
fn named(root: Option<&Node>, path: &[PathPart]) -> (Option<String>, Option<String>) {
    let mut layer = None;
    let mut property = None;
    for (at, pair) in path.windows(2).enumerate() {
        if let [PathPart::Key(key), PathPart::Index(_)] = pair
            && key.as_str() == Some("layers")
            && let Some(node) = node_at(root, &path[..at + 2])
        {
            let text = |k: &str| node.get(k).map(Node::to_value);
            layer = [text("name"), text("id")]
                .into_iter()
                .flatten()
                .find_map(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned));
            property = match path.get(at + 2..at + 4) {
                Some([PathPart::Key(p), PathPart::Key(name)]) if p.as_str() == Some("p") => {
                    name.as_str().map(str::to_owned)
                }
                _ => None,
            };
        }
    }
    (layer, property)
}

fn paths(before: &Snapshot, after: &Snapshot) -> Vec<Vec<PathPart>> {
    pm_model::ops::diff_node_ops(before.root(), after.root())
        .iter()
        .map(|op| op.path().to_vec())
        .collect()
}

/// What the person's own edits touched from `before` to `current`. `None`
/// when the log no longer reaches back that far.
fn by_person(
    changes: &[std::sync::Arc<pm_kernel::Change>],
    before: &Snapshot,
    current: &Snapshot,
) -> Option<Vec<Vec<PathPart>>> {
    use pm_kernel::{ChangeCause, Origin};
    let window: Vec<_> = changes
        .iter()
        .filter(|c| {
            c.doc_id == current.doc_id
                && c.revision > before.revision
                && c.revision <= current.revision
        })
        .collect();
    if current.revision > before.revision
        && window
            .first()
            .is_none_or(|c| c.base_revision != before.revision)
    {
        return None;
    }
    Some(
        window
            .into_iter()
            .filter(|c| match &c.cause {
                ChangeCause::Edit { origin, .. }
                | ChangeCause::Write { origin, .. }
                | ChangeCause::Restore { origin, .. } => *origin == Origin::Interface,
                ChangeCause::GestureStep { .. }
                | ChangeCause::Undo { .. }
                | ChangeCause::Redo { .. } => true,
                _ => false,
            })
            .flat_map(|c| c.ops.iter().map(|op| op.path().to_vec()))
            .collect(),
    )
}

impl Overwrite {
    /// What the agent's write (`current` → `after`) replaced of the person's
    /// changes while it was held (`before` → `current`). `None` when it
    /// touched nothing they changed.
    ///
    /// `changes` is the kernel's recent change log: when it covers the wait,
    /// only values the person's own edits touched count, never another
    /// agent's.
    pub fn between(
        project: &str,
        agent: &'static str,
        before: &Snapshot,
        current: &Snapshot,
        after: &Snapshot,
        changes: &[std::sync::Arc<pm_kernel::Change>],
    ) -> Option<Overwrite> {
        if before.doc_id != current.doc_id || current.doc_id != after.doc_id {
            return None;
        }
        let mut yours = paths(before, current);
        if let Some(person) = by_person(changes, before, current) {
            yours.retain(|path| person.iter().any(|own| overlaps(path, own)));
        }
        if yours.is_empty() {
            return None;
        }
        let mut theirs: Vec<Vec<PathPart>> = paths(current, after)
            .into_iter()
            .filter(|path| yours.iter().any(|own| overlaps(path, own)))
            .collect();
        // Restoring a subtree restores what is under it.
        theirs.sort_by_key(Vec::len);
        let mut kept: Vec<Vec<PathPart>> = Vec::new();
        for path in theirs {
            if !kept.iter().any(|k| path.starts_with(k)) {
                kept.push(path);
            }
        }
        if kept.is_empty() {
            return None;
        }
        let mut layers = Vec::new();
        let changes = kept
            .into_iter()
            .map(|path| {
                let (layer, property) = named(current.root(), &path);
                if let Some(name) = &layer
                    && !layers.contains(name)
                {
                    layers.push(name.clone());
                }
                Change {
                    yours: value_at(current.root(), &path),
                    agents: value_at(after.root(), &path),
                    path,
                    layer,
                    property,
                }
            })
            .collect();
        Some(Overwrite {
            project: project.to_owned(),
            document: after.doc_id,
            agent,
            layers,
            changes,
        })
    }

    /// What it replaced, for the agent's tool result.
    pub fn described(&self) -> serde_json::Value {
        json!(
            self.changes
                .iter()
                .map(|c| json!({"layer": c.layer, "property": c.property}))
                .collect::<Vec<_>>()
        )
    }

    /// One sentence for the person.
    pub fn message(overwrites: &[Overwrite]) -> String {
        let agent = overwrites.last().map_or("An agent", |o| o.agent);
        let mut layers: Vec<&str> = Vec::new();
        for name in overwrites.iter().flat_map(|o| &o.layers) {
            if !layers.contains(&name.as_str()) {
                layers.push(name);
            }
        }
        match layers.as_slice() {
            [] => format!("{agent} replaced a change you made while it waited."),
            [one] => format!("{agent} replaced your change to “{one}”."),
            many => format!("{agent} replaced your changes to {} layers.", many.len()),
        }
    }

    /// Operations that put the person's values back, latest overwrite first,
    /// wherever the agent's value is still in `now`. A value changed since
    /// (by anyone) is left alone.
    pub fn restore(overwrites: &[Overwrite], now: &Snapshot) -> Vec<Op> {
        let mut done: Vec<&[PathPart]> = Vec::new();
        let mut ops = Vec::new();
        for overwrite in overwrites.iter().rev() {
            if overwrite.document != now.doc_id {
                continue;
            }
            for change in &overwrite.changes {
                if done.iter().any(|d| overlaps(d, &change.path))
                    || !same(&value_at(now.root(), &change.path), &change.agents)
                {
                    continue;
                }
                done.push(&change.path);
                ops.push(Op::Leaf(match &change.yours {
                    Some(value) => Patch::set(change.path.clone(), value.clone()),
                    None => Patch::delete(change.path.clone()),
                }));
            }
        }
        ops
    }
}
