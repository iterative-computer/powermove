use crate::{Error, text};
use pm_kernel::{Published, Snapshot};
use pm_model::{Document, Node, NodeKind, Value};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemId {
    Asset(String),
    Folder(String),
    Composition(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub project: String,
    pub document: u64,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub folder: Option<String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub duration: Option<f64>,
    pub bytes: Option<f64>,
    pub format: Option<String>,
    pub source_path: Option<String>,
    pub triangles: Option<f64>,
    pub vertices: Option<f64>,
    pub references: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderLink {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FolderSync { Synced, Syncing, NotFound }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub items: usize,
    pub link: Option<FolderLink>,
    pub sync: Option<FolderSync>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Composition {
    pub id: String,
    pub name: String,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub duration: Option<f64>,
    pub fps: Option<f64>,
    pub open: bool,
    pub can_nest: bool,
    pub uses: usize,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub poster: Option<String>,
}

/// Decoding/restoration is observed, never inferred from persisted metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Availability {
    #[default]
    Unknown,
    Loading,
    Ready,
    Offline,
    Changed {
        source: String,
    },
    Failed(String),
    Cloud {
        provider: String,
        download: Download,
    },
}
impl Availability {
    pub(crate) fn can_reveal(&self) -> bool {
        !matches!(self, Self::Offline | Self::Cloud { .. })
    }

    /// The file can't be played from here: offline, changed, failed or still
    /// in the cloud (the Project panel's Missing, the status line's offline count).
    pub fn is_missing(&self) -> bool {
        matches!(
            self,
            Availability::Offline
                | Availability::Changed { .. }
                | Availability::Failed(_)
                | Availability::Cloud { .. }
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Download {
    Stored,
    Downloading,
    Failed(String),
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyStatus {
    #[default]
    Unknown,
    Absent,
    Queued,
    Generating {
        percent: u8,
    },
    Ready {
        version: String,
    },
    Failed(String),
    Stale,
}

/// Transcribe Speech on Import's work on a clip, while it lasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranscriptStatus {
    Waiting,
    Transcribing { percent: u8 },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RuntimeState {
    pub availability: Availability,
    pub proxy: ProxyStatus,
    /// Optimized media (Create Optimized Media).
    #[serde(default)]
    pub optimized: ProxyStatus,
    /// Always Play Original.
    #[serde(default)]
    pub play_original: bool,
    /// Opaque host key; it may resolve even when original media is offline.
    pub poster: Option<String>,
    #[serde(default)]
    pub progress: Option<DownloadProgress>,
    /// What a video's light is when it is HDR ("HLG", "HDR10",
    /// "Dolby Vision 8.4"), as the media worker read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<TranscriptStatus>,
    /// It plays from a shared project's small copy: the original isn't here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small: Option<SmallCopy>,
}

/// Where the original of footage is that plays from its small copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SmallCopy {
    /// It can be fetched.
    Here,
    Getting { percent: u8 },
    /// It can't be fetched, and why.
    Only(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub completed: u64,
    pub total: u64,
}

/// Host adapter must classify the original and proxy separately. No IO in state().
pub trait MediaRuntime {
    fn folder_state(&self, _stamp: &Stamp, _id: &str) -> Option<FolderSync> { None }
    fn state(&self, stamp: &Stamp, asset: &str) -> RuntimeState;
    fn composition_poster(&self, _stamp: &Stamp, _composition: &str) -> Option<String> {
        None
    }
}
#[derive(Default)]
pub struct UnknownRuntime;
impl MediaRuntime for UnknownRuntime {
    fn state(&self, _: &Stamp, _: &str) -> RuntimeState {
        RuntimeState::default()
    }
}

/// Worker-built immutable index. Paging never serializes the whole document or
/// traverses all layers; reference counts are accumulated once on construction.
#[derive(Clone, Debug)]
pub struct Catalog {
    pub stamp: Stamp,
    pub assets: BTreeMap<String, Asset>,
    pub folders: BTreeMap<String, Folder>,
    pub compositions: BTreeMap<String, Composition>,
    pub(crate) asset_order: Vec<String>,
    /// Shared immutable document tree (zero-copy `Arc` clone from snapshot).
    /// Avoids materializing a full `pm_model::Value` clone of large projects.
    pub(crate) document: Arc<Document>,
    children: HashMap<Option<String>, Vec<String>>,
    pub(crate) composition_order: Vec<String>,
}

impl Catalog {
    pub(crate) fn unused_assets(&self) -> impl Iterator<Item = &String> {
        let mut used = HashSet::new();
        if let Some(root) = self.document.root() {
            collect_node_composition_media_ids(root, &mut used);
        }
        self.asset_order
            .iter()
            .filter(move |id| !used.contains(id.as_str()))
    }

    pub(crate) fn search_folders(&self, folder: Option<&str>, descendants: bool) -> Vec<&String> {
        let mut found = vec![];
        let mut todo = vec![folder.map(str::to_owned)];
        while let Some(parent) = todo.pop() {
            for id in self.child_ids(parent.as_deref()) {
                found.push(id);
                if descendants {
                    todo.push(Some(id.clone()));
                }
            }
        }
        found
    }
    pub fn published(p: &Published) -> Result<Self, Error> {
        Self::new(p.project.clone(), p.snapshot.clone())
    }
    pub fn new(project: String, snapshot: Snapshot) -> Result<Self, Error> {
        Self::with_collation(project, snapshot, natural)
    }
    /// The macOS host supplies its locale-aware numeric/base comparator.
    /// `new` uses the deterministic Linux comparator, without inventing a sort UI.
    pub fn with_collation(
        project: String,
        snapshot: Snapshot,
        compare: impl Fn(&str, &str) -> Ordering,
    ) -> Result<Self, Error> {
        let root = snapshot.document.root().ok_or(Error::InvalidMedia)?;
        let stamp = Stamp {
            project,
            document: snapshot.doc_id,
            revision: snapshot.revision,
        };
        let mut folders = BTreeMap::new();
        for (id, f) in node_object(root, "assetFolders")
            .into_iter()
            .filter(|(_, f)| matches!(f.kind(), NodeKind::Object(_)))
        {
            folders.insert(
                id.to_owned(),
                Folder {
                    id: id.into(),
                    name: node_text(f, "name")
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Untitled Folder")
                        .into(),
                    parent: node_text(f, "parent").filter(|s| *s != id).map(str::to_owned),
                    items: 0,
                    link: f
                        .get("link")
                        .and_then(|v| node_text(v, "path"))
                        .map(|path| FolderLink { path: path.into() }),
                    sync: None,
                },
            );
        }
        let known: HashSet<_> = folders.keys().cloned().collect();
        for f in folders.values_mut() {
            if !f.parent.as_ref().is_some_and(|id| known.contains(id)) {
                f.parent = None;
            }
        }
        // Flatten damaged cycles and chains feeding them for navigation only;
        // the untouched source remains in the snapshot (N4).
        let mut cycles = HashSet::new();
        let mut resolved = HashSet::new();
        for id in folders.keys() {
            let mut chain = vec![];
            let mut seen = HashSet::new();
            let mut at = Some(id.as_str());
            while let Some(id) = at {
                if cycles.contains(id) || !seen.insert(id.to_owned()) {
                    cycles.extend(chain.iter().cloned());
                    break;
                }
                if resolved.contains(id) {
                    break;
                }
                chain.push(id.to_owned());
                at = folders[id].parent.as_deref();
            }
            resolved.extend(chain);
        }
        for id in cycles {
            folders.get_mut(&id).unwrap().parent = None;
        }
        let refs = node_reference_counts(root);
        let assets: BTreeMap<_, _> = node_object(root, "assets")
            .into_iter()
            .filter(|(_, a)| matches!(a.kind(), NodeKind::Object(_)))
            .map(|(id, a)| {
                let asset = Asset {
                    id: id.into(),
                    name: node_text(a, "name").unwrap_or("").into(),
                    kind: node_text(a, "kind").unwrap_or("").into(),
                    folder: node_text(a, "folder")
                        .filter(|s| folders.contains_key(*s))
                        .map(str::to_owned),
                    width: node_number(a, "w"),
                    height: node_number(a, "h"),
                    duration: node_number(a, "dur"),
                    bytes: node_number(a, "size"),
                    format: node_text(a, "format").map(str::to_owned),
                    source_path: node_text(a, "sourcePath")
                        .filter(|s| !s.is_empty())
                        .or_else(|| node_text(a, "path"))
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    triangles: node_number(a, "triangles"),
                    vertices: node_number(a, "vertices"),
                    references: refs.get(id).copied().unwrap_or(0),
                };
                (id.to_owned(), asset)
            })
            .collect();
        let mut children: HashMap<_, Vec<_>> = HashMap::new();
        for f in folders.values() {
            children
                .entry(f.parent.clone())
                .or_default()
                .push(f.id.clone());
        }
        for ids in children.values_mut() {
            ids.sort_by(|a, b| compare(&folders[a].name, &folders[b].name).then(a.cmp(b)));
        }
        // Bottom-up subtree sums, O(folders + assets), including very deep bins.
        let mut direct: HashMap<String, usize> = HashMap::new();
        for a in assets.values() {
            if let Some(f) = &a.folder {
                *direct.entry(f.clone()).or_default() += 1;
            }
        }
        let mut stack: Vec<_> = children
            .get(&None)
            .into_iter()
            .flatten()
            .map(|id| (id.clone(), false))
            .collect();
        while let Some((id, done)) = stack.pop() {
            if !done {
                stack.push((id.clone(), true));
                stack.extend(
                    children
                        .get(&Some(id))
                        .into_iter()
                        .flatten()
                        .map(|id| (id.clone(), false)),
                );
            } else {
                let n = direct.get(&id).copied().unwrap_or(0)
                    + children
                        .get(&Some(id.clone()))
                        .into_iter()
                        .flatten()
                        .map(|c| 1 + folders[c].items)
                        .sum::<usize>();
                folders.get_mut(&id).unwrap().items = n;
            }
        }
        let open = node_text(root, "compId");
        let mut comp_values: Vec<_> = node_object(root, "comps");
        // Canonical documents store the open composition in comps too.
        if let Some(id) = open
            && !comp_values.iter().any(|(k, _)| *k == id)
        {
            comp_values.push((id, root));
        }
        let mut uses: HashMap<String, usize> = HashMap::new();
        let mut reverse: HashMap<String, Vec<String>> = HashMap::new();
        for (parent, comp) in &comp_values {
            for l in node_array(comp, "layers") {
                if node_text(l, "type") == Some("precomp")
                    && let Some(target) = l.get("d").and_then(|d| node_text(d, "comp"))
                {
                    *uses.entry(target.into()).or_default() += 1;
                    reverse
                        .entry(target.into())
                        .or_default()
                        .push(parent.to_string());
                }
            }
        }
        let mut blocked = HashSet::new();
        let mut stack: Vec<_> = open.into_iter().map(str::to_owned).collect();
        while let Some(id) = stack.pop() {
            if !blocked.insert(id.clone()) {
                continue;
            }
            stack.extend(reverse.get(&id).into_iter().flatten().cloned());
        }
        let compositions: BTreeMap<_, _> = comp_values
            .iter()
            .filter(|(_, c)| matches!(c.kind(), NodeKind::Object(_)))
            .map(|(id, c)| {
                (
                    id.to_string(),
                    Composition {
                        id: id.to_string(),
                        name: node_text(c, "name")
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Comp")
                            .into(),
                        width: node_number(c, "w"),
                        height: node_number(c, "h"),
                        duration: node_number(c, "dur"),
                        fps: node_number(c, "fps"),
                        open: open == Some(*id),
                        can_nest: open.is_some() && !blocked.contains(*id),
                        uses: uses.get(*id).copied().unwrap_or(0),
                        background: node_text(c, "bg").map(str::to_owned),
                        poster: None,
                    },
                )
            })
            .collect();
        let mut composition_order: Vec<_> = compositions.keys().cloned().collect();
        composition_order
            .sort_by(|a, b| compare(&compositions[a].name, &compositions[b].name).then(a.cmp(b)));
        let asset_order = pm_kernel::asset_order::node_keys(root)
            .into_iter()
            .map(|id| id.to_string())
            .filter(|id| assets.contains_key(id))
            .collect();
        Ok(Self {
            stamp,
            assets,
            folders,
            compositions,
            asset_order,
            composition_order,
            document: Arc::clone(&snapshot.document),
            children,
        })
    }
    pub fn asset_ids(&self) -> &[String] {
        &self.asset_order
    }
    pub fn valid_folder(&self, id: Option<&str>) -> Option<String> {
        id.filter(|id| self.folders.contains_key(*id))
            .map(str::to_owned)
    }
    pub fn path(&self, id: Option<&str>) -> Vec<&Folder> {
        let mut out = vec![];
        let mut at = self.valid_folder(id);
        while let Some(id) = at {
            let f = &self.folders[&id];
            at = f.parent.clone();
            out.push(f);
        }
        out.reverse();
        out
    }
    pub fn within(&self, at: Option<&str>, ancestor: &str) -> bool {
        // Navigation flattens damaged cycles, but drop validation must still
        // inspect raw ancestry so it cannot admit a self/descendant move.
        let mut at = self.valid_folder(at);
        let mut seen = HashSet::new();
        while let Some(id) = at {
            if id == ancestor {
                return true;
            }
            if !seen.insert(id.clone()) {
                break;
            }
            at = self.valid_folder(
                self.document
                    .root()
                    .and_then(|r| r.get("assetFolders"))
                    .and_then(|f| f.get(&id))
                    .and_then(|f| node_text(f, "parent")),
            );
        }
        false
    }
    pub fn item_name(&self, id: &ItemId) -> Option<&str> {
        match id {
            ItemId::Asset(id) => self.assets.get(id).map(|v| v.name.as_str()),
            ItemId::Folder(id) => self.folders.get(id).map(|v| v.name.as_str()),
            ItemId::Composition(id) => self.compositions.get(id).map(|v| v.name.as_str()),
        }
    }
    pub fn contains(&self, id: &ItemId) -> bool {
        match id {
            ItemId::Asset(id) => self.assets.contains_key(id),
            ItemId::Folder(id) => self.folders.contains_key(id),
            ItemId::Composition(id) => self.compositions.contains_key(id),
        }
    }
    pub(crate) fn child_ids(&self, at: Option<&str>) -> &[String] {
        self.children
            .get(&at.map(str::to_owned))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Case-insensitive numeric ordering; locale-specific collation belongs to the
/// macOS host through `with_collation`; no locale/sort affordance is chosen here.
fn natural(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let (s, t) = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let aa = &a[s..i];
            let bb = &b[t..j];
            let aa = aa
                .iter()
                .position(|n| *n != b'0')
                .map(|n| &aa[n..])
                .unwrap_or(&[]);
            let bb = bb
                .iter()
                .position(|n| *n != b'0')
                .map(|n| &bb[n..])
                .unwrap_or(&[]);
            let c = aa.len().cmp(&bb.len()).then(aa.cmp(bb));
            if c != Ordering::Equal {
                return c;
            }
        } else {
            let c = a[i].cmp(&b[j]);
            if c != Ordering::Equal {
                return c;
            }
            i += 1;
            j += 1;
        }
    }
    a.len().cmp(&b.len())
}

fn node_text<'a>(node: &'a Node, key: &str) -> Option<&'a str> {
    match node.get(key)?.kind() {
        NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}

fn node_number(node: &Node, key: &str) -> Option<f64> {
    match node.get(key)?.kind() {
        NodeKind::Number(n) if n.is_finite() => Some(*n),
        _ => None,
    }
}

fn node_array<'a>(node: &'a Node, key: &str) -> &'a [Node] {
    match node.get(key).map(Node::kind) {
        Some(NodeKind::Array(items)) => items.as_slice(),
        _ => &[],
    }
}

fn node_object<'a>(node: &'a Node, key: &str) -> Vec<(&'a str, &'a Node)> {
    match node.get(key).map(Node::kind) {
        Some(NodeKind::Object(map)) => map
            .iter()
            .filter_map(|(k, v)| k.as_str().map(|s| (s, v)))
            .collect(),
        _ => vec![],
    }
}

pub(crate) fn layer_asset(l: &Value) -> Option<&str> {
    l.get("d")
        .and_then(|d| text(d, "asset"))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if text(l, "type") != Some("extension") {
                return None;
            }
            let d = l.get("d")?.get("data")?;
            d.get("object")
                .and_then(|o| o.get("source"))
                .and_then(|s| text(s, "assetId"))
                .filter(|s| !s.is_empty())
                .or_else(|| text(d, "assetId"))
        })
}

