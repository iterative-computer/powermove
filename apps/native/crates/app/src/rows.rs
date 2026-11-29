//! Layer rows for the temporary panels. Listing every layer is O(layers), so
//! large compositions build their rows on a worker; the main thread only
//! swaps in the finished `Arc`. Panels render only visible rows.
use pm_kernel::{LayerInfo, Published, document::Snapshot};
use std::sync::Arc;

/// Compositions up to this size list their rows inline (about 30 µs a row in
/// a release build, so a few ms), so small projects keep same-turn rows.
pub const INLINE_LAYERS: usize = 150;

/// (document session, revision): revisions only grow within one session.
pub type Key = (u64, u64);

pub fn key(snapshot: &Snapshot) -> Key {
    (snapshot.doc_id, snapshot.revision)
}

pub fn layer_count(snapshot: &Snapshot) -> usize {
    snapshot
        .root()
        .and_then(|root| {
            let open = pm_kernel::model::open_comp_id(root);
            pm_kernel::model::comp_node(root, open.as_deref())
        })
        .map_or(0, |comp| pm_kernel::model::layers_of(comp).count())
}

/// Keyframes below one document node, as v1 counts them: every key of every
/// animated property, with or without an id (a path's vertex keys carry
/// none). O(nodes outside `kf` arrays); an array named `kf` contributes its
/// length without cloning or walking its keys.
pub(crate) fn keyframe_count_in(layers: &pm_model::Node) -> usize {
    use pm_model::NodeKind;
    let mut count = 0;
    let mut todo = vec![layers];
    while let Some(node) = todo.pop() {
        match node.kind() {
            NodeKind::Object(members) => {
                for (key, value) in members.iter() {
                    match value.kind() {
                        NodeKind::Array(keys) if key.as_str() == Some("kf") => count += keys.len(),
                        // Scalars cannot contain a keyframe track. Keeping them
                        // out of the work queue is a large win on baked data;
                        // containers still follow exactly the same walk.
                        NodeKind::Object(_) | NodeKind::Array(_) => todo.push(value),
                        _ => {}
                    }
                }
            }
            NodeKind::Array(items) => todo.extend(
                items
                    .iter()
                    .filter(|node| matches!(node.kind(), NodeKind::Object(_) | NodeKind::Array(_))),
            ),
            _ => {}
        }
    }
    count
}

/// A leaf edit that cannot change a layer row or the number of keyframes.
/// Rows read structure, names, timing and switches, never property values;
/// scalar `v` writes cannot add or remove a keyframe track. This is broader
/// than the kernel's transform-only predicate (which also serves rendering
/// and effect invalidation): opacity and other scalar property scrubs are
/// row-neutral too.
fn row_neutral_value_op(op: &pm_model::Op) -> bool {
    use pm_model::{Op, PathPart, Value};

    let Op::Leaf(patch) = op else {
        return false;
    };
    fn key(part: &PathPart) -> Option<&str> {
        match part {
            PathPart::Key(key) => key.as_str(),
            _ => None,
        }
    }
    fn scalar(value: &Option<Value>) -> bool {
        value
            .as_ref()
            .is_none_or(|value| !matches!(value, Value::Array(_) | Value::Object(_)))
    }
    fn hand_edit(value: &Value) -> bool {
        value.as_object().is_some_and(|fields| {
            fields.iter().all(|(k, v)| {
                matches!(
                    (k.as_str(), v),
                    (Some("by"), Value::String(_)) | (Some("at" | "t"), Value::Number(_))
                )
            })
        })
    }
    let path = match patch.path.as_slice() {
        [PathPart::Key(comps), PathPart::Key(_), rest @ ..] if comps.as_str() == Some("comps") => {
            rest
        }
        path => path,
    };
    let [
        PathPart::Key(layers),
        PathPart::Index(_),
        PathPart::Key(field),
        rest @ ..,
    ] = path
    else {
        return false;
    };
    if layers.as_str() != Some("layers") {
        return false;
    }
    match (field.as_str(), rest) {
        (Some("p"), [_channel, value]) => key(value) == Some("v") && scalar(&patch.value),
        (Some("p"), [_channel, kf, PathPart::Index(_), value]) => {
            key(kf) == Some("kf") && key(value) == Some("v") && scalar(&patch.value)
        }
        (Some("locked_intent"), []) => patch.value.as_ref().is_none_or(|value| {
            value
                .as_object()
                .is_some_and(|channels| channels.iter().all(|(_channel, value)| hand_edit(value)))
        }),
        (Some("locked_intent"), [_channel]) => patch.value.as_ref().is_none_or(hand_edit),
        (Some("locked_intent"), [_channel, attribute]) => {
            matches!(
                (key(attribute), &patch.value),
                (Some("by"), Some(Value::String(_))) | (Some("at" | "t"), Some(Value::Number(_)))
            )
        }
        _ => false,
    }
}

