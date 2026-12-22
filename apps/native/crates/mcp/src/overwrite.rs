//! A held agent write that landed on values the person changed while it
//! waited. The write still lands; the person is told, and Undo puts their
//! values back wherever the agent's are still there.
use pm_kernel::Snapshot;
use pm_model::{JsString, Node, Op, Patch, PathPart, Value};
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
    path: Vec<Step>,
    /// The person's value (`None`: there was none).
    yours: Option<Value>,
    /// The agent's value that replaced it.
    agents: Option<Value>,
    layer: Option<String>,
    property: Option<String>,
}

/// One step of a path that names a layer (or any record) by its id, so it
/// still means the same one after others are added, removed or moved.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Key(JsString),
    Id(JsString),
    Index(usize),
}

fn overlaps(a: &[Step], b: &[Step]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn record_id(node: &Node) -> Option<JsString> {
    node.get("id")
        .map(Node::to_value)
        .and_then(|id| id.as_js_string().cloned())
}

/// `path` in `root` by identity. `None`: not a path a document can have.
fn identified(root: Option<&Node>, path: &[PathPart]) -> Option<Vec<Step>> {
    let mut node = root;
    path.iter()
        .map(|part| match part {
            PathPart::Key(key) => {
                node = key.as_str().and_then(|key| node?.get(key));
                Some(Step::Key(key.clone()))
            }
            PathPart::Index(i) if *i >= 0. && i.fract() == 0. => {
                let i = *i as usize;
                node = node.and_then(|list| list.at(i));
                Some(node.and_then(record_id).map_or(Step::Index(i), Step::Id))
            }
            PathPart::Index(_) => None,
        })
        .collect()
}

/// Where `steps` is in `root` now. Only its last key may be absent.
fn located(root: Option<&Node>, steps: &[Step]) -> Option<Vec<PathPart>> {
    let mut node = root;
    steps
        .iter()
        .map(|step| {
            let parent = node?;
            let part = match step {
                Step::Key(key) => {
                    node = key.as_str().and_then(|key| parent.get(key));
                    PathPart::Key(key.clone())
                }
                Step::Index(i) => {
                    node = Some(parent.at(*i)?);
                    PathPart::Index(*i as f64)
                }
                Step::Id(id) => {
                    let (i, found) = (0..)
                        .map_while(|i| parent.at(i))
                        .enumerate()
                        .find(|(_, item)| record_id(item).as_ref() == Some(id))?;
                    node = Some(found);
                    PathPart::Index(i as f64)
                }
            };
            Some(part)
        })
        .collect()
}

fn value_at(root: Option<&Node>, steps: &[Step]) -> Option<Value> {
    let mut node = root?;
    for part in located(root, steps)? {
        node = match part {
            PathPart::Key(key) => node.get(key.as_str()?)?,
            PathPart::Index(i) => node.at(i as usize)?,
        };
    }
    Some(node.to_value())
}

fn same(a: &Option<Value>, b: &Option<Value>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.identical(b),
        (None, None) => true,
        _ => false,
    }
}

/// The innermost layer `steps` is in, and the property under it (`p.<name>`).
fn named(root: Option<&Node>, steps: &[Step]) -> (Option<String>, Option<String>) {
    let Some(at) = steps.windows(2).rposition(|pair| {
        matches!(pair, [Step::Key(key), Step::Id(_) | Step::Index(_)] if key.as_str() == Some("layers"))
    }) else {
        return (None, None);
    };
    let text = |key: &str| {
        let mut steps = steps[..at + 2].to_vec();
        steps.push(Step::Key(key.into()));
        value_at(root, &steps).and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
    };
    let property = match steps.get(at + 2..at + 4) {
        Some([Step::Key(p), Step::Key(name)]) if p.as_str() == Some("p") => {
            name.as_str().map(str::to_owned)
        }
        _ => None,
    };
    (text("name").or_else(|| text("id")), property)
}

/// What one operation touched, by identity in the document it led to.
enum Touched {
    /// A value, or a record added.
    Set(Vec<Step>),
    /// A record removed from the list `path[..len - 1]`.
    Removed(Vec<Step>),
    /// A list's order.
    Ordered(Vec<Step>),
}

