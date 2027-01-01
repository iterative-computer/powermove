//! Decide whether a shipped panel needs a V8 publication from its native inputs.
use crate::data::Backend;
use pm_kernel::Published;
use pm_model::{Node, NodeKind};
use serde_json::Value;
use std::sync::Arc;

pub(crate) struct Inputs {
    published: Arc<Published>,
    state: Arc<pm_kernel::state::StateSnapshot>,
    media_revision: u64,
    facts: Vec<Value>,
    tool: Value,
    time: f64,
}

fn node_text(node: Option<&Node>) -> Option<&str> {
    match node?.kind() {
        NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}

/// Fast O(1) subtree equality leveraging `pm_model`'s copy-on-write `Arc` sharing.
/// Untouched containers share the exact same `Arc` pointer across revisions;
/// scalars and empty containers are compared directly.
fn same_node(a: Option<&Node>, b: Option<&Node>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => match (a.kind(), b.kind()) {
            (NodeKind::Null, NodeKind::Null) => true,
            (NodeKind::Bool(x), NodeKind::Bool(y)) => x == y,
            (NodeKind::Number(x), NodeKind::Number(y)) => x.to_bits() == y.to_bits(),
            (NodeKind::String(x), NodeKind::String(y)) => x == y,
            (NodeKind::Array(x), NodeKind::Array(y)) => {
                Arc::ptr_eq(x, y) || (x.is_empty() && y.is_empty())
            }
            (NodeKind::Object(x), NodeKind::Object(y)) => {
                Arc::ptr_eq(x, y) || (x.is_empty() && y.is_empty())
            }
            _ => false,
        },
        _ => false,
    }
}

fn same_layer_array(
    old_layers: Option<&Node>,
    new_layers: Option<&Node>,
    same_layer: impl Fn(&Node, &Node) -> bool,
) -> bool {
    if same_node(old_layers, new_layers) {
        return true;
    }
    let (Some(old_layers), Some(new_layers)) = (old_layers, new_layers) else {
        return false;
    };
    let (NodeKind::Array(old), NodeKind::Array(new)) = (old_layers.kind(), new_layers.kind()) else {
        return false;
    };
    old.len() == new.len()
        && old
            .iter()
            .zip(new.iter())
            .all(|(a, b)| same_node(Some(a), Some(b)) || same_layer(a, b))
}

fn layer_by_id<'a>(root: &'a Node, id: &str) -> Option<&'a Node> {
    let loc = pm_kernel::model::find_layer(root, id)?;
    pm_kernel::model::layer_at(root, &loc)
}

fn same_ancestor_locks(old_root: &Node, new_root: &Node, layer: &Node) -> bool {
    let mut group_id = node_text(layer.get("group"));
    let mut hops = 0usize;
    while let Some(gid) = group_id {
        hops += 1;
        if hops > 64 {
            break;
        }
        let old_group = layer_by_id(old_root, gid);
        let new_group = layer_by_id(new_root, gid);
        match (old_group, new_group) {
            (None, None) => break,
            (Some(og), Some(ng)) => {
                if !same_node(Some(og), Some(ng))
                    && (!same_node(og.get("lock"), ng.get("lock"))
                        || !same_node(og.get("group"), ng.get("group")))
                {
                    return false;
                }
                group_id = node_text(ng.get("group"));
            }
            _ => return false,
        }
    }
    true
}

fn contains_expression(node: &Node) -> bool {
    match node.kind() {
        NodeKind::Object(fields) => {
            let has_expr = |key: &str| {
                matches!(
                    node.get(key).map(Node::kind),
                    Some(NodeKind::String(s)) if s.as_str().is_some_and(|t| !t.trim().is_empty())
                )
            };
            if has_expr("expr") || has_expr("expression") {
                return true;
            }
            fields.values().any(contains_expression)
        }
        NodeKind::Array(items) => items.iter().any(contains_expression),
        _ => false,
    }
}

fn viewer_focused_group(ui: &pm_kernel::state::UiState) -> Option<&str> {
    ui.timeline
        .get("nativeModel")
        .and_then(|v| v.get("focusedGroup"))
        .and_then(pm_model::Value::as_str)
        .filter(|s| !s.is_empty())
}

fn viewer_ui_unchanged(
    old: &pm_kernel::state::UiState,
    new: &pm_kernel::state::UiState,
) -> bool {
    old.viewer == new.viewer
        && old.transport == new.transport
        && viewer_focused_group(old) == viewer_focused_group(new)
}