fn node_layers(root: &Node) -> impl Iterator<Item = &Node> {
    let comps = match root.get("comps").map(Node::kind) {
        Some(NodeKind::Object(map)) => Some(map.values()),
        _ => None,
    };
    comps
        .into_iter()
        .flatten()
        .chain(std::iter::once(root))
        .flat_map(|c| node_array(c, "layers").iter())
}

fn node_layer_asset(l: &Node) -> Option<&str> {
    l.get("d")
        .and_then(|d| node_text(d, "asset"))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if node_text(l, "type") != Some("extension") {
                return None;
            }
            let d = l.get("d")?.get("data")?;
            d.get("object")
                .and_then(|o| o.get("source"))
                .and_then(|s| node_text(s, "assetId"))
                .filter(|s| !s.is_empty())
                .or_else(|| node_text(d, "assetId"))
        })
}

/// Include references held by layer effects and extension payloads as well as
/// the layer's own source. A LUT used only by an effect is still in use.
fn collect_node_composition_media_ids<'a>(comp: &'a Node, ids: &mut HashSet<&'a str>) {
    for layer in node_array(comp, "layers") {
        collect_node_layer_media_ids(layer, ids);
    }
    if let Some(NodeKind::Object(comps)) = comp.get("comps").map(Node::kind) {
        for child in comps.values() {
            collect_node_composition_media_ids(child, ids);
        }
    }
}

