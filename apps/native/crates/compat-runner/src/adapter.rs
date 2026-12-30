//! A realm's kernel channel on the shared actor. Reads never serialize the
//! document: a reply carries a document only when its revision moved, and then
//! as operations against the last one sent, or whole when those can't express it.
use pm_kernel::{
    Ack, Call, Caller, ChangeCause, Direction, EditCall, HistoryCall, KernelHandle, Origin, Published,
    QueryMirror, Reply, Request, SelectionCall, WorkspaceCall, WriteBody, Writer,
    state::{StateOp, StateTransaction},
};
use pm_model::{Op, PathPart, canonical};
use pm_runtime_v8::{Error, Result};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

/// How long a realm started before its project's open finished waits for
/// the project (a 285 MB project opens in about five seconds; a recovery
/// question waits on the person).
const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

fn model(value: &Value) -> pm_model::Value {
    pm_model::json::parse(&value.to_string()).expect("JSON model input")
}
/// The project's workspace, or the shipped app's default one when it stores
/// none: in v1–3 `PM.WS.current` always held a workspace with `layout.docks`,
/// and extensions (themes among them) edit it on activation.
fn workspace(value: &pm_model::Value) -> Value {
    let stored = wire(value);
    if stored["layout"]["docks"].is_array() {
        return stored;
    }
    let p = |id: &str, extra: Value| {
        let mut panel = json!({"id": id});
        if let (Some(panel), Some(extra)) = (panel.as_object_mut(), extra.as_object()) {
            panel.extend(extra.clone());
        }
        panel
    };
    json!({"id":"design","name":"Default","builtin":true,"density":"normal",
    "theme":{"accent":"#FF6019"},"features":{"autosave":true,"adaptiveQuality":true},
    "layout":{"docks":[
        {"id":"left","size":300,"panels":[p("assets",json!({"flex":true,"group":"project"})),
            p("layer-effects",json!({"flex":true,"group":"project","active":true}))]},
        {"id":"center","panels":[p("viewer",json!({"flex":true}))]},
        {"id":"bottom","size":344,"panels":[p("timeline",json!({"flex":true}))]},
        {"id":"right","size":300,"panels":[p("inspector",json!({"flex":true})),p("fxbrowser",json!({"size":268}))]}
    ]}})
}
fn wire(value: &pm_model::Value) -> Value {
    serde_json::from_str(&pm_model::json::to_canonical_string(value)).expect("JSON model output")
}
fn ops(args: &Value) -> Result<Vec<Op>> {
    args["ops"]
        .as_array()
        .ok_or(Error::Invalid("operation array"))?
        .iter()
        .map(|v| Op::from_value(&model(v)).map_err(|_| Error::Invalid("invalid operation")))
        .collect()
}
fn label(args: &Value) -> String {
    args["label"].as_str().unwrap_or("Edit").into()
}
fn lease(args: &Value) -> Result<u64> {
    args["lease"].as_u64().ok_or(Error::Invalid("edit lease"))
}
fn realized(published: &Published) -> pm_model::Value {
    canonical::realize_project(
        published
            .snapshot
            .document
            .to_value()
            .unwrap_or(pm_model::Value::Null),
    )
}
/// Streams `canonical::realize_project` JSON directly from the shared tree
/// without materializing a full `pm_model::Value` clone.
fn write_realized_node(root: &pm_model::Node, sink: &mut String) {
    use pm_model::json::write::{push_quoted, write_canonical};
    use pm_model::{JsString, Node, NodeKind};

    let NodeKind::Object(project) = root.kind() else {
        write_canonical(root, sink);
        return;
    };
    let realized = project
        .get(b"compId".as_slice())
        .and_then(|n| match n.kind() {
            NodeKind::String(s) if !s.as_bytes().is_empty() => Some(s),
            _ => None,
        })
        .and_then(|id| {
            let NodeKind::Object(comps) = project.get(b"comps".as_slice())?.kind() else {
                return None;
            };
            let NodeKind::Object(comp) = comps.get(id.as_bytes())?.kind() else {
                return None;
            };
            Some((id, comps, comp))
        });
    let Some((open_id, comps, comp)) = realized else {
        write_canonical(root, sink);
        return;
    };
    enum Member<'a> {
        Node(&'a Node),
        Comps(&'a pm_model::json::ObjectMap<Node>, &'a JsString),
    }
    let mut out: Vec<(JsString, Member<'_>)> = Vec::with_capacity(project.len() + 12);
    for (k, v) in project.iter() {
        if k.as_bytes() == b"comps" {
            out.push((k.clone(), Member::Comps(comps, open_id)));
        } else {
            out.push((k.clone(), Member::Node(v)));
        }
    }
    for (k, v) in comp.iter() {
        let target = match k.as_str() {
            Some("name") => "compName",
            Some(f) if canonical::COMPOSITION_FIELDS.contains(&f) => f,
            _ => continue,
        };
        let target = JsString::from(target);
        out.retain(|(existing, _)| *existing != target);
        out.push((target, Member::Node(v)));
    }
    out.sort_by(|a, b| a.0.cmp_utf16(&b.0));
    sink.push_str("{");
    for (i, (k, member)) in out.iter().enumerate() {
        if i > 0 {
            sink.push_str(",");
        }
        push_quoted(k, sink);
        sink.push_str(":");
        match member {
            Member::Node(node) => write_canonical(*node, sink),
            Member::Comps(comps, open) => {
                let mut entries: Vec<(&JsString, &Node)> =
                    comps.iter().filter(|(cid, _)| *cid != *open).collect();
                entries.sort_by(|a, b| a.0.cmp_utf16(b.0));
                sink.push_str("{");
                for (j, (cid, c)) in entries.iter().enumerate() {
                    if j > 0 {
                        sink.push_str(",");
                    }
                    push_quoted(cid, sink);
                    sink.push_str(":");
                    write_canonical(*c, sink);
                }
                sink.push_str("}");
            }
        }
    }
    sink.push_str("}");
}

/// The most layers a project is sent whole with.
const SKELETON_LAYERS: usize = 64;

/// Counts total layers across the project (open composition + stored `comps`).
fn total_layer_count(root: &pm_model::Node) -> usize {
    use pm_model::NodeKind;
    let NodeKind::Object(project) = root.kind() else {
        return 0;
    };
    let mut count = project
        .get(b"layers".as_slice())
        .and_then(|n| match n.kind() {
            NodeKind::Array(a) => Some(a.len()),
            _ => None,
        })
        .unwrap_or(0);
    if let Some(NodeKind::Object(comps)) = project.get(b"comps".as_slice()).map(|n| n.kind()) {
        for (_, comp) in comps.iter() {
            if let NodeKind::Object(c) = comp.kind()
                && let Some(NodeKind::Array(a)) = c.get(b"layers".as_slice()).map(|n| n.kind())
            {
                count += a.len();
            }
        }
    }
    count
}

/// Header keys kept on each layer in the lightweight skeleton so startup scans
/// (like `anchor-point`'s layer-id collection) read `id`, `name`, `type`,
/// timing and flags without hydrating any layer's `p`/`d`/`fx`/`masks` tree.
const SKELETON_LAYER_KEYS: &[&[u8]] = &[
    b"id",
    b"name",
    b"type",
    b"from",
    b"dur",
    b"group",
    b"parent",
    b"visible",
    b"locked",
    b"solo",
    b"shy",
    b"threeD",
    b"blend",
    b"collapsed",
    b"labelColor",
    b"track",
];

fn write_skeleton_layer(layer: &pm_model::Node, sink: &mut String) {
    use pm_model::NodeKind;
    use pm_model::json::write::{push_quoted, write_canonical};
    let NodeKind::Object(map) = layer.kind() else {
        write_canonical(layer, sink);
        return;
    };
    sink.push_str("{\"__pmLazyLayer\":true");
    for (k, v) in map.iter() {
        if SKELETON_LAYER_KEYS.contains(&k.as_bytes()) {
            sink.push(',');
            push_quoted(k, sink);
            sink.push(':');
            write_canonical(v, sink);
        }
    }
    sink.push('}');
}

/// Streams a lightweight realized project skeleton (`__pmLazyComps: true`,
/// `__pmLazyLayers: true`, `comps: {}`, and header-only `layers` with
/// `__pmLazyLayer: true`) so compat V8 realms do not materialize a ~120 MB JS
/// mirror of large projects unless an extension actually reads heavy fields.
fn write_realized_node_lightweight(root: &pm_model::Node, sink: &mut String) {
    use pm_model::json::write::{push_quoted, write_canonical};
    use pm_model::{JsString, Node, NodeKind};

    let NodeKind::Object(project) = root.kind() else {
        write_canonical(root, sink);
        return;
    };
    let realized = project
        .get(b"compId".as_slice())
        .and_then(|n| match n.kind() {
            NodeKind::String(s) if !s.as_bytes().is_empty() => Some(s),
            _ => None,
        })
        .and_then(|id| {
            let NodeKind::Object(comps) = project.get(b"comps".as_slice())?.kind() else {
                return None;
            };
            let NodeKind::Object(comp) = comps.get(id.as_bytes())?.kind() else {
                return None;
            };
            Some(comp)
        });
    let active_layers: Option<&Node> = realized
        .and_then(|comp| comp.get(b"layers".as_slice()))
        .or_else(|| project.get(b"layers".as_slice()));
    let mut out: Vec<(JsString, &Node)> = Vec::with_capacity(project.len() + 12);
    for (k, v) in project.iter() {
        if matches!(k.as_bytes(), b"layers" | b"comps") {
            continue;
        }
        out.push((k.clone(), v));
    }
    if let Some(comp) = realized {
        for (k, v) in comp.iter() {
            let target = match k.as_str() {
                Some("name") => "compName",
                Some("layers") => continue,
                Some(f) if canonical::COMPOSITION_FIELDS.contains(&f) => f,
                _ => continue,
            };
            let target = JsString::from(target);
            out.retain(|(existing, _)| *existing != target);
            out.push((target, v));
        }
    }
    out.sort_by(|a, b| a.0.cmp_utf16(&b.0));
    sink.push_str("{\"__pmLazyComps\":true,\"__pmLazyLayers\":true,\"comps\":{},\"layers\":[");
    if let Some(layers) = active_layers
        && let NodeKind::Array(items) = layers.kind()
    {
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                sink.push(',');
            }
            write_skeleton_layer(item, sink);
        }
    }
    sink.push(']');
    for (k, node) in out.iter() {
        sink.push(',');
        push_quoted(k, sink);
        sink.push(':');
        write_canonical(*node, sink);
    }
    sink.push('}');
}