fn easing_doc_unchanged(
    old_root: &Node,
    new_root: &Node,
    selection: &pm_kernel::selection::Selection,
) -> bool {
    if selection.keys().is_empty() {
        return true;
    }
    let open = pm_kernel::model::open_comp_id(new_root);
    if pm_kernel::model::open_comp_id(old_root) != open {
        return false;
    }
    let (Some(old_comp), Some(new_comp)) = (
        pm_kernel::model::comp_node(old_root, open.as_deref()),
        pm_kernel::model::comp_node(new_root, open.as_deref()),
    ) else {
        return false;
    };
    if same_node(old_comp.get("layers"), new_comp.get("layers")) {
        return true;
    }
    let mut qualified_keys = std::collections::HashSet::new();
    for (_, key_id) in selection.key_layers() {
        qualified_keys.insert(key_id.as_str());
    }
    let has_unqualified = qualified_keys.len() < selection.keys().len();
    if has_unqualified && selection.layers().is_empty() {
        return false;
    }
    let layers_ok = selection.key_layers().iter().all(|(layer_id, _)| {
        same_node(layer_by_id(old_root, layer_id), layer_by_id(new_root, layer_id))
    });
    if !layers_ok {
        return false;
    }
    if has_unqualified {
        return selection.layers().iter().all(|layer_id| {
            same_node(layer_by_id(old_root, layer_id), layer_by_id(new_root, layer_id))
        });
    }
    true
}

fn fxbrowser_doc_unchanged(old_root: &Node, new_root: &Node, primary: Option<&str>) -> bool {
    let Some(id) = primary else {
        return true;
    };
    match (layer_by_id(old_root, id), layer_by_id(new_root, id)) {
        (None, None) => true,
        (Some(old_layer), Some(new_layer)) => {
            if same_node(Some(old_layer), Some(new_layer)) {
                return same_ancestor_locks(old_root, new_root, new_layer);
            }
            same_node(old_layer.get("type"), new_layer.get("type"))
                && same_node(old_layer.get("lock"), new_layer.get("lock"))
                && same_node(old_layer.get("group"), new_layer.get("group"))
                && same_node(old_layer.get("fx"), new_layer.get("fx"))
                && same_ancestor_locks(old_root, new_root, new_layer)
        }
        _ => false,
    }
}

fn effects_doc_unchanged(old_root: &Node, new_root: &Node, primary: Option<&str>) -> bool {
    let Some(id) = primary else {
        return true;
    };
    let open = pm_kernel::model::open_comp_id(new_root);
    if pm_kernel::model::open_comp_id(old_root) != open {
        return false;
    }
    let (Some(old_comp), Some(new_comp)) = (
        pm_kernel::model::comp_node(old_root, open.as_deref()),
        pm_kernel::model::comp_node(new_root, open.as_deref()),
    ) else {
        return false;
    };
    if !same_node(old_comp.get("fps"), new_comp.get("fps"))
        || !same_node(old_comp.get("dur"), new_comp.get("dur"))
    {
        return false;
    }
    match (layer_by_id(old_root, id), layer_by_id(new_root, id)) {
        (None, None) => true,
        (Some(old_layer), Some(new_layer)) => {
            let layer_ok = same_node(Some(old_layer), Some(new_layer))
                || (same_node(old_layer.get("type"), new_layer.get("type"))
                    && same_node(old_layer.get("name"), new_layer.get("name"))
                    && same_node(old_layer.get("lock"), new_layer.get("lock"))
                    && same_node(old_layer.get("group"), new_layer.get("group"))
                    && same_node(old_layer.get("fx"), new_layer.get("fx"))
                    && same_node(old_layer.get("from"), new_layer.get("from"))
                    && same_node(old_layer.get("s"), new_layer.get("s"))
                    && same_node(old_layer.get("start"), new_layer.get("start"))
                    && same_node(old_layer.get("dur"), new_layer.get("dur"))
                    && same_node(old_layer.get("out"), new_layer.get("out")));
            if !layer_ok || !same_ancestor_locks(old_root, new_root, new_layer) {
                return false;
            }
            let has_fx = matches!(
                new_layer.get("fx").map(Node::kind),
                Some(NodeKind::Array(items)) if !items.is_empty()
            );
            if !has_fx {
                return true;
            }
            if new_layer.get("fx").is_some_and(contains_expression) {
                return false;
            }
            // Effect layer/texture pickers list composition layer ids/names/types.
            same_layer_array(old_comp.get("layers"), new_comp.get("layers"), |a, b| {
                same_node(a.get("id"), b.get("id"))
                    && same_node(a.get("name"), b.get("name"))
                    && same_node(a.get("type"), b.get("type"))
            })
        }
        _ => false,
    }
}