fn collect_node_layer_media_ids<'a>(node: &'a Node, ids: &mut HashSet<&'a str>) {
    match node.kind() {
        NodeKind::Object(fields) => {
            ids.extend(
                ["asset", "assetId", "svgSourceAsset"]
                    .into_iter()
                    .filter_map(|key| node_text(node, key)),
            );
            if let Some(NodeKind::Object(maps)) = node.get("maps").map(Node::kind) {
                ids.extend(maps.values().filter_map(|v| match v.kind() {
                    NodeKind::String(s) => s.as_str(),
                    _ => None,
                }));
            }
            for child in fields.values() {
                collect_node_layer_media_ids(child, ids);
            }
        }
        NodeKind::Array(items) => {
            for item in items.iter() {
                collect_node_layer_media_ids(item, ids);
            }
        }
        _ => {}
    }
}

fn node_reference_counts(root: &Node) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for l in node_layers(root) {
        if let Some(a) = node_layer_asset(l) {
            *out.entry(a.into()).or_default() += 1;
        }
        if let Some(a) = l.get("d").and_then(|d| node_text(d, "svgSourceAsset")) {
            *out.entry(a.into()).or_default() += 1;
        }
        if let Some(d) = l.get("d").and_then(|d| d.get("data")) {
            let objects = d.get("object").into_iter().map(|o| (o, true)).chain(
                d.get("scene")
                    .map(|s| node_array(s, "objects"))
                    .unwrap_or(&[])
                    .iter()
                    .map(|o| (o, false)),
            );
            for (o, single) in objects {
                if let Some(a) = o.get("source").and_then(|s| node_text(s, "assetId")) {
                    // The single extension object's source was counted above.
                    if !single {
                        *out.entry(a.into()).or_default() += 1;
                    }
                }
                for (_, a) in o
                    .get("material")
                    .map(|m| node_object(m, "maps"))
                    .unwrap_or_default()
                {
                    if let NodeKind::String(s) = a.kind()
                        && let Some(a) = s.as_str()
                    {
                        *out.entry(a.into()).or_default() += 1;
                    }
                }
            }
        }
    }
    out
}