/// Extracts text-layer font faces directly from the Rust model tree so
/// `bootstrap.js::projectFonts()` does not hydrate `PM.proj.layers` at startup.
fn collect_font_faces(root: &pm_model::Node) -> Vec<Value> {
    use pm_model::NodeKind;
    let mut faces = Vec::new();
    let mut scan_layers = |layers: &pm_model::Node| {
        let NodeKind::Array(items) = layers.kind() else {
            return;
        };
        for item in items.iter() {
            let NodeKind::Object(layer) = item.kind() else {
                continue;
            };
            let is_text = layer
                .get(b"type".as_slice())
                .and_then(|n| match n.kind() {
                    NodeKind::String(s) => s.as_str(),
                    _ => None,
                })
                == Some("text");
            if !is_text {
                continue;
            }
            let Some(NodeKind::Object(d)) = layer.get(b"d".as_slice()).map(|n| n.kind()) else {
                continue;
            };
            fn unwrap_v(n: &pm_model::Node) -> &pm_model::Node {
                if let pm_model::NodeKind::Object(obj) = n.kind()
                    && let Some(v) = obj.get(b"v".as_slice())
                {
                    return v;
                }
                n
            }
            let family = d
                .get(b"font".as_slice())
                .map(unwrap_v)
                .and_then(|n| match n.kind() {
                    NodeKind::String(s) => s.as_str(),
                    _ => None,
                })
                .map(str::trim)
                .unwrap_or("");
            if family.is_empty() {
                continue;
            }
            let weight = d
                .get(b"weight".as_slice())
                .map(unwrap_v)
                .and_then(|n| match n.kind() {
                    NodeKind::Number(v) if v.is_finite() && *v > 0.0 => Some(*v as u32),
                    NodeKind::String(s) => s.as_str().and_then(|t| t.parse::<u32>().ok()),
                    _ => None,
                })
                .unwrap_or(500);
            let italic = d
                .get(b"italic".as_slice())
                .map(unwrap_v)
                .map(|n| match n.kind() {
                    NodeKind::Bool(b) => *b,
                    NodeKind::Number(v) => *v != 0.0,
                    _ => false,
                })
                .unwrap_or(false);
            faces.push(json!({"family": family, "weight": weight, "italic": italic}));
        }
    };
    if let NodeKind::Object(project) = root.kind() {
        if let Some(layers) = project.get(b"layers".as_slice()) {
            scan_layers(layers);
        }
        if let Some(NodeKind::Object(comps)) = project.get(b"comps".as_slice()).map(|n| n.kind()) {
            for (_, comp) in comps.iter() {
                if let NodeKind::Object(c) = comp.kind()
                    && let Some(layers) = c.get(b"layers".as_slice())
                {
                    scan_layers(layers);
                }
            }
        }
    }
    faces
}
fn selection_wire(selection: &pm_kernel::Selection) -> Value {
    json!({"layers":selection.layers(),"keys":selection.keys(),"chan":selection.channel()})
}