fn viewer_doc_unchanged(old_root: &Node, new_root: &Node) -> bool {
    let open = pm_kernel::model::open_comp_id(new_root);
    if pm_kernel::model::open_comp_id(old_root) != open {
        return false;
    }
    let (Some(old_comp), Some(new_comp)) = (
        pm_kernel::model::comp_node(old_root, open.as_deref()),
        pm_kernel::model::comp_node(new_root, open.as_deref()),
    ) else {
        return false;
    };
    for field in ["name", "w", "h", "dur", "fps", "work"] {
        if !same_node(old_comp.get(field), new_comp.get(field)) {
            return false;
        }
    }
    let active_layers_ok = same_layer_array(old_comp.get("layers"), new_comp.get("layers"), |a, b| {
        same_node(a.get("id"), b.get("id"))
            && same_node(a.get("name"), b.get("name"))
            && same_node(a.get("type"), b.get("type"))
            && same_node(a.get("group"), b.get("group"))
            && same_node(a.get("threeD"), b.get("threeD"))
            && same_node(a.get("d"), b.get("d"))
    });
    if !active_layers_ok {
        return false;
    }
    let (old_comps, new_comps) = (old_root.get("comps"), new_root.get("comps"));
    if same_node(old_comps, new_comps) {
        return true;
    }
    let (Some(old_comps), Some(new_comps)) = (old_comps, new_comps) else {
        return false;
    };
    let (NodeKind::Object(old_map), NodeKind::Object(new_map)) = (old_comps.kind(), new_comps.kind())
    else {
        return false;
    };
    old_map.len() == new_map.len()
        && old_map.iter().zip(new_map.iter()).all(|((ok, oc), (nk, nc))| {
            ok == nk
                && (same_node(Some(oc), Some(nc))
                    || (same_node(oc.get("name"), nc.get("name"))
                        && same_layer_array(oc.get("layers"), nc.get("layers"), |a, b| {
                            same_node(a.get("type"), b.get("type"))
                                && same_node(a.get("d"), b.get("d"))
                        })))
        })
}

/// True when two layer nodes differ only in animated property tracks (`p`) or
/// timeline visibility/mix switches (`on`, `solo`, `mute`), which never hold
/// asset references, LUTs, or precomp targets.
fn layer_differs_only_in_properties(a: &Node, b: &Node) -> bool {
    let (NodeKind::Object(old_map), NodeKind::Object(new_map)) = (a.kind(), b.kind()) else {
        return false;
    };
    let ignored = |k: &pm_model::JsString| matches!(k.as_str(), Some("p" | "on" | "solo" | "mute"));
    for (k, v) in old_map.iter() {
        if ignored(k) {
            continue;
        }
        if !same_node(Some(v), new_map.get(k)) {
            return false;
        }
    }
    for (k, _) in new_map.iter() {
        if ignored(k) {
            continue;
        }
        if old_map.get(k).is_none() {
            return false;
        }
    }
    true
}

/// The Outliner shows names, kinds, order, nesting, eyes, locks and parts:
/// moving, animating or trimming a layer leaves it as it was.
fn outliner_doc_unchanged(old_root: &Node, new_root: &Node, comp: Option<&str>) -> bool {
    let (Some(old), Some(new)) =
        (pm_kernel::model::comp_node(old_root, comp), pm_kernel::model::comp_node(new_root, comp))
    else {
        return false;
    };
    same_layer_array(old.get("layers"), new.get("layers"), |a, b| {
        ["id", "type", "name", "group", "parent", "threeD", "on", "lock", "d"]
            .into_iter()
            .all(|field| same_node(a.get(field), b.get(field)))
    })
}

fn assets_comp_unchanged(old_comp: &Node, new_comp: &Node) -> bool {
    if same_node(Some(old_comp), Some(new_comp)) {
        return true;
    }
    for field in ["name", "w", "h", "dur", "fps", "bg"] {
        if !same_node(old_comp.get(field), new_comp.get(field)) {
            return false;
        }
    }
    same_layer_array(
        old_comp.get("layers"),
        new_comp.get("layers"),
        layer_differs_only_in_properties,
    )
}

fn assets_doc_unchanged(old_root: &Node, new_root: &Node) -> bool {
    for field in [
        "assets",
        "assetFolders",
        pm_kernel::asset_order::FIELD,
        "compId",
    ] {
        if !same_node(old_root.get(field), new_root.get(field)) {
            return false;
        }
    }
    if !assets_comp_unchanged(old_root, new_root) {
        return false;
    }
    let (old_comps, new_comps) = (old_root.get("comps"), new_root.get("comps"));
    if same_node(old_comps, new_comps) {
        return true;
    }
    let (Some(old_comps), Some(new_comps)) = (old_comps, new_comps) else {
        return false;
    };
    let (NodeKind::Object(old_map), NodeKind::Object(new_map)) = (old_comps.kind(), new_comps.kind())
    else {
        return false;
    };
    old_map.len() == new_map.len()
        && old_map
            .iter()
            .zip(new_map.iter())
            .all(|((ok, oc), (nk, nc))| ok == nk && assets_comp_unchanged(oc, nc))
}

impl Inputs {
    pub(crate) fn revision(&self) -> u64 {
        self.published.revision()
    }

    pub(crate) fn state_revision(&self) -> u64 {
        self.state.revision
    }