/// Whether every revision since `(doc_id, revision)` is row-neutral. As the
/// kernel's changes chain requires, missed or non-contiguous history is a
/// cache miss rather than a guess.
pub(crate) fn only_row_neutral_values_since(
    publication: &Published,
    doc_id: u64,
    revision: u64,
) -> bool {
    if publication.snapshot.doc_id != doc_id || revision > publication.revision() {
        return false;
    }
    let mut reached = revision;
    for change in publication
        .changes
        .iter()
        .filter(|change| change.revision > revision)
    {
        if change.doc_id != doc_id
            || change.base_revision != reached
            || !change.ops.iter().all(row_neutral_value_op)
        {
            return false;
        }
        reached = change.revision;
    }
    reached == publication.revision()
}

/// Keyframes in the open composition (the status bar count; Paper has 400).
pub fn keyframe_count(snapshot: &Snapshot) -> usize {
    let Some(comp) = snapshot.root().and_then(|root| {
        let open = pm_kernel::model::open_comp_id(root);
        pm_kernel::model::comp_node(root, open.as_deref())
    }) else {
        return 0;
    };
    // Its layers only (v1: `project.layers`), not compositions nested in it.
    comp.get("layers").map_or(0, keyframe_count_in)
}

pub fn list(snapshot: &Snapshot) -> Vec<LayerInfo> {
    snapshot
        .root()
        .map(|root| pm_kernel::model::list_layers(root, None))
        .unwrap_or_default()
}

#[derive(Default)]
pub struct LayerRows {
    pub rows: Arc<Vec<LayerInfo>>,
    /// The publication `rows` describe.
    pub key: Option<Key>,
    /// A worker computation in flight (at most one).
    pending: Option<Key>,
}

pub enum Plan {
    /// Rows already describe this publication, or a worker is busy; when it
    /// finishes the caller re-plans against the newest publication.
    Current,
    Inline,
    Worker,
}

impl LayerRows {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// Rows and their key count are independent of scalar property values.
    /// An open gesture that only wrote those values can keep both, however
    /// long the composition is; this matters most for small compositions,
    /// whose rows otherwise rebuild synchronously on every drag sample.
    /// (`session` still calls this by its original transform-oriented name.)
    pub fn follow_transform_values(&mut self, publication: &Published) {
        if publication.entry.is_some()
            && self.pending.is_none()
            && self.key.is_some_and(|(doc, revision)| {
                only_row_neutral_values_since(publication, doc, revision)
            })
        {
            self.key = Some(key(&publication.snapshot));
        }
    }