/// Stored-tree operations as seen through the realized open composition.
/// `None`: this change moves the realized root, so the caller sends it whole.
fn realize_op(op: &Op, open: Option<&str>) -> Option<Value> {
    let map = |path: &[PathPart]| -> Option<Vec<PathPart>> {
        match path {
            [] => None,
            [PathPart::Key(root), rest @ ..] if root == "comps" => match rest {
                [] => None,
                [PathPart::Key(id), inner @ ..] if open.is_some_and(|o| id == o) => match inner {
                    [PathPart::Key(field), tail @ ..] => {
                        let key = if field == "name" {
                            "compName"
                        } else if field == "id" {
                            return None;
                        } else {
                            field
                                .as_str()
                                .filter(|f| canonical::COMP_FIELDS.contains(f))?
                        };
                        let mut out = vec![PathPart::from(key)];
                        out.extend_from_slice(tail);
                        Some(out)
                    }
                    _ => None,
                },
                _ => Some(path.to_vec()),
            },
            [PathPart::Key(root), ..] if root == "compId" => None,
            _ => Some(path.to_vec()),
        }
    };
    let mut op = op.clone();
    match &mut op {
        Op::Leaf(patch) => patch.path = map(&patch.path)?,
        Op::Order { path, .. } | Op::Insert { path, .. } | Op::Delete { path, .. } => {
            *path = map(path)?
        }
    }
    Some(wire(&op.to_value()))
}

/// What the realm last saw.
struct Sent {
    /// The publication itself: the realm's captures draw it (see
    /// [`KernelAdapter::capture_publication`]).
    published: Arc<Published>,
    document_id: u64,
    revision: u64,
    open: Option<String>,
    selection: Value,
    workspace: pm_model::Value,
    lazy: bool,
}