    pub(crate) fn read(backend: &Backend) -> Option<Self> {
        let facts = match backend.panel_id.as_str() {
            "inspector" => &["playing", "layerFailures", "focusPart", "textSelection", "vectorEdit", "vectorGhosts"][..],
            "viewer" => &[
                "stage",
                "look",
                "effectiveQuality",
                "studioRender",
                "studioRefineProgress",
                "timelineShown",
                "playing",
                "looping",
                "channels",
                "review",
                "frameLoading",
                "frameFailed",
            ],
            "timeline" => &["playing"],
            "layer-effects" | "color" | "assets" | "fxbrowser" | "easing" | "outliner" => &[],
            _ => return None,
        };
        let published = backend.published()?;
        let state = backend.kernel.state();
        let tool = if backend.panel_id == "inspector" {
            let ui_tool = state
                .ui
                .get(&backend.identity.project)
                .map_or(&published.ui_state.tool, |u| &u.tool);
            serde_json::json!({
                "ui": crate::data::wire(ui_tool),
                "fact": backend.native.facts.get("tool").cloned().unwrap_or(Value::Null),
            })
        } else {
            Value::Null
        };
        Some(Self {
            published,
            state,
            media_revision: if backend.panel_id == "assets" {
                backend.native.media_sequence
            } else {
                0
            },
            facts: facts
                .iter()
                .map(|key| backend.native.facts[*key].clone())
                .collect(),
            tool,
            time: backend.time(),
        })
    }

    pub(crate) fn unchanged(&self, current: &Self, panel: &str, reads_time: bool) -> bool {
        let old = &self.published;
        let new = &current.published;
        let state_unchanged = if self.state.revision == current.state.revision {
            true
        } else {
            match panel {
                "assets" | "outliner" => true,
                "layer-effects" | "color" => {
                    Arc::ptr_eq(&self.state.registries, &current.state.registries)
                }
                "fxbrowser" => {
                    Arc::ptr_eq(&self.state.registries, &current.state.registries)
                        && Arc::ptr_eq(&self.state.settings, &current.state.settings)
                }
                "viewer" => viewer_ui_unchanged(&old.ui_state, &new.ui_state),
                "inspector" => {
                    Arc::ptr_eq(&self.state.registries, &current.state.registries)
                        && Arc::ptr_eq(&self.state.settings, &current.state.settings)
                        && Arc::ptr_eq(&self.state.extensions, &current.state.extensions)
                }
                _ => false,
            }
        };
        if old.snapshot.doc_id != new.snapshot.doc_id
            || !state_unchanged
            || self.media_revision != current.media_revision
            || self.facts != current.facts
            || self.tool != current.tool
            || (reads_time && self.time != current.time)
        {
            return false;
        }
        let meta_unchanged = match panel {
            "assets" => true,
            "timeline" => old.selection == new.selection && old.workspace == new.workspace,
            "fxbrowser" | "layer-effects" | "color" => {
                old.selection.layers() == new.selection.layers()
            }
            "easing" => {
                old.selection.keys() == new.selection.keys()
                    && old.selection.key_layers() == new.selection.key_layers()
                    && (new.selection.keys().is_empty()
                        || old.selection.layers() == new.selection.layers())
            }
            "viewer" => {
                old.selection == new.selection && viewer_ui_unchanged(&old.ui_state, &new.ui_state)
            }
            _ => old.selection == new.selection,
        };
        if !meta_unchanged {
            return false;
        }
        if old.revision() == new.revision() {
            return true;
        }
        let (Some(old_root), Some(new_root)) = (old.snapshot.root(), new.snapshot.root()) else {
            return false;
        };
        match panel {
            "easing" => easing_doc_unchanged(old_root, new_root, &new.selection),
            "fxbrowser" => fxbrowser_doc_unchanged(old_root, new_root, new.selection.primary()),
            "layer-effects" | "color" => {
                effects_doc_unchanged(old_root, new_root, new.selection.primary())
            }
            "viewer" => viewer_doc_unchanged(old_root, new_root),
            "assets" => assets_doc_unchanged(old_root, new_root),
            "outliner" => outliner_doc_unchanged(old_root, new_root, new.snapshot.open_comp().as_deref()),
            _ => false,
        }
    }