fn touched(root: Option<&Node>, op: &Op) -> Option<Touched> {
    let mut path = identified(root, op.path())?;
    Some(match op {
        Op::Leaf(_) => Touched::Set(path),
        Op::Insert { value, .. } => {
            path.push(Step::Id(value.get("id")?.as_js_string()?.clone()));
            Touched::Set(path)
        }
        Op::Delete { id, .. } => {
            path.push(Step::Id(id.clone()));
            Touched::Removed(path)
        }
        Op::Order { .. } => Touched::Ordered(path),
    })
}

/// What the person's own edits touched from `before` to `current`. `None`
/// when the log no longer reaches back that far.
fn by_person(
    changes: &[std::sync::Arc<pm_kernel::Change>],
    before: &Snapshot,
    current: &Snapshot,
) -> Option<Vec<Vec<Step>>> {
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
    let mut moved: Vec<&[PathPart]> = Vec::new();
    let mut own = Vec::new();
    // Latest first: once a list's records have moved, an earlier position in
    // it no longer says which record it was, so the whole list counts.
    for change in window.into_iter().rev() {
        let person = match &change.cause {
            ChangeCause::Edit { origin, .. }
            | ChangeCause::Write { origin, .. }
            | ChangeCause::Restore { origin, .. } => *origin == Origin::Interface,
            ChangeCause::GestureStep { .. }
            | ChangeCause::Undo { .. }
            | ChangeCause::Redo { .. } => true,
            _ => false,
        };
        for op in change.ops.iter().rev() {
            if person {
                let list = moved.iter().find(|list| op.path().starts_with(list));
                own.extend(match (list, op) {
                    (Some(list), Op::Leaf(_)) => identified(current.root(), list),
                    _ => touched(current.root(), op).map(|t| match t {
                        Touched::Set(p) | Touched::Removed(p) | Touched::Ordered(p) => p,
                    }),
                });
            }
            if !matches!(op, Op::Leaf(_)) {
                moved.push(op.path());
            }
        }
    }
    Some(own)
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
        let mine = |path: &[Step], person: &Option<Vec<Vec<Step>>>| {
            person
                .as_ref()
                .is_none_or(|own| own.iter().any(|own| overlaps(path, own)))
        };
        let person = by_person(changes, before, current);
        let (mut yours, mut ordered) = (Vec::new(), Vec::new());
        for op in &pm_model::ops::diff_node_ops(before.root(), current.root()) {
            match touched(current.root(), op) {
                Some(Touched::Set(path) | Touched::Removed(path)) if mine(&path, &person) => {
                    yours.push(path)
                }
                Some(Touched::Ordered(path)) if mine(&path, &person) => ordered.push(path),
                _ => {}
            }
        }
        // Each path the agent replaced, and what it is called. A record it
        // added replaced nothing; one it removed comes back with its list.
        let mut theirs: Vec<(Vec<Step>, Vec<Step>)> = Vec::new();
        for op in &pm_model::ops::diff_node_ops(current.root(), after.root()) {
            match touched(after.root(), op) {
                Some(Touched::Set(path))
                    if matches!(op, Op::Leaf(_)) && yours.iter().any(|own| overlaps(&path, own)) =>
                {
                    theirs.push((path.clone(), path))
                }
                Some(Touched::Removed(path)) if yours.iter().any(|own| overlaps(&path, own)) => {
                    theirs.push((path[..path.len() - 1].to_vec(), path))
                }
                Some(Touched::Ordered(path)) if ordered.contains(&path) => {
                    theirs.push((path.clone(), path))
                }
                _ => {}
            }
        }
        // Restoring a subtree restores what is under it.
        theirs.sort_by_key(|(path, _)| path.len());
        let mut layers = Vec::new();
        let mut changes: Vec<Change> = Vec::new();
        for (path, called) in theirs {
            let (layer, property) = named(current.root(), &called);
            if let Some(name) = &layer
                && !layers.contains(name)
            {
                layers.push(name.clone());
            }
            if changes.iter().any(|kept| path.starts_with(&kept.path)) {
                continue;
            }
            changes.push(Change {
                yours: value_at(current.root(), &path),
                agents: value_at(after.root(), &path),
                path,
                layer,
                property,
            });
        }
        if changes.is_empty() {
            return None;
        }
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
        let mut done: Vec<&[Step]> = Vec::new();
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
                let Some(path) = located(now.root(), &change.path) else {
                    continue;
                };
                done.push(&change.path);
                ops.push(Op::Leaf(match &change.yours {
                    Some(value) => Patch::set(path, value.clone()),
                    None => Patch::delete(path),
                }));
            }
        }
        ops
    }
}