/// The setting that keeps on or off for extensions outside the Library.
pub(crate) const STATE: &str = "ext._state";
/// A realm's `ext.<id>` keys that are kept under another name, by id.
pub type StorageNames = Arc<Mutex<BTreeMap<String, String>>>;
/// `ext.*` settings as a realm's storage object: durable, and already the
/// keys the shipped app wrote. Each id in `names` reads its own; what is
/// kept for an extension this realm doesn't load isn't there.
pub fn storage_of(kernel: &KernelHandle, names: &BTreeMap<String, String>) -> Value {
    let state = kernel.state();
    let mut values = serde_json::Map::new();
    for (key, value) in state.settings.iter() {
        let Some(name) = key.strip_prefix("ext.").filter(|_| key != STATE) else {
            continue;
        };
        let id = match name.split_once("_ext_") {
            Some((id, _)) if names.get(id).is_some_and(|kept| kept == name) => id,
            // No extension's id has a `_`.
            Some((id, _)) if crate::manifest::extension_id(id) => continue,
            _ if names.contains_key(name) => continue,
            _ => name,
        };
        values.insert(format!("ext.{id}"), wire(value));
    }
    Value::Object(values)
}
pub struct KernelAdapter {
    kernel: KernelHandle,
    project: String,
    realm: String,
    caller: Caller,
    generation: u32,
    sent: Option<Sent>,
    /// The first publication as JSON text, built before the realm asks for it
    /// so that its cost is not JavaScript time.
    staged: Option<String>,
    handles: BTreeMap<String, u64>,
    pins: BTreeSet<String>,
    replies: BTreeMap<u64, (Value, Value)>,
    mirror: Option<(u64, QueryMirror)>,
    /// An export's realm: this publication for good (see [`Self::frozen`]).
    frozen: Option<Arc<Published>>,
    /// An export's realm: its extensions' storage as the export started.
    pinned_storage: Option<Value>,
    names: StorageNames,
    /// The running call answers a change the realm was told of
    /// ([`Request::follows`]).
    follows: bool,
}
/// Whether Undo and Redo alone took the project from `sent` to `p`.
fn navigated(p: &Published, sent: &Sent) -> bool {
    let mut changes = p
        .changes
        .iter()
        .filter(|c| c.doc_id == p.snapshot.doc_id && c.revision > sent.revision)
        .peekable();
    sent.document_id == p.snapshot.doc_id
        && changes.peek().is_some_and(|c| c.base_revision == sent.revision)
        && changes.all(|c| matches!(c.cause, ChangeCause::Undo { .. } | ChangeCause::Redo { .. }))
}
/// What an export's extensions are told when they try to change the project.
const FROZEN: &str = "An export's extensions cannot change the project or its history";
impl KernelAdapter {
    /// `writer` is the kernel identity of this realm's run: a rebuilt realm is a
    /// new generation, so its transaction ids can never meet an old one's. The
    /// realm itself always speaks as generation 1 of its own short life.
    pub fn new(kernel: KernelHandle, project: &str, realm: &str, writer: Writer) -> Self {
        Self {
            kernel,
            project: project.into(),
            realm: realm.into(),
            caller: Caller::realm(writer.realm, writer.generation, Origin::Extension),
            generation: 1,
            sent: None,
            staged: None,
            handles: BTreeMap::new(),
            pins: BTreeSet::new(),
            replies: BTreeMap::new(),
            mirror: None,
            frozen: None,
            pinned_storage: None,
            names: StorageNames::default(),
            follows: false,
        }
    }
    pub fn with_storage_names(mut self, names: StorageNames) -> Self {
        self.names = names;
        self
    }
    /// An export's realm (`export.rs`): it reads `published`, the project the
    /// export froze, whatever the window does meanwhile. Nothing reaches the
    /// kernel: direct writes and selection are acknowledged into the realm's
    /// own mirror only, storage writes are dropped, and history, edits and
    /// workspace changes are refused.
    pub fn frozen(
        kernel: KernelHandle,
        published: Arc<Published>,
        storage: Value,
        realm: &str,
    ) -> Self {
        let writer = Writer {
            realm: u32::MAX,
            generation: 1,
        };
        let mut adapter = Self::new(kernel, &published.project, realm, writer);
        adapter.frozen = Some(published);
        adapter.pinned_storage = Some(storage);
        adapter
    }
    /// An export's realm.
    pub fn is_frozen(&self) -> bool {
        self.frozen.is_some()
    }
    /// The project this realm holds: an export realm's frozen publication, a
    /// window realm's last one received. Its captures draw this, so the
    /// override answers they ask of the waiting realm are at its own revision
    /// even when the kernel has moved on (`None`: nothing received yet).
    pub fn capture_publication(&self) -> Option<Arc<Published>> {
        self.frozen
            .clone()
            .or_else(|| self.sent.as_ref().map(|s| s.published.clone()))
    }
    fn published(&self) -> Result<Arc<Published>> {
        if let Some(frozen) = &self.frozen {
            return Ok(frozen.clone());
        }
        self.kernel
            .published(&self.project)
            .ok_or_else(|| Error::Host("project closed".into()))
    }
    fn facts(p: &Published) -> Value {
        json!({"historyBusy":p.entry.is_some(),"canUndo":p.history.can_undo,"canRedo":p.history.can_redo,
            "editLive":p.entry.as_ref().is_some_and(|e|e.source_edit_live),"label":p.history.undo_label})
    }
    /// The whole first publication. Later ones go through `publication`.
    /// `ext.*` settings as the realm's storage object: durable, and already the
    /// keys the shipped app wrote.
    pub fn storage(&self) -> Value {
        match &self.pinned_storage {
            Some(storage) => storage.clone(),
            None => storage_of(&self.kernel, &self.names.lock().unwrap()),
        }
    }
    /// The app's own effect and transition definitions (the kernel's seeded
    /// registrations), by id: what v1's built-in extensions registered, so
    /// the shipped app's `PM.FX` and `PM.TRANSITIONS` held them.
    pub fn builtin_definitions(&self) -> Value {
        let state = self.kernel.state();
        let native = Caller::native().writer;
        let of = |registry: &str| -> Value {
            let entries = state.registries.get(registry).into_iter().flatten();
            Value::Object(
                entries
                    .filter(|entry| entry.owner == native)
                    .map(|entry| (entry.id.clone(), wire(&entry.definition)))
                    .collect(),
            )
        };
        json!({"effects": of("effects"), "transitions": of("transitions")})
    }
    pub fn store(&self, key: &str, value: &Value) -> Result<()> {
        if self.frozen.is_some() {
            return Ok(());
        }
        let value = pm_model::json::parse(&value.to_string())
            .map_err(|_| Error::Invalid("storage value"))?;
        let kept = key
            .strip_prefix("ext.")
            .and_then(|id| self.names.lock().unwrap().get(id).cloned());
        self.kernel
            .state_transaction(StateTransaction {
                expected_revision: None,
                ops: vec![StateOp::Setting {
                    key: kept.map_or_else(|| key.to_owned(), |name| format!("ext.{name}")),
                    value: Some(value),
                }],
            })
            .wait()
            .ok_or(Error::Closed)?
            .map(|_| ())
            .map_err(|error| Error::Host(error.to_string()))
    }
    pub fn snapshot(&mut self) -> Result<Value> {
        let p = self.published()?;
        let document = realized(&p);
        let selection = selection_wire(&p.selection);
        let publication = json!({"revision":p.revision(),"document":wire(&document),
            "selection":selection,"workspace":workspace(&p.workspace),"facts":Self::facts(&p)});
        self.sent = Some(Sent {
            published: p.clone(),
            document_id: p.snapshot.doc_id,
            revision: p.revision(),
            open: p.snapshot.open_comp(),
            selection,
            workspace: p.workspace.clone(),
            lazy: false,
        });
        Ok(publication)
    }
    fn document_delta(&self, p: &Published, sent: &Sent) -> Option<Vec<Value>> {
        let open = p.snapshot.open_comp();
        if sent.document_id != p.snapshot.doc_id || sent.open != open {
            return None;
        }
        let mut revision = sent.revision;
        let mut out = vec![];
        for change in p.changes.iter().filter(|c| c.revision > sent.revision) {
            if change.base_revision != revision || change.doc_id != p.snapshot.doc_id {
                return None;
            }
            revision = change.revision;
            for op in change.ops.iter() {
                out.push(realize_op(op, open.as_deref())?);
            }
        }
        (revision == p.revision()).then_some(out)
    }
    /// Whether the realm gets a skeleton of the document and asks for `layers`
    /// and `comps` only when an extension touches them: an interactive project
    /// past [`SKELETON_LAYERS`].
    fn sends_skeleton(&self, p: &Published) -> bool {
        self.frozen.is_none()
            && p.snapshot
                .root()
                .is_some_and(|root| total_layer_count(root) > SKELETON_LAYERS)
    }
    /// Builds the first publication now; the realm's first `publication` takes it.
    /// The document goes straight from the model to text: a pro project is
    /// hundreds of megabytes of JSON, and a parsed copy of it on the way
    /// costs gigabytes the allocator keeps.
    pub fn stage(&mut self) -> Result<()> {
        // Started while the project still opens (the realm and its bundle
        // are made meanwhile, PM-384): its first publication is waited for
        // here, a little at a time; a window whose open fails drops the host.
        let deadline = std::time::Instant::now() + OPEN_WAIT;
        while self.frozen.is_none()
            && self.kernel.published(&self.project).is_none()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let p = self.published()?;
        let selection = selection_wire(&p.selection);
        let rest = json!({"revision":p.revision(),"selection":selection,
            "workspace":workspace(&p.workspace),"facts":Self::facts(&p)})
        .to_string();
        // Stream realized JSON straight from the shared revisioned tree instead
        // of materializing a full pm_model::Value copy (~200 MB on large projects)
        // plus a second intermediate document String (~36 MB).
        let lazy = self.sends_skeleton(&p);
        let mut text = String::with_capacity(rest.len() + 64);
        text.push_str("{\"document\":");
        if let Some(root) = p.snapshot.root() {
            if lazy {
                write_realized_node_lightweight(root, &mut text);
            } else {
                write_realized_node(root, &mut text);
            }
        } else {
            text.push_str("null");
        }
        text.push(',');
        text.push_str(&rest[1..]);
        self.sent = Some(Sent {
            published: p.clone(),
            document_id: p.snapshot.doc_id,
            revision: p.revision(),
            open: p.snapshot.open_comp(),
            selection,
            workspace: p.workspace.clone(),
            lazy,
        });
        self.staged = Some(text);
        Ok(())
    }
    /// Streams the stored non-open `comps` map JSON on demand when a compat
    /// extension accesses `PM.proj.comps` on a lazy realm.
    pub fn hydrate_comps_text(&self) -> Result<String> {
        use pm_model::NodeKind;
        use pm_model::json::write::{push_quoted, write_canonical};
        let p = self.published()?;
        let Some(root) = p.snapshot.root() else {
            return Ok("{}".into());
        };
        let NodeKind::Object(project) = root.kind() else {
            return Ok("{}".into());
        };
        let open_id = project
            .get(b"compId".as_slice())
            .and_then(|n| match n.kind() {
                NodeKind::String(s) if !s.as_bytes().is_empty() => Some(s),
                _ => None,
            });
        let Some(NodeKind::Object(comps)) = project.get(b"comps".as_slice()).map(|n| n.kind())
        else {
            return Ok("{}".into());
        };
        let mut entries: Vec<(&pm_model::JsString, &pm_model::Node)> = comps
            .iter()
            .filter(|(cid, _)| open_id.is_none_or(|o| *cid != o))
            .collect();
        entries.sort_by(|a, b| a.0.cmp_utf16(b.0));
        let mut text = String::with_capacity(256);
        text.push('{');
        for (j, (cid, c)) in entries.iter().enumerate() {
            if j > 0 {
                text.push(',');
            }
            push_quoted(cid, &mut text);
            text.push(':');
            write_canonical(*c, &mut text);
        }
        text.push('}');
        Ok(text)
    }
    /// Streams a single layer's full JSON on demand when a compat extension
    /// reads a non-header field (`p`, `d`, `fx`, `masks`, etc.) of that layer.
    pub fn hydrate_layer_text(&self, id: &str) -> Result<String> {
        use pm_model::NodeKind;
        use pm_model::json::write::write_canonical;
        let p = self.published()?;
        let Some(root) = p.snapshot.root() else {
            return Ok("null".into());
        };
        let open = p.snapshot.open_comp();
        let comp = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
        let Some(NodeKind::Array(layers)) = comp.get("layers").map(|n| n.kind()) else {
            return Ok("null".into());
        };
        for layer in layers.iter() {
            if let NodeKind::Object(map) = layer.kind()
                && let Some(NodeKind::String(lid)) = map.get(b"id".as_slice()).map(|n| n.kind())
                && lid.as_str() == Some(id)
            {
                let mut text = String::with_capacity(1024);
                write_canonical(layer, &mut text);
                return Ok(text);
            }
        }
        Ok("null".into())
    }
    /// Returns text-layer font faces directly from the Rust model without
    /// hydrating the compat V8 document mirror.
    pub fn project_font_faces(&self) -> Result<Value> {
        let p = self.published()?;
        let Some(root) = p.snapshot.root() else {
            return Ok(Value::Array(Vec::new()));
        };
        Ok(Value::Array(collect_font_faces(root)))
    }
    /// The document and revision the realm was last sent.
    pub fn sent_revision(&self) -> Option<(u64, u64)> {
        self.sent.as_ref().map(|s| (s.document_id, s.revision))
    }
    pub fn take_staged(&mut self) -> Option<String> {
        self.staged.take()
    }
    /// Facts always; document, selection and workspace only when they moved.
    pub fn publication(&mut self) -> Result<Value> {
        let p = self.published()?;
        let Some(sent) = self.sent.take() else {
            return self.snapshot();
        };
        let mut out = json!({"revision":p.revision(),"facts":Self::facts(&p)});
        let mut events = vec![];
        let selection = selection_wire(&p.selection);
        let moved = sent.revision != p.revision() || sent.document_id != p.snapshot.doc_id;
        let mut still_lazy = sent.lazy;
        if moved {
            match self.document_delta(&p, &sent) {
                Some(delta) => out["ops"] = json!(delta),
                None => {
                    if self.sends_skeleton(&p) {
                        let mut text = String::with_capacity(4096);
                        if let Some(root) = p.snapshot.root() {
                            write_realized_node_lightweight(root, &mut text);
                        } else {
                            text.push_str("null");
                        }
                        out["document"] = serde_json::from_str(&text).unwrap_or(Value::Null);
                        still_lazy = true;
                    } else {
                        still_lazy = false;
                        out["document"] = wire(&realized(&p));
                    }
                }
            }
            let kind = if navigated(&p, &sent) { "history" } else { "values" };
            events.push(json!({"name":"project:changed","value":{"kind":kind}}));
        }
        if selection != sent.selection {
            out["selection"] = selection.clone();
            events.push(json!({"name":"sel"}));
        }
        if p.workspace != sent.workspace {
            out["workspace"] = wire(&p.workspace);
            events.push(json!({"name":"workspace:changed"}));
        }
        if !events.is_empty() {
            out["events"] = json!(events);
        }
        self.sent = Some(Sent {
            published: p.clone(),
            document_id: p.snapshot.doc_id,
            revision: p.revision(),
            open: p.snapshot.open_comp(),
            selection,
            workspace: p.workspace.clone(),
            lazy: still_lazy,
        });
        Ok(out)
    }
    pub fn pin(&mut self, handle: &str, pin: bool) {
        if pin {
            self.pins.insert(handle.into());
        } else {
            self.pins.remove(handle);
        }
    }
    /// Revision and timing facts for a transport without a document copy.
    /// The published document and the composition the viewer renders.
    pub fn document(&self) -> Result<(Arc<pm_model::Document>, String)> {
        let p = self.published()?;
        Ok((p.snapshot.document.clone(), p.snapshot.render_comp()))
    }
    /// The open composition's width and height.
    pub fn size(&self) -> Result<(f64, f64)> {
        let p = self.published()?;
        let root = p.snapshot.root().ok_or(Error::Invalid("no open project"))?;
        let open = p.snapshot.open_comp();
        let comp = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
        let number = |key: &str, default: f64| {
            comp.get(key)
                .and_then(|n| n.to_value().as_f64())
                .unwrap_or(default)
        };
        Ok((number("w", 1920.), number("h", 1080.)))
    }
    pub fn timebase(&self) -> Result<crate::transport::TimeBase> {
        let p = self.published()?;
        Ok(crate::transport::TimeBase::of(&p))
    }
    fn execute(&mut self, txid: u64, call: Call) -> Result<Value> {
        if self.frozen.is_some() {
            return Err(Error::Host(FROZEN.into()));
        }
        let request = Request::new(self.caller, call)
            .with_txid(txid)
            .following(self.follows);
        let ack = self
            .kernel
            .call_blocking(&self.project, request)
            .map_err(|e| Error::Host(e.to_string()))?;
        self.reply(ack)
    }
    /// This realm is gone: its open entry records whole, its later calls are
    /// refused and its external entries become undo barriers.
    pub fn seal(&self) {
        if self.frozen.is_some() {
            return;
        }
        let request = Request::new(self.caller, Call::RealmFailed);
        let _ = self.kernel.call_blocking(&self.project, request);
    }
    fn reply(&mut self, ack: Ack) -> Result<Value> {
        let mut result = match ack.reply {
            Reply::Unit | Reply::Applied { .. } => json!({}),
            Reply::Selection(selection) => json!({"value":selection_wire(&selection)}),
            Reply::Bool(value) => json!({"value":value}),
            Reply::Mutation(lease) => {
                json!({"value":{"ok":true,"message":"","data":{"lease":lease}}})
            }
            Reply::Before(value) => {
                json!({"value":value.map(|s|pm_model::json::to_canonical_string(&canonical::realize_project(s.document.to_value().unwrap_or(pm_model::Value::Null))))})
            }
            Reply::Entry(value) => json!({"value":value.map(|n|n.to_string())}),
            Reply::Edit(value) => {
                json!({"value":{"ok":value.ok,"message":value.message.unwrap_or_default()}})
            }
            Reply::Workspace(value) => json!({"value":wire(&value)}),
            Reply::Continuation(c) => self.continuation(&c)?,
            Reply::Throw(error) => json!({"error":{"code":"Rejected","message":error.to_string()}}),
            _ => return Err(Error::Invalid("unsupported kernel reply")),
        };
        result["publication"] = self.publication()?;
        Ok(result)
    }
    pub fn handle_name(&self, number: u64) -> Option<String> {
        self.handles
            .iter()
            .find(|(_, n)| **n == number)
            .map(|(h, _)| h.clone())
    }
    /// Reply form of an external closure the realm must run.
    pub fn continuation(&self, c: &pm_kernel::Continuation) -> Result<Value> {
        let handle = self
            .handle_name(c.handle)
            .ok_or(Error::Invalid("unknown external handle"))?;
        Ok(
            json!({"continuation":{"handle":handle,"phase":match c.direction {Direction::Undo=>"undo",Direction::Redo=>"redo"},"token":c.ticket.to_string()}}),
        )
    }
    pub fn call(&mut self, request: &Value, time: f64) -> Result<Value> {
        if request["realm"] != self.realm.as_str() || request["generation"] != self.generation {
            return Err(Error::Invalid("kernel realm identity"));
        }
        let txid = request["txid"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(Error::Invalid("transaction id"))?;
        if let Some((original, reply)) = self.replies.get(&txid) {
            if original != request {
                return Err(Error::Invalid(
                    "transaction id reused with different request",
                ));
            }
            return Ok(reply.clone());
        }
        self.follows = request["follows"] == true;
        let reply = match self.call_uncached(request, txid, time) {
            Ok(value) => value,
            Err(error) => {
                json!({"error":{"code":"Unavailable","message":error.to_string()},"publication":self.publication()?})
            }
        };
        // A lost acknowledgement retries only the newest requests.
        if self.replies.len() >= 256 {
            self.replies.pop_first();
        }
        self.replies.insert(txid, (request.clone(), reply.clone()));
        Ok(reply)
    }
    fn plan(
        &mut self,
        args: &Value,
        p: &Published,
        time: f64,
    ) -> Result<Option<Vec<pm_kernel::Command>>> {
        let values = if let Some(a) = args["commands"].as_array() {
            a.clone()
        } else {
            vec![args["commands"].clone()]
        };
        let document = wire(&realized(p));
        let state = self.kernel.state().for_project(&self.project);
        match pm_mcp::commands::plan_with_definitions(
            &document,
            p.selection.layers(),
            &values,
            time,
            Some(&state),
        ) {
            Ok(batch) => Ok(Some(batch.commands)),
            Err(error) => Err(Error::Host(error.message)),
        }
    }
    fn select(&mut self, selection: &Value) -> Result<Option<Value>> {
        let strings = |key: &str| -> Vec<String> {
            selection[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        for call in [
            SelectionCall::Layers {
                ids: strings("layers"),
                add: false,
            },
            SelectionCall::Keys(strings("keys")),
            SelectionCall::Channel(selection["chan"].as_str().map(str::to_owned)),
        ] {
            let ack = self
                .kernel
                .call_blocking(&self.project, Request::new(self.caller, call))
                .map_err(|e| Error::Host(e.to_string()))?;
            if let Reply::Throw(error) = ack.reply {
                return Ok(Some(
                    json!({"error":{"code":"Rejected","message":error.to_string()},"publication":self.publication()?}),
                ));
            }
        }
        Ok(None)
    }
    /// Raw `PM.proj` writes are expressed on the realized document.
    fn direct_ops(&self, args: &Value, p: &Published) -> Result<Vec<Op>> {
        let requested = ops(args)?;
        let open = p.snapshot.open_comp();
        let mapped: Option<Vec<Op>> = requested
            .iter()
            .map(|op| {
                let path = op.path();
                if path.is_empty()
                    || matches!(&path[0], PathPart::Key(k) if k == "comps" || k == "compId")
                {
                    return None;
                }
                let target = canonical::canonical_path(path, open.as_deref());
                let mut out = op.clone();
                match &mut out {
                    Op::Leaf(patch) => patch.path = target,
                    Op::Order { path, .. } | Op::Insert { path, .. } | Op::Delete { path, .. } => {
                        *path = target
                    }
                }
                Some(out)
            })
            .collect();
        if let Some(ops) = mapped {
            return Ok(ops);
        }
        // Root replacements and writes through `comps`: rebuild the stored form.
        let before = p
            .snapshot
            .document
            .to_value()
            .ok_or(Error::Invalid("empty document"))?;
        let mut after = Some(canonical::realize_project(before.clone()));
        pm_model::ops::apply_ops(&mut after, &requested)
            .map_err(|_| Error::Invalid("invalid stored-project operation"))?;
        let canonical = after.map(pm_kernel::model::to_canonical);
        Ok(pm_model::ops::diff_ops(Some(&before), canonical.as_ref()))
    }
    fn call_uncached(&mut self, request: &Value, txid: u64, time: f64) -> Result<Value> {
        let args = &request["args"];
        let method = request["method"]
            .as_str()
            .ok_or(Error::Invalid("kernel method"))?;
        let p = self.published()?;
        let read = match method {
            "history.busy" => Some(json!(p.entry.is_some())),
            "history.canUndo" => Some(json!(p.history.can_undo)),
            "history.canRedo" => Some(json!(p.history.can_redo)),
            "history.label" => Some(json!(p.history.undo_label)),
            "history.traceState" => Some(json!({"depth":p.entry.as_ref().map_or(0,|e|e.depth),
                "index":p.history.applied as i64-1,"pending":p.entry.as_ref().map(|e|json!({"label":e.label})),
                "entries":vec![json!({}); p.history.entries],"totalBytes":0})),
            "workspace.prepare" | "document.touch" => Some(Value::Null),
            "edit.admitMutation" => {
                let live = p.entry.as_ref().is_some_and(|e| e.source_edit_live);
                Some(
                    json!({"ok":!live,"message":if live {"A source edit is already active"} else {""}}),
                )
            }
            _ => None,
        };
        if let Some(value) = read {
            return Ok(json!({"value":value,"publication":self.publication()?}));
        }
        if self.frozen.is_some() {
            let publication = self.publication()?;
            return Ok(match method {
                "document.directWrite" | "selection.set" => json!({"publication":publication}),
                _ => {
                    json!({"error":{"code":"Rejected","message":FROZEN},"publication":publication})
                }
            });
        }
        let call: Call = match method {
            "document.directWrite" => Call::DirectWrite {
                ops: self.direct_ops(args, &p)?,
            },
            "history.begin" => HistoryCall::Begin { label: label(args) }.into(),
            "history.commit" => HistoryCall::Commit {
                label: args["label"].as_str().map(str::to_owned),
            }
            .into(),
            "history.cancel" => HistoryCall::Cancel.into(),
            "history.rollback" => HistoryCall::Rollback.into(),
            "history.selection" => {
                let side = |key: &str| {
                    let strings = |field: &str| {
                        args[key][field]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    };
                    pm_kernel::Selection::from_parts(
                        strings("layers"),
                        strings("keys"),
                        args[key]["chan"].as_str().map(str::to_owned),
                    )
                };
                HistoryCall::Selection {
                    before: side("before"),
                    after: side("after"),
                }
                .into()
            }
            "history.undo" => HistoryCall::Undo.into(),
            "history.redo" => HistoryCall::Redo.into(),
            "history.clear" => HistoryCall::Clear.into(),
            "history.undoIfTop" => HistoryCall::UndoIfTop {
                entry: args["id"]
                    .as_str()
                    .and_then(|n| n.parse().ok())
                    .ok_or(Error::Invalid("history entry"))?,
            }
            .into(),
            "history.external" => {
                let handle = args["handle"]
                    .as_str()
                    .ok_or(Error::Invalid("external handle"))?;
                if !self.pins.contains(handle) {
                    return Err(Error::Invalid("unpinned external handle"));
                }
                let next = self.handles.len() as u64 + 1;
                let handle = *self.handles.entry(handle.into()).or_insert(next);
                HistoryCall::External {
                    label: label(args),
                    handle,
                    bytes: args["bytes"].as_u64().unwrap_or(256) as usize,
                    cleanup: args["cleanup"] == true,
                }
                .into()
            }
            "history.externalDone" => Call::ExternalDone {
                ticket: args["token"]
                    .as_str()
                    .and_then(|n| n.parse().ok())
                    .ok_or(Error::Invalid("external ticket"))?,
                ok: args["failed"] != true,
                message: args["message"].as_str().map(str::to_owned),
            },
            "edit.begin" => EditCall::Begin { label: label(args) }.into(),
            "edit.commit" => EditCall::Commit {
                label: args["label"].as_str().map(str::to_owned),
            }
            .into(),
            "edit.cancel" => EditCall::Cancel.into(),
            // The kernel's lease is the edit's own rollback boundary: an
            // edit inside another finishes or aborts only what it wrote.
            "edit.mutateBegin" => EditCall::MutateBegin { label: label(args) }.into(),
            "edit.mutateFinish" => EditCall::MutateFinish {
                lease: lease(args)?,
                ops: self.direct_ops(args, &p)?,
                label: args["label"].as_str().map(str::to_owned),
            }
            .into(),
            "edit.mutateAbort" => EditCall::MutateAbort {
                lease: lease(args)?,
            }
            .into(),
            // v1–3's `scene3d.edit`: the Studio command MCP's edit_3d runs, as
            // one undoable edit; `data.result` names the layer it made or changed.
            "scene3d.edit" => {
                let selection = p.selection.layers().to_vec();
                let before = wire(&realized(&p));
                let batch = match pm_mcp::scene3d::batch(
                    &p.snapshot,
                    &args["args"],
                    &selection,
                    time,
                    &pm_scene3d::geometry::NoAssets,
                ) {
                    Ok(batch) => batch,
                    Err(error) => {
                        return Ok(
                            json!({"value":{"ok":false,"message":error.message},"publication":self.publication()?}),
                        );
                    }
                };
                let label = args["meta"]["label"].as_str().unwrap_or("Edit 3D layers");
                let mut reply = self.execute(
                    txid,
                    EditCall::Apply {
                        body: WriteBody::Commands(batch.commands),
                        base_revision: None,
                        label: Some(label.to_owned()),
                    }
                    .into(),
                )?;
                if reply["value"]["ok"] == true {
                    let after = wire(&realized(&*self.published()?));
                    let id = pm_mcp::scene3d::result_id(&before, &after, &args["args"], &selection);
                    let layer = id
                        .clone()
                        .or_else(|| args["args"]["target"].as_str().map(str::to_owned))
                        .or_else(|| selection.first().cloned());
                    reply["value"]["data"] = json!({"result":{"id":id,"layerId":layer}});
                }
                return Ok(reply);
            }
            "edit.apply" | "edit.dispatch" => {
                let commands = match self.plan(args, &p, time) {
                    Ok(commands) => commands.unwrap_or_default(),
                    Err(Error::Host(message)) => {
                        return Ok(
                            json!({"value":{"ok":false,"message":message},"publication":self.publication()?}),
                        );
                    }
                    Err(error) => return Err(error),
                };
                let body = WriteBody::Commands(commands);
                if method == "edit.apply" {
                    EditCall::Apply {
                        body,
                        base_revision: args["meta"]["baseRevision"].as_u64(),
                        label: args["meta"]["label"].as_str().map(str::to_owned),
                    }
                    .into()
                } else {
                    EditCall::Dispatch { body }.into()
                }
            }
            "workspace.mutate" | "workspace.replace" => WorkspaceCall::Mutate {
                next: model(&args["next"]),
                threw: None,
            }
            .into(),
            "selection.set" => {
                return Ok(match self.select(&args["selection"])? {
                    Some(rejected) => rejected,
                    None => json!({"publication":self.publication()?}),
                });
            }
            "realm.failed" => Call::RealmFailed,
            _ => return Err(Error::Host(format!("kernel method not attached: {method}"))),
        };
        self.execute(txid, call)
    }
    /// Geometry answers from a query mirror at the published revision.
    pub fn query(&mut self, input: &Value) -> Result<Value> {
        let p = self.published()?;
        let mirror = match &mut self.mirror {
            Some(mirror) if mirror.0 == p.snapshot.doc_id => {
                mirror.1.sync(&p);
                &mut mirror.1
            }
            slot => &mut slot.insert((p.snapshot.doc_id, QueryMirror::new(&p))).1,
        };
        let args = &input["args"];
        let time = args["time"].as_f64().unwrap_or(0.);
        let open = p.snapshot.open_comp();
        match input["method"].as_str() {
            Some("engine.bounds") => {
                let layer = args["layer"].as_str().ok_or(Error::Invalid("layer id"))?;
                let bounds = mirror.queries().bounds(open.as_deref(), layer, time);
                Ok(bounds.ok().flatten().map_or(Value::Null, |b| {
                    json!({"x0":b.x0,"y0":b.y0,"x1":b.x1,"y1":b.y1,"w":b.w,"h":b.h,"ax":b.ax,"ay":b.ay})
                }))
            }
            Some("engine.pick") => {
                let hit = mirror.queries().pick(
                    open.as_deref(),
                    args["x"].as_f64().ok_or(Error::Invalid("pick x"))?,
                    args["y"].as_f64().ok_or(Error::Invalid("pick y"))?,
                    time,
                    &pm_kernel::queries::PickOptions {
                        include_locked: args["includeLocked"] == true,
                        focus_group: None,
                    },
                );
                Ok(hit.map_or(Value::Null, |hit| json!(hit.layer_id)))
            }
            // `scene3d.describe`: the open composition's evaluated scene, as
            // MCP's 3D inspection builds it.
            Some("scene3d.describe") => {
                let document = wire(&realized(&p));
                let mut ev = pm_mcp::inspection::Evaluation::new(&document);
                pm_mcp::scene3d::evaluated_scene(&document, time, &mut ev)
                    .map_err(|e| Error::Host(e.message))
            }
            // The inspector's `@param` annotations, as the kernel parses them.
            Some("shader.parameters") => {
                let code = model(&args["code"]).to_js_string();
                Ok(wire(&pm_model::Value::Array(
                    pm_kernel::commands::shader::parameters(&code),
                )))
            }
            method => Err(Error::Host(format!(
                "{} is not attached",
                method.unwrap_or("query")
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, OpenSource};
    fn request(txid: u64, method: &str, args: Value) -> Value {
        json!({"realm":"compat","generation":1,"txid":txid,"method":method,"args":args})
    }
    fn adapter() -> (KernelActor, KernelAdapter) {
        let actor = KernelActor::spawn(KernelConfig::default());
        let initial = crate::initial();
        let handle = actor.handle();
        handle
            .open("compat", OpenSource::Untitled(model(&initial["document"])))
            .wait()
            .unwrap()
            .unwrap();
        let mut adapter = KernelAdapter::new(
            handle,
            "compat",
            "compat",
            Writer {
                realm: 2,
                generation: 1,
            },
        );
        adapter.snapshot().unwrap();
        (actor, adapter)
    }
    #[test]
    fn the_staged_first_publication_is_the_snapshot_as_text() {
        let (actor, mut adapter) = adapter();
        let snapshot = adapter.snapshot().unwrap();
        adapter.sent = None;
        adapter.stage().unwrap();
        let staged: Value = serde_json::from_str(&adapter.take_staged().unwrap()).unwrap();
        assert_eq!(staged, snapshot);
        assert!(adapter.sent.is_some(), "later publications are deltas");
        drop(actor);
    }
    #[test]
    fn reads_send_no_document_and_writes_send_only_their_operations() {
        let (actor, mut adapter) = adapter();
        let read = adapter
            .call(&request(1, "history.busy", json!({})), 0.)
            .unwrap();
        assert_eq!(read["value"], false);
        assert!(read["publication"].get("document").is_none());
        assert!(read["publication"].get("ops").is_none());
        adapter
            .call(
                &request(2, "history.begin", json!({"label":"Synthetic"})),
                0.,
            )
            .unwrap();
        let write = request(
            3,
            "document.directWrite",
            json!({"ops":[{"path":["work"],"exists":true,"value":[0,1]}]}),
        );
        let reply = adapter.call(&write, 0.).unwrap();
        assert!(reply["publication"].get("document").is_none());
        assert_eq!(
            reply["publication"]["ops"][0]["path"],
            json!(["work"]),
            "stored comps path maps back to the realized field"
        );
        assert_eq!(adapter.call(&write, 0.).unwrap(), reply);
        let mut changed = write.clone();
        changed["args"]["ops"] = json!([]);
        assert!(adapter.call(&changed, 0.).is_err());
        adapter
            .call(&request(4, "history.commit", json!({})), 0.)
            .unwrap();
        let undo = adapter
            .call(&request(5, "history.undo", json!({})), 0.)
            .unwrap();
        assert_eq!(undo["value"], true);
        assert_eq!(undo["publication"]["ops"][0]["path"], json!(["work"]));
        drop(adapter);
        actor.shutdown();
    }
    #[test]
    fn a_mutation_commits_its_entry_and_a_failed_one_rolls_back() {
        let (actor, mut adapter) = adapter();
        let begin = |txid| request(txid, "edit.mutateBegin", json!({"label":"Synthetic"}));
        let lease = adapter.call(&begin(1), 0.).unwrap()["value"]["data"]["lease"].clone();
        assert!(lease.is_u64(), "the edit's lease: {lease}");
        let edit = json!({"lease":lease,"ops":[{"path":["work"],"exists":true,"value":[0,1]}],"label":"Synthetic"});
        let finish = request(2, "edit.mutateFinish", edit);
        let reply = adapter.call(&finish, 0.).unwrap();
        assert_eq!(reply["value"]["ok"], true);
        // The retry is the stored reply, not a second commit.
        assert_eq!(adapter.call(&finish, 0.).unwrap()["value"]["ok"], true);
        let busy = |adapter: &mut KernelAdapter, txid| {
            adapter
                .call(&request(txid, "history.busy", json!({})), 0.)
                .unwrap()["value"]
                .clone()
        };
        assert_eq!(busy(&mut adapter, 3), false, "the entry closed");
        let undo = adapter
            .call(&request(4, "history.undo", json!({})), 0.)
            .unwrap();
        assert_eq!(undo["value"], true);
        let lease = adapter.call(&begin(5), 0.).unwrap()["value"]["data"]["lease"].clone();
        let bad = json!({"lease":lease,"ops":[{"path":["layers",0,"from"],"exists":true,"value":1}]});
        let reply = adapter
            .call(&request(6, "edit.mutateFinish", bad.clone()), 0.)
            .unwrap();
        assert_eq!(reply["value"]["ok"], false);
        assert_eq!(busy(&mut adapter, 7), false, "the failed entry rolled back");
        // The lease is spent: finishing it again changes nothing and says so.
        let again = adapter
            .call(&request(8, "edit.mutateFinish", bad), 0.)
            .unwrap();
        assert_eq!(again["value"]["ok"], false);
        drop(adapter);
        actor.shutdown();
    }
    #[test]
    fn native_selection_guard_is_never_acknowledged_as_success() {
        let (actor, mut adapter) = adapter();
        let result = adapter
            .call(
                &request(
                    1,
                    "selection.set",
                    json!({"selection":{"layers":["synthetic-missing"],"keys":[],"chan":null}}),
                ),
                0.,
            )
            .unwrap();
        assert_eq!(result["error"]["code"], "Rejected");
        assert!(result["publication"].get("selection").is_none());
        drop(adapter);
        actor.shutdown();
    }
}