    // The actor can publish during a query. Only record the snapshot when
    // all queries had the same inputs available throughout the worker call.
    pub(crate) fn same_publication(&self, current: &Self) -> bool {
        Arc::ptr_eq(&self.published, &current.published)
            && self.state.revision == current.state.revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{
        Call, Caller, KernelActor, KernelConfig, OpenSource, Request, SelectionCall, WriteBody,
    };
    use pm_model::patch::{Patch, PathPart};
    use serde_json::json;

    fn sample_kernel() -> KernelActor {
        let actor = KernelActor::spawn(KernelConfig::default());
        let project = pm_model::json::parse(
            r##"{
                "id": "synthetic",
                "name": "Pub test",
                "compId": "c1",
                "w": 1920,
                "h": 1080,
                "fps": 30,
                "dur": 10,
                "bg": "#000000",
                "assets": {"a1": {"name": "clip.mp4", "kind": "video"}},
                "assetFolders": {},
                "comps": {},
                "layers": [
                    {"id": "g1", "name": "Group", "type": "group", "from": 0, "dur": 10, "on": true, "lock": false, "d": {}},
                    {
                        "id": "l1",
                        "name": "Hero",
                        "type": "shape",
                        "group": "g1",
                        "from": 0,
                        "dur": 10,
                        "on": true,
                        "lock": false,
                        "p": {"scale.x": {"v": 100, "kf": []}},
                        "d": {"w": 100, "h": 100},
                        "fx": []
                    }
                ]
            }"##,
        )
        .unwrap();
        actor
            .handle()
            .open("synthetic", OpenSource::Untitled(project))
            .wait()
            .unwrap()
            .unwrap();
        actor
    }

    fn apply_patch(kernel: &pm_kernel::KernelHandle, path: &[&str], value: Value) {
        let rev = kernel.published("synthetic").unwrap().revision();
        let parts: Vec<PathPart> = path
            .iter()
            .map(|p| {
                if let Ok(index) = p.parse::<usize>() {
                    PathPart::Index(index as f64)
                } else {
                    PathPart::Key((*p).into())
                }
            })
            .collect();
        let patch = Patch::set(parts, crate::data::model(&value).unwrap());
        let ack = kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    Call::Transact {
                        label: Some("Patch".into()),
                        expected_revision: Some(rev),
                        body: WriteBody::Ops(vec![pm_model::Op::Leaf(patch)]),
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        assert_ne!(ack.revision, rev, "patch at {path:?} did not change revision");
    }

    fn read_inputs(kernel: &pm_kernel::KernelHandle, panel: &str) -> Inputs {
        let identity = pm_surface::host_api::Identity {
            realm: format!("test-{panel}"),
            generation: 1,
            project: "synthetic".into(),
        };
        let backend = Backend::new(kernel.clone(), identity, panel, false).unwrap();
        Inputs::read(&backend).unwrap()
    }

    #[test]
    fn transform_keyframe_edit_leaves_unrelated_panels_unchanged() {
        let actor = sample_kernel();
        let kernel = actor.handle();
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: vec!["l1".into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();

        let panels = [
            "assets",
            "fxbrowser",
            "layer-effects",
            "color",
            "viewer",
            "easing",
            "outliner",
            "timeline",
            "inspector",
        ];
        let before: Vec<(&str, Inputs)> = panels
            .iter()
            .map(|&p| (p, read_inputs(&kernel, p)))
            .collect();

        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "p", "scale.x", "kf"],
            json!([{"id": "k1", "t": 0.0, "v": 120}]),
        );

        for (panel, old_inputs) in before {
            let new_inputs = read_inputs(&kernel, panel);
            assert_ne!(old_inputs.revision(), new_inputs.revision());
            let unchanged = old_inputs.unchanged(&new_inputs, panel, false);
            if matches!(panel, "timeline" | "inspector") {
                assert!(!unchanged, "{panel} must republish on transform keyframe edit");
            } else {
                assert!(
                    unchanged,
                    "{panel} should stay unchanged across a transform keyframe edit"
                );
            }
        }
        actor.shutdown();
    }