    pub fn plan(&mut self, latest: Key, count: impl FnOnce() -> usize) -> Plan {
        if self.key == Some(latest) || self.pending.is_some() {
            return Plan::Current;
        }
        if count() <= INLINE_LAYERS {
            return Plan::Inline;
        }
        self.pending = Some(latest);
        Plan::Worker
    }
    /// Accepts rows unless they belong to another document session or are
    /// older than the rows already shown. Returns whether they were applied.
    pub fn finish(&mut self, key: Key, rows: Vec<LayerInfo>, latest: Option<Key>) -> bool {
        if self.pending == Some(key) {
            self.pending = None;
        }
        self.accept(key, rows, latest)
    }
    pub fn accept(&mut self, key: Key, rows: Vec<LayerInfo>, latest: Option<Key>) -> bool {
        let same_session = latest.is_some_and(|l| l.0 == key.0);
        let newer = self.key.is_none_or(|k| k.0 != key.0 || k.1 <= key.1);
        if same_session && newer {
            self.rows = Arc::new(rows);
            self.key = Some(key);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{OpenEntryInfo, Origin, document::Change, document::ChangeCause};
    use pm_model::{Op, Patch, PathPart, Value};
    use std::sync::Arc;

    fn row(id: &str) -> LayerInfo {
        LayerInfo {
            id: id.into(),
            name: id.into(),
            kind: "shape".into(),
            parent: None,
            group: None,
            in_time: 0.,
            out_time: 1.,
            locked: false,
            effectively_locked: false,
            visible: true,
            solo: false,
            shy: false,
            index: 0,
        }
    }
    #[test]
    fn small_compositions_list_inline_and_large_ones_use_one_worker() {
        let mut rows = LayerRows::default();
        assert!(matches!(rows.plan((1, 1), || 10), Plan::Inline));
        assert!(rows.accept((1, 1), vec![row("a")], Some((1, 1))));
        assert!(matches!(
            rows.plan((1, 1), || panic!("current rows need no layer count")),
            Plan::Current
        ));
        assert!(matches!(rows.plan((1, 2), || 60_001), Plan::Worker));
        // A second publication while the worker runs waits for re-planning.
        assert!(matches!(rows.plan((1, 3), || 60_001), Plan::Current));
        assert!(rows.finish((1, 2), vec![row("b")], Some((1, 3))));
        assert!(matches!(rows.plan((1, 3), || 60_001), Plan::Worker));
        assert!(rows.finish((1, 3), vec![row("c")], Some((1, 3))));
        assert_eq!(rows.rows[0].id, "c");
        assert!(matches!(rows.plan((1, 3), || 60_001), Plan::Current));
    }
    #[test]
    fn stale_or_foreign_rows_never_replace_newer_rows() {
        let mut rows = LayerRows::default();
        assert!(rows.accept((1, 5), vec![row("new")], Some((1, 5))));
        assert!(!rows.accept((1, 4), vec![row("old")], Some((1, 5))));
        // Rows computed for a closed document session are dropped.
        assert!(!rows.finish((1, 6), vec![row("closed")], Some((2, 1))));
        assert_eq!(rows.rows[0].id, "new");
        // A new session may start at a lower revision.
        assert!(rows.accept((2, 1), vec![row("other")], Some((2, 1))));
        assert_eq!(rows.rows[0].id, "other");
    }

    fn publication() -> Published {
        let stored = pm_model::json::parse(
            r##"{"id":"rows","name":"Rows","w":100,"h":100,"fps":30,"dur":2,"bg":"#000000",
               "assets":{},"comps":{},"layers":[{"id":"a","type":"shape","from":0,"dur":1,
               "p":{"position.x":{"v":0,"kf":[]}},"d":{}}]}"##,
        )
        .unwrap();
        let mut published = pm_kernel::detached_publication("rows", stored);
        published.entry = Some(OpenEntryInfo {
            id: 1,
            label: "Drag".into(),
            depth: 1,
            source_edit_live: false,
        });
        published
    }

    fn rewritten(base: &Published, path: Vec<PathPart>, value: Value) -> Published {
        let mut next = base.clone();
        let revision = base.revision() + 1;
        next.snapshot.revision = revision;
        let op: Op = Patch::set(path, value).into();
        next.changes = vec![Arc::new(Change {
            doc_id: base.snapshot.doc_id,
            base_revision: base.revision(),
            revision,
            ops: vec![op].into(),
            cause: ChangeCause::Edit {
                label: "Edit".into(),
                origin: Origin::Interface,
            },
        })]
        .into();
        next
    }

    #[test]
    fn transform_gestures_reuse_small_inline_rows_and_structure_still_invalidates() {
        let base = publication();
        let mut rows = LayerRows::default();
        let base_key = key(&base.snapshot);
        assert!(rows.accept(base_key, vec![row("a")], Some(base_key)));
        let kept = rows.rows.clone();
        let dragged = rewritten(
            &base,
            vec![
                "layers".into(),
                0_usize.into(),
                "p".into(),
                "position.x".into(),
                "v".into(),
            ],
            Value::Number(24.),
        );
        rows.follow_transform_values(&dragged);
        assert_eq!(rows.key, Some(key(&dragged.snapshot)));
        assert!(Arc::ptr_eq(&kept, &rows.rows));
        assert!(matches!(
            rows.plan(key(&dragged.snapshot), || panic!("rows rebuilt")),
            Plan::Current
        ));

        // Opacity is not a transform channel, but scrubbing its scalar value
        // is just as incapable of changing rows or their key count.
        let opacity = rewritten(
            &dragged,
            vec![
                "layers".into(),
                0_usize.into(),
                "p".into(),
                "opacity".into(),
                "v".into(),
            ],
            Value::Number(42.),
        );
        rows.follow_transform_values(&opacity);
        assert_eq!(rows.key, Some(key(&opacity.snapshot)));
        assert!(Arc::ptr_eq(&kept, &rows.rows));

        // Visibility is a row field even when it is stored as an animated
        // scalar; unlike values under `p`, it must invalidate the rows.
        let visibility = rewritten(
            &opacity,
            vec!["layers".into(), 0_usize.into(), "on".into(), "v".into()],
            Value::Bool(false),
        );
        rows.follow_transform_values(&visibility);
        assert_eq!(rows.key, Some(key(&opacity.snapshot)));

        // A container write is not scalar-only: it could carry nested `kf`
        // arrays in a malformed document, so it takes the safe rebuild path.
        let container = rewritten(
            &opacity,
            vec![
                "layers".into(),
                0_usize.into(),
                "p".into(),
                "opacity".into(),
                "v".into(),
            ],
            Value::Object(Default::default()),
        );
        rows.follow_transform_values(&container);
        assert_eq!(rows.key, Some(key(&opacity.snapshot)));

        let renamed = rewritten(
            &opacity,
            vec!["layers".into(), 0_usize.into(), "name".into()],
            Value::String("renamed".into()),
        );
        rows.follow_transform_values(&renamed);
        assert_eq!(rows.key, Some(key(&opacity.snapshot)));
        assert!(matches!(
            rows.plan(key(&renamed.snapshot), || 1),
            Plan::Inline
        ));
    }

    #[test]
    fn keyframe_count_keeps_the_legacy_walk_but_skips_scalar_queue_work() {
        use pm_model::NodeKind;
        fn legacy(node: &pm_model::Node) -> usize {
            let mut count = 0;
            let mut todo = vec![node];
            while let Some(node) = todo.pop() {
                match node.kind() {
                    NodeKind::Object(members) => {
                        for (key, value) in members.iter() {
                            match value.kind() {
                                NodeKind::Array(keys) if key.as_str() == Some("kf") => {
                                    count += keys.len()
                                }
                                _ => todo.push(value),
                            }
                        }
                    }
                    NodeKind::Array(items) => todo.extend(items.iter()),
                    _ => {}
                }
            }
            count
        }
        let stored = pm_model::json::parse(
            r##"{"layers":[{"id":"a","p":{"x":{"v":1,"kf":[{"t":0},{"t":1},{"t":2}],
               "nested":[{"a":1,"b":"scalar"},{"kf":[{},{}]}],"weird":{"kf":{"kf":[{},{}]}}},
               "values":[1,2,3,{"z":null}]}}]}"##,
        )
        .unwrap();
        let document = pm_model::Document::new(Some(stored), 1);
        let snapshot = Snapshot {
            doc_id: 7,
            revision: 1,
            document: Arc::new(document),
        };
        let root_layers = snapshot.root().unwrap().get("layers").unwrap();
        assert_eq!(keyframe_count(&snapshot), 7);
        assert_eq!(legacy(root_layers), 7);

        let mut large = String::from(r##"{"layers":["##);
        for layer in 0..80 {
            if layer != 0 {
                large.push(',');
            }
            large.push_str(&format!(
                r##"{{"id":"l{layer}","p":{{"x":{{"v":1,"kf":[{{"t":0}}],"eo":[0,0],
                   "meta":{{"a":1,"b":2,"c":"x","d":[1,2,3,4]}}}}}}}}"##
            ));
        }
        large.push_str("]}");
        let stored = pm_model::json::parse(&large).unwrap();
        let document = pm_model::Document::new(Some(stored), 1);
        let snapshot = Snapshot {
            doc_id: 7,
            revision: 1,
            document: Arc::new(document),
        };
        let layers = snapshot.root().unwrap().get("layers").unwrap();
        let median = |count: fn(&pm_model::Node) -> usize| {
            let mut samples = Vec::new();
            for _ in 0..21 {
                let start = std::time::Instant::now();
                assert_eq!(count(layers), 80);
                samples.push(start.elapsed());
            }
            samples.sort_unstable();
            samples[samples.len() / 2]
        };
        assert_eq!(keyframe_count(&snapshot), 80);
        let before = median(legacy);
        let after = median(keyframe_count_in);
        let mut row_samples = Vec::new();
        for _ in 0..21 {
            let start = std::time::Instant::now();
            assert_eq!(list(&snapshot).len(), 80);
            row_samples.push(start.elapsed());
        }
        row_samples.sort_unstable();
        let rows = row_samples[row_samples.len() / 2];
        eprintln!(
            "row refresh cost: list median {:.6} ms (avoided on reused samples); keyframe count walk median: legacy {:.6} ms, scalar-skipping {:.6} ms",
            rows.as_secs_f64() * 1e3,
            before.as_secs_f64() * 1e3,
            after.as_secs_f64() * 1e3
        );
    }
}