    #[test]
    fn relevant_document_edits_invalidate_each_panel() {
        let actor = sample_kernel();
        let kernel = actor.handle();
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::Layers {
                        ids: vec!["l1".into()],
                        add: false,
                    },
                ),
            )
            .wait()
            .unwrap()
            .unwrap();

        let snap = |panel: &str| read_inputs(&kernel, panel);

        // 1. Adding an effect invalidates fxbrowser, layer-effects, color, assets
        //    (effect could reference a LUT), while leaving viewer & easing (0 keys) unchanged.
        let (fx0, le0, co0, as0, vw0, ea0) = (
            snap("fxbrowser"),
            snap("layer-effects"),
            snap("color"),
            snap("assets"),
            snap("viewer"),
            snap("easing"),
        );
        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "fx"],
            json!([{"id": "fx1", "type": "blur", "params": {"radius": 10}}]),
        );
        assert!(!fx0.unchanged(&snap("fxbrowser"), "fxbrowser", false));
        assert!(!le0.unchanged(&snap("layer-effects"), "layer-effects", false));
        assert!(!co0.unchanged(&snap("color"), "color", false));
        assert!(!as0.unchanged(&snap("assets"), "assets", false));
        assert!(vw0.unchanged(&snap("viewer"), "viewer", false));
        assert!(ea0.unchanged(&snap("easing"), "easing", false));

        // 2. Adding an expression inside an effect forces layer-effects & color to republish
        //    even on a transform edit (expression could reference transform values).
        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "fx"],
            json!([{"id": "fx1", "type": "blur", "params": {"radius": {"v": 10, "expr": "time * 2"}}}]),
        );
        let (le_expr, co_expr) = (snap("layer-effects"), snap("color"));
        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "p", "scale.x", "kf"],
            json!([{"id": "k1", "t": 0.0, "v": 150}]),
        );
        assert!(!le_expr.unchanged(&snap("layer-effects"), "layer-effects", false));
        assert!(!co_expr.unchanged(&snap("color"), "color", false));

        // 3. Locking an ancestor group invalidates fxbrowser, layer-effects, color.
        let (fx_g, le_g, co_g) = (snap("fxbrowser"), snap("layer-effects"), snap("color"));
        apply_patch(&kernel, &["comps", "c1", "layers", "0", "lock"], json!(true));
        assert!(!fx_g.unchanged(&snap("fxbrowser"), "fxbrowser", false));
        assert!(!le_g.unchanged(&snap("layer-effects"), "layer-effects", false));
        assert!(!co_g.unchanged(&snap("color"), "color", false));

        // 4. Renaming a layer invalidates viewer, layer-effects, color, assets (fxbrowser stays unchanged).
        let (vw_n, le_n, fx_n) = (snap("viewer"), snap("layer-effects"), snap("fxbrowser"));
        apply_patch(&kernel, &["comps", "c1", "layers", "1", "name"], json!("Renamed"));
        assert!(!vw_n.unchanged(&snap("viewer"), "viewer", false));
        assert!(!le_n.unchanged(&snap("layer-effects"), "layer-effects", false));
        assert!(fx_n.unchanged(&snap("fxbrowser"), "fxbrowser", false));
        let ou = snap("outliner");
        apply_patch(&kernel, &["comps", "c1", "layers", "1", "name"], json!("Again"));
        assert!(!ou.unchanged(&snap("outliner"), "outliner", false));

        // 5. Selected keyframes invalidate easing when their layer changes.
        kernel
            .call(
                "synthetic",
                Request::new(
                    Caller::native(),
                    SelectionCall::LayerKeys(vec![("l1".into(), "k1".into())]),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let ea_k = snap("easing");
        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "p", "scale.x", "kf"],
            json!([{"id": "k1", "t": 0.0, "v": 180}]),
        );
        assert!(!ea_k.unchanged(&snap("easing"), "easing", false));

        // 6. Changing comp width invalidates viewer and assets.
        let (vw_w, as_w) = (snap("viewer"), snap("assets"));
        apply_patch(&kernel, &["comps", "c1", "w"], json!(1280));
        assert!(!vw_w.unchanged(&snap("viewer"), "viewer", false));
        assert!(!as_w.unchanged(&snap("assets"), "assets", false));

        actor.shutdown();
    }

    #[test]
    fn viewer_and_project_commands_succeed_after_skipped_unchanged_revision() {
        use pm_surface::host_api::{HOST_API_VERSION, HostOperation, HostRequest};
        use pm_surface::host_data::KernelData;

        let actor = sample_kernel();
        let kernel = actor.handle();
        let identity = pm_surface::host_api::Identity {
            realm: "viewer-skip".into(),
            generation: 1,
            project: "synthetic".into(),
        };
        let backend = Arc::new(std::sync::Mutex::new(
            Backend::new(kernel.clone(), identity.clone(), "viewer", false).unwrap(),
        ));
        let first = backend.lock().unwrap().viewer_snapshot().unwrap();
        let seen_rev = kernel.published("synthetic").unwrap().revision();
        {
            let mut b = backend.lock().unwrap();
            b.last_publication = Inputs::read(&b);
        }

        // Unrelated transform edit bumps document revision without affecting viewer.
        apply_patch(
            &kernel,
            &["comps", "c1", "layers", "1", "p", "scale.x", "kf"],
            json!([{"id": "k1", "t": 0.0, "v": 140}]),
        );
        assert_ne!(kernel.published("synthetic").unwrap().revision(), seen_rev);

        // Sending viewer.chrome.drive from the skipped revision must succeed.
        let mut service = crate::data::Data(backend.clone());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        service
            .enqueue(
                HostRequest {
                    version: HOST_API_VERSION,
                    realm: identity.realm.clone(),
                    generation: identity.generation,
                    project: identity.project.clone(),
                    request_id: 1,
                    expected_revision: seen_rev,
                    expected_state_revision: None,
                    operation: HostOperation::Command {
                        command: "viewer.chrome.drive".into(),
                        args: json!({
                            "ticket": first["model"]["ticket"],
                            "element": "viewer.zoom",
                            "argument": 2
                        }),
                    },
                },
                tx,
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let ack = loop {
            backend.lock().unwrap().tick().unwrap();
            if let Ok(ack) = rx.try_recv() {
                break ack;
            }
            assert!(std::time::Instant::now() < deadline, "viewer.chrome.drive timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(ack.accepted, "viewer command after skipped revision failed: {:?}", ack.error);
        actor.shutdown();
    }

    /// Every panel that may skip a publication, with the payload it would show.
    fn payloads(kernel: &pm_kernel::KernelHandle) -> Vec<(&'static str, Inputs, Value)> {
        ["assets", "fxbrowser", "layer-effects", "color", "viewer", "easing", "outliner"]
            .into_iter()
            .map(|panel| {
                let identity = pm_surface::host_api::Identity {
                    realm: format!("fuzz-{panel}"),
                    generation: 1,
                    project: "synthetic".into(),
                };
                let mut b = Backend::new(kernel.clone(), identity, panel, false).unwrap();
                b.sync().unwrap();
                let shown = match panel {
                    "assets" => b.project_view(None),
                    "fxbrowser" => b.target(),
                    "viewer" => b.viewer_snapshot(),
                    "easing" => b.easing_state(),
                    "outliner" => b.outliner_state(),
                    _ => b.projection(),
                };
                let mut shown = shown.unwrap_or_else(|e| json!({ "error": e }));
                forget_revisions(&mut shown);
                (panel, Inputs::read(&b).unwrap(), shown)
            })
            .collect()
    }

    fn forget_revisions(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("revision");
                map.remove("ticket");
                map.values_mut().for_each(forget_revisions);
            }
            Value::Array(items) => items.iter_mut().for_each(forget_revisions),
            _ => {}
        }
    }

    /// Each field of the document, with another value of its own type.
    fn mutations(value: &Value, path: &mut Vec<String>, out: &mut Vec<(Vec<String>, Value)>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    path.push(key.clone());
                    mutations(child, path, out);
                    path.pop();
                }
            }
            Value::Array(items) => {
                if !items.is_empty() {
                    out.push((path.clone(), json!(items[1..])));
                    let mut reversed = items.clone();
                    reversed.reverse();
                    out.push((path.clone(), json!(reversed)));
                }
                for (index, child) in items.iter().enumerate() {
                    path.push(index.to_string());
                    mutations(child, path, out);
                    path.pop();
                }
            }
            Value::Bool(b) => out.push((path.clone(), json!(!b))),
            Value::Number(n) => {
                let n = n.as_f64().unwrap();
                out.push((path.clone(), json!(n + 1.)));
                out.push((path.clone(), json!(n / 2.)));
            }
            Value::String(s) => {
                out.push((path.clone(), json!(format!("{s}x"))));
                out.push((path.clone(), json!("")));
            }
            Value::Null => {}
        }
    }

    fn rich_project() -> Value {
        let effects: Vec<Value> = pm_fx_defs::builtins()
            .effects
            .iter()
            .step_by(40)
            .enumerate()
            .map(|(i, d)| json!({"id": format!("fx{i}"), "type": d.id, "on": true, "params": {}}))
            .collect();
        let layers = json!([
            {"id":"g0","name":"Outer","type":"group","from":0,"dur":10,"on":true,"lock":false,"d":{}},
            {"id":"g1","name":"Group","type":"group","group":"g0","from":0,"dur":10,"on":true,"lock":false,"d":{}},
            {"id":"l1","name":"Hero","type":"shape","group":"g1","parent":"n1","from":1,"dur":8,"on":true,"solo":false,
             "lock":false,"shy":false,"mblur":false,"blend":"normal","threeD":false,"label":"#ff0000",
             "p":{"opacity":{"v":80,"kf":[{"id":"k1","t":1,"v":0,"e":[0.3,0,0.7,1]},{"id":"k2","t":3,"v":80,"e":[0.3,0,0.7,1]}]},
                  "position.x":{"v":10,"kf":[],"expr":"time * 2"},"scale.x":{"v":100,"kf":[]}},
             "d":{"shape":"rect","w":100,"h":100,"color":"#ffffff","extrusion":{"enabled":false}},
             "fx":effects},
            {"id":"n1","name":"Rig","type":"null","from":0,"dur":10,"on":true,"lock":false,"p":{"rotation":{"v":3,"kf":[]}},"d":{}},
            {"id":"v1","name":"Clip","type":"video","from":0,"dur":4,"on":true,"lock":false,"mute":false,
             "p":{"volume":{"v":100,"kf":[]}},"d":{"asset":"a1","fit":"cover","trim":0,"speed":1,"w":64,"h":36},
             "fx":[{"id":"lut","type":"lut","on":true,"params":{"asset":{"v":"a2"}}}]},
            {"id":"pc","name":"Nested","type":"precomp","from":0,"dur":4,"on":true,"lock":false,"p":{},"d":{"comp":"c2"},"fx":[]},
            {"id":"t1","name":"Title","type":"text","threeD":true,"from":0,"dur":4,"on":true,"lock":false,"p":{},
             "d":{"text":"Hi","font":"Helvetica","color":"#112233","extrusion":{"enabled":true}},"fx":[]}
        ]);
        json!({
            "id":"synthetic","name":"Film","compId":"c1","w":1920,"h":1080,"fps":30,"dur":10,"bg":"#000000",
            "work":[0,5],
            "assets":{"a1":{"name":"clip.mp4","kind":"video","w":64,"h":36,"dur":4,"size":9,"folder":"f1","sourcePath":"/x/clip.mp4"},
                      "a2":{"name":"Look.cube","kind":"lut","format":"cube"}},
            "assetFolders":{"f1":{"name":"Footage"},"f2":{"name":"Sub","parent":"f1"}},
            "comps":{"c2":{"id":"c2","name":"Inner","w":320,"h":180,"fps":24,"dur":4,"bg":"#000000",
                "layers":[{"id":"i1","name":"Dot","type":"video","from":0,"dur":4,"on":true,"lock":false,"p":{},"d":{"asset":"a1"},"fx":[]}]}},
            "layers":layers
        })
    }

    /// A panel may skip a publication only when what it shows did not change.
    /// Edit every field of a project in turn and compare the real payloads.
    #[test]
    fn a_skipped_publication_never_hides_a_change() {
        let mut wrong = std::collections::BTreeSet::new();
        let (mut edits, mut changed, mut skipped) = (0, 0, 0);
        for (layers, keys) in [
            (vec!["l1"], vec![("l1", "k1")]),
            (vec!["v1", "t1"], vec![]),
        ] {
            let actor = KernelActor::spawn(KernelConfig::default());
            let kernel = actor.handle();
            let project = crate::data::model(&rich_project()).unwrap();
            kernel.open("synthetic", OpenSource::Untitled(project)).wait().unwrap().unwrap();
            // Locking or removing a layer deselects it, so every edit starts here.
            let select = || {
                let mut calls = vec![SelectionCall::Layers {
                    ids: layers.iter().map(|s| s.to_string()).collect(),
                    add: false,
                }];
                if !keys.is_empty() {
                    calls.push(SelectionCall::LayerKeys(
                        keys.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
                    ));
                }
                for call in calls {
                    kernel.call("synthetic", Request::new(Caller::native(), call)).wait().unwrap().unwrap();
                }
            };
            select();
            let root = crate::data::wire(&kernel.published("synthetic").unwrap().snapshot.root().unwrap().to_value());
            let mut all = vec![];
            mutations(&root, &mut vec![], &mut all);
            let mut before = payloads(&kernel);
            let first: Vec<Value> = before.iter().map(|(.., shown)| shown.clone()).collect();
            assert_eq!(first[2]["target"], "Layer");
            for (path, value) in all {
                let revision = kernel.published("synthetic").unwrap().revision();
                let set = |value: &Value, revision| {
                    let parts: Vec<PathPart> = path.iter().map(|p| match p.parse::<usize>() {
                        Ok(i) => PathPart::Index(i as f64),
                        _ => PathPart::Key(p.as_str().into()),
                    }).collect();
                    kernel.call("synthetic", Request::new(Caller::native(), Call::Transact {
                        label: Some("Fuzz".into()),
                        expected_revision: Some(revision),
                        body: WriteBody::Ops(vec![pm_model::Op::Leaf(Patch::set(parts, crate::data::model(value).unwrap()))]),
                    })).wait().unwrap()
                };
                if set(&value, revision).is_err() || kernel.published("synthetic").unwrap().revision() == revision {
                    continue;
                }
                edits += 1;
                let after = payloads(&kernel);
                for ((panel, old, shown), (_, new, now)) in before.iter().zip(&after) {
                    let same = shown == now;
                    let skip = old.unchanged(new, panel, false);
                    changed += usize::from(!same);
                    skipped += usize::from(skip);
                    if skip && !same {
                        wrong.insert(format!("{panel}: {} = {value} (selected {layers:?})", path.join(".")));
                    }
                }
                // Back to the original, from which the next edit starts.
                let mut original = &root;
                for part in &path {
                    original = match part.parse::<usize>() {
                        Ok(i) if original.is_array() => &original[i],
                        _ => &original[part.as_str()],
                    };
                }
                let revision = kernel.published("synthetic").unwrap().revision();
                let _ = set(original, revision);
                select();
                before = payloads(&kernel);
                for ((panel, _, shown), first) in before.iter().zip(&first) {
                    assert_eq!(shown, first, "{panel} after restoring {path:?}");
                }
            }
            actor.shutdown();
        }
        println!("{edits} edits, {changed} changed payloads, {skipped} skipped");
        assert!(edits > 300 && changed > 50 && skipped > 1000);
        assert!(wrong.is_empty(), "{} skipped a visible change:\n{wrong:#?}", wrong.len());
    }
}
