use pm_kernel::{Snapshot, model};
use pm_model::{JsString, Node, NodeKind, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RowId {
    Layer(String),
    Text(String),
    Animator { layer_id: String, animator: String },
    Transform(String),
    /// A twirl-down group of a layer's rows, After Effects' way: `controls`,
    /// `masks`, `effects`, `audio`, or one mask or effect in them
    /// (`mask:<id>`, `fx:<id>`).
    Section { layer_id: String, section: String },
    Effect { layer_id: String, effect: String },
    Path { layer_id: String, path: String },
    Property { layer_id: String, channel: String },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: RowId,
    pub depth: usize,
}
#[derive(Debug)]
pub struct Window<'a> {
    pub total: usize,
    pub first: usize,
    pub rows: &'a [Row],
}
#[derive(Clone, Debug)]
pub struct Key {
    pub id: String,
    /// Authored layer-local time; never frame-normalised on read.
    pub time: f64,
    /// Shared immutable node (`stored["v"]`); zero-copy from the document tree.
    pub value: Node,
    /// Complete stored key, including unknown fields, shared with the
    /// immutable document. Materialize a value only for clipboard/edits.
    pub stored: Node,
}
impl Key {
    pub fn value_f64(&self) -> Option<f64> {
        match self.value.kind() {
            NodeKind::Number(n) => Some(*n),
            _ => None,
        }
    }
    /// A hold key, as the file stores it: v1's `hold: true`, or the AE
    /// model's `outInterp: "hold"`.
    pub fn held(&self) -> bool {
        boolean(self.stored.get("hold")) || self.stored_string("outInterp") == Some("hold")
    }
    pub fn stored_string(&self, field: &str) -> Option<&str> {
        match self.stored.get(field)?.kind() {
            NodeKind::String(value) => value.as_str(),
            _ => None,
        }
    }
}
#[derive(Clone, Debug, Default)]
pub(crate) struct ChannelLabels {
    pub(crate) path_group: Option<String>,
    pub(crate) vertex_label: Option<String>,
}
#[derive(Clone, Debug)]
pub struct Channel {
    pub path: String,
    /// Shared immutable value node (`channel["v"]`); zero-copy from the document.
    pub value: Node,
    pub expression: Option<JsString>,
    pub keys: Vec<Key>,
    /// Rare labels (vector path groups / vertex / 3D part labels): boxed so
    /// 99% of channels pay 8 bytes instead of 48 bytes.
    labels: Option<Box<ChannelLabels>>,
}
impl Channel {
    pub(crate) fn path_group(&self) -> Option<&str> {
        self.labels.as_deref().and_then(|l| l.path_group.as_deref())
    }
    pub(crate) fn vertex_label(&self) -> Option<&str> {
        self.labels.as_deref().and_then(|l| l.vertex_label.as_deref())
    }
    pub(crate) fn set_path_group(&mut self, group: String) {
        self.labels
            .get_or_insert_with(|| Box::new(ChannelLabels::default()))
            .path_group = Some(group);
    }
    pub(crate) fn set_vertex_label(&mut self, label: String) {
        self.labels
            .get_or_insert_with(|| Box::new(ChannelLabels::default()))
            .vertex_label = Some(label);
    }
    pub fn value_f64(&self) -> Option<f64> {
        match self.value.kind() {
            NodeKind::Number(n) => Some(*n),
            _ => None,
        }
    }
    pub(crate) fn vector_path(&self) -> bool {
        (self.path.starts_with("g.") || self.path.starts_with("mp."))
            && self.path.ends_with(".path")
            && self.value.get("contours").is_some()
    }

    pub(crate) fn vector_live(&self) -> bool {
        self.path.starts_with("sa.") && self.path.ends_with(".$live")
    }
}
/// A layer's transition at one edge, as the timeline draws and edits it.
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    /// The registry id (`type`); `fade` for an audio clip's fade.
    pub kind: String,
    pub duration: f64,
    /// Its extension is not installed: it shows, but is not edited.
    pub missing: bool,
    /// The parameter keys it stores (`p`), kept by a duration edit.
    pub params: Vec<String>,
}
#[derive(Clone, Debug, Default)]
struct LayerChannels {
    channels: Vec<Channel>,
    static_content: OnceLock<Vec<Channel>>,
    path_groups: HashMap<String, String>,
    mask_path_ids: HashMap<String, String>,
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub id: String,
    pub(crate) row_id: String,
    pub name: JsString,
    pub kind: String,
    pub label_color: Option<String>,
    pub group: Option<String>,
    pub parent: Option<String>,
    pub from: f64,
    pub duration: f64,
    pub locked: bool,
    pub effectively_locked: bool,
    pub visible: bool,
    pub solo: bool,
    /// Shy: left out of the timeline's rows while Hide Shy Layers is on.
    pub shy: bool,
    pub three_d: bool,
    pub motion_blur: bool,
    pub blend_mode: String,
    pub audio_muted: bool,
    /// A video clip that carries its own sound (`d.embeddedAudio`).
    pub embedded_audio: bool,
    /// The audio layer its sound was unlinked into (`d.detachedAudio`):
    /// that layer plays it now, on its own.
    pub detached_audio: Option<String>,
    /// Its media's playback rate (`d.speed`, 1 when absent).
    pub speed: f64,
    pub collapsed: bool,
    pub smart_group: bool,
    pub group_collapsed: bool,
    pub preferred_track: usize,
    pub scale_linked: bool,
    /// True only when `scaleLinked` is explicitly `false` (unlinked).
    pub scale_unlinked: bool,
    pub separate_dimensions: bool,
    /// True only when `separateDimensions` is explicitly `true` (Position X/Y
    /// separated in the Graph Editor).
    pub position_separated: bool,
    pub effects: Vec<(String, String)>,
    /// The media asset an image, video or audio layer draws (`d.asset`).
    pub asset: Option<String>,
    /// Seconds of the media skipped before the layer starts (`d.trim`).
    pub trim: f64,
    /// An audio layer's level (`d.gain`, 1 = 0 dB; its base value when
    /// animated), and its fades in seconds (`d.fadeIn`, `d.fadeOut`).
    pub gain: f64,
    /// `d.gain` has keys or an expression: the level line shows the base.
    pub gain_animated: bool,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Effects whose extension is missing (`fx[].missing`): the layer draws
    /// with them bypassed. Their display names, else types.
    pub missing_effects: Vec<String>,
    /// The In and Out transitions (`transitionIn`, `transitionOut`); an
    /// audio clip's fades (`d.fadeIn`, `d.fadeOut`) stand in for them.
    pub transitions: [Option<Transition>; 2],
    pub(crate) has_authored_transition: bool,
    pub masks: Vec<String>,
    /// The composition id referenced by a `precomp` layer (`d.comp`).
    pub comp: Option<String>,
    pub definition: Option<String>,
    /// Shared immutable document node for this layer; channels, path groups,
    /// and mask path ids are extracted lazily on first access so off-screen
    /// collapsed layers allocate zero `Channel` structs (~30 MB saved on dense
    /// timelines).
    raw_node: Node,
    channels_data: OnceLock<Box<LayerChannels>>,
    /// The collapsed row's key marks, sorted, none selected: built once per
    /// read of the layer and shared by every scene until the layer changes.
    summary: std::sync::OnceLock<Arc<[crate::render::Key]>>,
}

impl Layer {
    fn channels_data(&self) -> &LayerChannels {
        self.channels_data
            .get_or_init(|| Box::new(collect_layer_channels(&self.raw_node)))
    }

    pub(crate) fn controls(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        array(self.raw_node.get("smartControls"))
            .iter()
            .filter_map(|item| {
                Some((
                    as_str(item.get("layer")?)?,
                    as_str(item.get("path")?)?,
                    as_str(item.get("label")?)?,
                ))
            })
    }

    // Text, color and other content fields are scalars until the first key.
    // Keep them out of the ordinary channel list and materialize only on demand.
    fn static_content(&self, path: &str) -> Option<&Channel> {
        let content = self.raw_node.get("d")?;
        let NodeKind::Object(fields) = content.kind() else {
            return None;
        };
        self.channels_data()
            .static_content
            .get_or_init(|| {
                fields
                    .iter()
                    .filter_map(|(field, value)| {
                        matches!(
                            value.kind(),
                            NodeKind::Number(_) | NodeKind::String(_) | NodeKind::Bool(_)
                        )
                        .then(|| Channel {
                            path: format!("c.{}", field.to_string_lossy()),
                            value: value.clone(),
                            expression: None,
                            keys: vec![],
                            labels: None,
                        })
                    })
                    // An untouched sound states no level: it plays at 1,
                    // with no fades.
                    .chain(self.audio_paths().iter().filter_map(|path| {
                        let field = path.strip_prefix("c.")?;
                        content.get(field).is_none().then(|| Channel {
                            path: (*path).into(),
                            value: Node::from_value(
                                Value::Number(if field.ends_with("ain") { 1. } else { 0. }),
                                0,
                            ),
                            expression: None,
                            keys: vec![],
                            labels: None,
                        })
                    }))
                    .collect()
            })
            .iter()
            .find(|c| c.path == path)
    }

    /// The groups a channel's row stands in, outermost first; none for the
    /// transform and for what the layer lists on its own.
    pub(crate) fn sections_of(&self, path: &str) -> Vec<String> {
        if self.audio_paths().contains(&path) {
            return vec!["audio".into()];
        }
        let (head, rest) = path.split_once('.').unwrap_or((path, ""));
        if matches!(head, "m" | "mp") {
            // A mask's id may hold dots of its own.
            return self.masks.iter()
                .find(|id| rest == id.as_str() || rest.strip_prefix(id.as_str()).is_some_and(|r| r.starts_with('.')))
                .map_or_else(Vec::new, |id| vec!["masks".into(), format!("mask:{id}")]);
        }
        self.effects.iter()
            .find(|(id, _)| path.strip_prefix(id.as_str()).is_some_and(|r| r.starts_with('.')))
            .map_or_else(Vec::new, |(id, _)| vec!["effects".into(), format!("fx:{id}")])
    }

    /// An effect's own name, else its kind in words.
    pub(crate) fn effect_name(&self, id: &str) -> String {
        array(self.raw_node.get("fx")).iter()
            .find(|fx| string(fx.get("id")).as_deref() == Some(id))
            .and_then(|fx| string(fx.get("name")).filter(|n| !n.is_empty())
                .or_else(|| string(fx.get("type")).map(|t| pm_surface::humanize(&t))))
            .unwrap_or_else(|| id.to_owned())
    }

    /// The rows of the layer's Audio group: none without a sound of its own.
    pub(crate) fn audio_paths(&self) -> &'static [&'static str] {
        match self.kind.as_str() {
            "audio" => &["c.gain", "c.fadeIn", "c.fadeOut"],
            "video" if self.embedded_audio && self.detached_audio.is_none() => &["c.audioGain"],
            "precomp" if self.raw_node.get("d").is_some_and(|d| d.get("audioGain").is_some()) => {
                &["c.audioGain"]
            }
            _ => &[],
        }
    }

    /// A mask's own name, else its place in the list (Mask 2).
    pub(crate) fn mask_name(&self, id: &str) -> String {
        let masks = array(self.raw_node.get("masks"));
        let at = masks.iter().position(|m| string(m.get("id")).as_deref() == Some(id));
        at.and_then(|i| string(masks[i].get("name")))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("Mask {}", at.unwrap_or(0) + 1))
    }

    pub fn text_animators(&self) -> &[Node] {
        array(self.raw_node.get("d").and_then(|d| d.get("animators")))
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels_data().channels
    }

    pub(crate) fn mask_path_ids(&self) -> &HashMap<String, String> {
        &self.channels_data().mask_path_ids
    }

    pub(crate) fn channel(&self, path: &str) -> Option<&Channel> {
        self.channels().iter().find(|channel| channel.path == path)
    }

    pub(crate) fn find_key(&self, id: &str) -> Option<(&Channel, &Key)> {
        self.channels()
            .iter()
            .find_map(|channel| channel.keys.iter().find(|k| k.id == id).map(|k| (channel, k)))
    }

    pub fn can_be_3d(&self) -> bool {
        !matches!(self.kind.as_str(), "audio" | "adjustment")
    }

    pub(crate) fn has_keyframed_channels(&self) -> bool {
        self.channels()
            .iter()
            .any(|channel| !channel.keys.is_empty() && self.channel_available(&channel.path))
    }

    pub(crate) fn channel_available(&self, path: &str) -> bool {
        self.three_d
            || !matches!(
                path,
                "perspective"
                    | "position.z"
                    | "anchor.z"
                    | "scale.z"
                    | "rotation.x"
                    | "rotation.y"
                    | "orientation.x"
                    | "orientation.y"
                    | "orientation.z"
                    | "dofBlur"
                    | "dofFocus"
            )
    }
}

impl Layer {
    pub(crate) fn path_name(&self, path: &str) -> &str {
        self.channels_data()
            .path_groups
            .get(path)
            .map_or("Path", String::as_str)
    }

    /// The collapsed row's key marks (see `summary`), made by `fill` once.
    pub(crate) fn summary(
        &self,
        fill: impl FnOnce(&Layer) -> Vec<crate::render::Key>,
    ) -> Arc<[crate::render::Key]> {
        self.summary
            .get_or_init(|| {
                let mut keys = fill(self);
                keys.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
                keys.into()
            })
            .clone()
    }
}
#[derive(Clone, Debug)]
pub struct TimelineIndex {
    pub doc_id: u64,
    pub revision: u64,
    pub comp_id: Option<String>,
    pub(crate) source: Option<Snapshot>,
    pub fps: f64,
    pub duration: f64,
    pub work: [f64; 2],
    pub layers: Vec<Arc<Layer>>,
    by_id: Arc<HashMap<String, usize>>,
    source_ordinals: Arc<Vec<usize>>,
    hierarchy: Arc<Hierarchy>,
    locked_descendants: Arc<Vec<bool>>,
    pub(crate) shy_layers: bool,
    /// Legacy groups use the union of their leaf layers' timing.
    group_extents: Arc<Vec<Option<(f64, f64)>>>,
    layer_time_bounds: (f64, f64),
    /// Key ids by layer position, [`KEY_BLOCK`] layers a block. A block whose
    /// layers are all reused is reused, so an edit re-indexes one block.
    key_blocks: Vec<Arc<KeyBlock>>,
    split_targets: Arc<OnceLock<Vec<(f64, usize)>>>,
}

#[derive(Debug, Default)]
struct Hierarchy {
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
    parent: Vec<Option<usize>>,
}

fn same_node(old: &Node, new: &Node) -> bool {
    old.rev() == new.rev()
        && match (old.kind(), new.kind()) {
            (NodeKind::Object(a), NodeKind::Object(b)) => Arc::ptr_eq(a, b),
            (NodeKind::Array(a), NodeKind::Array(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
}
const KEY_BLOCK: usize = 64;
#[derive(Debug, Default)]
struct KeyBlock {
    layers: Vec<Arc<Layer>>,
    /// Each key id's last layer in the block.
    keys: HashMap<String, usize>,
    /// Every layer of an id more than one layer of the block holds (the
    /// kernel lets key ids repeat across layers).
    repeated: HashMap<String, Vec<usize>>,
}
/// Visits every keyframe `i` id inside `layer` directly on the immutable
/// `pm_model::Node` tree without allocating any `Channel` structs.
fn visit_layer_key_ids(layer: &Node, mut f: impl FnMut(&str)) {
    let mut stack = vec![layer];
    while let Some(node) = stack.pop() {
        match node.kind() {
            NodeKind::Object(fields) => {
                if let Some(kf) = fields.get(b"kf".as_slice())
                    && fields.get(b"v".as_slice()).is_some()
                {
                    if let NodeKind::Array(keys) = kf.kind() {
                        for key in keys.iter() {
                            if number(key.get("t")).is_some()
                                && let Some(id) = key.get("i").and_then(as_str)
                            {
                                f(id);
                            }
                        }
                    }
                    continue;
                }
                for (k, child) in fields.iter() {
                    if k.as_bytes() == b"v" {
                        continue;
                    }
                    if matches!(child.kind(), NodeKind::Object(_) | NodeKind::Array(_)) {
                        stack.push(child);
                    }
                }
            }
            NodeKind::Array(items) => {
                for item in items.iter() {
                    if matches!(item.kind(), NodeKind::Object(_) | NodeKind::Array(_)) {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
}

impl KeyBlock {
    fn new(layers: &[Arc<Layer>]) -> Self {
        let mut keys = HashMap::new();
        let mut repeated: HashMap<String, Vec<usize>> = HashMap::new();
        for (offset, layer) in layers.iter().enumerate() {
            visit_layer_key_ids(&layer.raw_node, |id| {
                if let Some(previous) = keys.insert(id.to_owned(), offset) {
                    repeated
                        .entry(id.to_owned())
                        .or_insert_with(|| vec![previous])
                        .push(offset);
                }
            });
        }
        Self {
            layers: layers.to_vec(),
            keys,
            repeated,
        }
    }
    fn holders(&self, id: &str) -> impl Iterator<Item = &Arc<Layer>> {
        let offsets = match self.repeated.get(id) {
            Some(all) => all.as_slice(),
            None => self.keys.get(id).map_or(&[][..], std::slice::from_ref),
        };
        offsets.iter().map(|offset| &self.layers[*offset])
    }
    fn holds(&self, layers: &[Arc<Layer>]) -> bool {
        self.layers.len() == layers.len()
            && self
                .layers
                .iter()
                .zip(layers)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }
}
impl Default for TimelineIndex {
    fn default() -> Self {
        Self {
            doc_id: 0,
            revision: 0,
            comp_id: None,
            source: None,
            fps: 30.,
            duration: 0.,
            work: [0., 0.],
            layers: Vec::new(),
            by_id: Default::default(),
            source_ordinals: Default::default(),
            hierarchy: Default::default(),
            locked_descendants: Default::default(),
            shy_layers: false,
            group_extents: Default::default(),
            layer_time_bounds: (0., 0.),
            key_blocks: Vec::new(),
            split_targets: Default::default(),
        }
    }
}
impl TimelineIndex {
    /// Read-only source for edits that need media-handle metadata.
    pub fn root(&self) -> Option<&Node> {
        self.source.as_ref()?.root()
    }

    /// The native painter and panel outline read the same immutable index.
    /// Weak entries never keep a closed document or an old edit alive.
    pub(crate) fn shared(snapshot: &Snapshot, previous: &Self) -> Arc<Self> {
        type Key = (u64, u64, u64);
        static INDEXES: OnceLock<Mutex<HashMap<Key, Weak<TimelineIndex>>>> = OnceLock::new();
        let mut indexes = INDEXES.get_or_init(Default::default).lock().unwrap();
        indexes.retain(|_, index| index.strong_count() > 0);
        // The edition distinguishes independent snapshots with equal ids and
        // revisions (including synthetic/test documents). It is never reused.
        let key = (
            snapshot.doc_id,
            snapshot.revision,
            snapshot.document.edition(),
        );
        if let Some(index) = indexes.get(&key).and_then(Weak::upgrade) {
            return index;
        }
        let index = Arc::new(previous.updated(snapshot));
        indexes.insert(key, Arc::downgrade(&index));
        index
    }

    /// An open composition: `comps/<compId>`, or the root of a project whose
    /// layers sit at the top level.
    pub fn has_composition(&self) -> bool {
        self.source
            .as_ref()
            .and_then(Snapshot::root)
            .and_then(|root| model::comp_node(root, self.comp_id.as_deref()))
            .is_some()
    }
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self::default().updated(snapshot)
    }
    /// The index of `snapshot`, reusing every layer whose tree node has not
    /// changed since this index was read (same document and composition):
    /// an edit reads the layers it touched, not the composition.
    pub fn updated(&self, snapshot: &Snapshot) -> Self {
        let mut result = Self {
            doc_id: snapshot.doc_id,
            revision: snapshot.revision,
            comp_id: snapshot.open_comp(),
            source: Some(snapshot.clone()),
            ..Self::default()
        };
        let same = self.doc_id == snapshot.doc_id
            && self.source.is_some()
            && self.comp_id == result.comp_id;
        let Some(root) = snapshot.root() else {
            return result;
        };
        let Some(comp) = model::comp_node(root, result.comp_id.as_deref()) else {
            return result;
        };
        result.fps = number(comp.get("fps")).filter(|n| *n > 0.).unwrap_or(30.);
        result.duration = number(comp.get("dur")).unwrap_or(0.).max(0.);
        result.work = [
            number(comp.get("work").and_then(|v| v.at(0))).unwrap_or(0.),
            number(comp.get("work").and_then(|v| v.at(1))).unwrap_or(result.duration),
        ];
        let layers = array(comp.get("layers"));
        let old_comp = same
            .then(|| {
                self.root()
                    .and_then(|root| model::comp_node(root, self.comp_id.as_deref()))
            })
            .flatten();
        let old_layers = array(old_comp.and_then(|comp| comp.get("layers")));
        if let Some((layers, timing_changed, locks_changed)) =
            self.update_in_place(old_layers, layers)
        {
            result.layers = layers;
            result.by_id = self.by_id.clone();
            result.source_ordinals = self.source_ordinals.clone();
            result.hierarchy = self.hierarchy.clone();
            if locks_changed {
                result.index_locks();
            } else {
                result.locked_descendants = self.locked_descendants.clone();
            }
            if timing_changed {
                result.index_timing();
            } else {
                result.layer_time_bounds = self.layer_time_bounds;
                result.group_extents = self.group_extents.clone();
            }
        } else {
            let mut by_id = HashMap::with_capacity(layers.len());
            let mut ordinals = Vec::with_capacity(layers.len());
            result.layers.reserve(layers.len());
            for (ordinal, layer) in layers.iter().enumerate() {
                let Some(id) = string(layer.get("id")).filter(|id| !id.is_empty()) else {
                    eprintln!("Timeline skipped layer {} with no usable id", ordinal + 1);
                    continue;
                };
                if by_id.contains_key(&id) {
                    eprintln!("Timeline skipped duplicate layer id at row {}", ordinal + 1);
                    continue;
                }
                let Some((from, duration)) = Self::timing(layer) else {
                    eprintln!("Timeline skipped layer {} with invalid timing", ordinal + 1);
                    continue;
                };
                let previous = same
                    .then(|| self.layer_ordinal(&id))
                    .flatten()
                    .map(|i| (&self.layers[i], &old_layers[self.source_ordinals[i]]));
                let indexed = match previous {
                    Some((indexed, old)) if same_node(old, layer) => indexed.clone(),
                    _ => Arc::new(Self::read_layer(
                        layer,
                        id.clone(),
                        from,
                        duration,
                        previous.map(|(index, node)| (index.as_ref(), node)),
                    )),
                };
                by_id.insert(id, result.layers.len());
                ordinals.push(ordinal);
                result.layers.push(indexed);
            }
            result.by_id = Arc::new(by_id);
            result.source_ordinals = Arc::new(ordinals);
            result.index_hierarchy();
            result.index_locks();
            result.index_timing();
        }
        result.shy_layers = result.layers.iter().any(|layer| layer.shy);
        result.index_keys(self);
        result
    }

    fn timing(node: &Node) -> Option<(f64, f64)> {
        let from = number(node.get("from")).unwrap_or(0.);
        let duration = number(node.get("dur")).unwrap_or(0.);
        (duration >= 0. && (from + duration).is_finite()).then_some((from, duration))
    }

    /// Compare persistent layer nodes in stack order. Scalar edits leave every
    /// other object and the layer topology intact, even across missed revisions.
    fn update_in_place(
        &self,
        old_nodes: &[Node],
        nodes: &[Node],
    ) -> Option<(Vec<Arc<Layer>>, bool, bool)> {
        if nodes.len() != old_nodes.len() || old_nodes.len() != self.layers.len() {
            return None;
        }
        let mut layers = Vec::with_capacity(nodes.len());
        let mut timing_changed = false;
        let mut locks_changed = false;
        for ((old, node), indexed) in old_nodes.iter().zip(nodes).zip(&self.layers) {
            if same_node(old, node) {
                layers.push(indexed.clone());
                continue;
            }
            if node.get("id").and_then(as_str) != Some(indexed.id.as_str())
                || node.get("group").and_then(as_str) != indexed.group.as_deref()
                || node.get("type").and_then(as_str).unwrap_or_default() != indexed.kind
            {
                return None;
            }
            let (from, duration) = Self::timing(node)?;
            timing_changed |= (from, duration) != (indexed.from, indexed.duration);
            let mut layer = Self::read_layer(
                node,
                indexed.id.clone(),
                from,
                duration,
                Some((indexed, old)),
            );
            locks_changed |= layer.locked != indexed.locked;
            layer.effectively_locked = indexed.effectively_locked;
            layers.push(Arc::new(layer));
        }
        Some((layers, timing_changed, locks_changed))
    }

    fn index_timing(&mut self) {
        if self.layers.iter().any(|layer| layer.kind == "group") {
            self.group_extents = Arc::new(self.group_extents());
        } else {
            self.group_extents = Default::default();
        }
        for layer in &self.layers {
            let (from, duration) = self.strip_span(layer);
            self.layer_time_bounds.0 = self.layer_time_bounds.0.min(from);
            self.layer_time_bounds.1 = self.layer_time_bounds.1.max(from + duration);
        }
    }

    pub(crate) fn shares_hierarchy(&self, previous: &Self) -> bool {
        Arc::ptr_eq(&self.hierarchy, &previous.hierarchy)
    }

    fn index_hierarchy(&mut self) {
        let len = self.layers.len();
        let parent: Vec<_> = self
            .layers
            .iter()
            .map(|layer| layer.group.as_deref().and_then(|id| self.layer_ordinal(id)))
            .collect();
        let mut children = vec![Vec::new(); len];
        let mut roots = Vec::new();
        for (i, p) in parent.iter().copied().enumerate() {
            if let Some(p) = p.filter(|p| *p != i) {
                children[p].push(i);
            } else {
                roots.push(i);
            }
        }
        // Keep cyclic layers reachable in stored order, as with regular roots.
        let mut seen = vec![false; len];
        let mut stack = Vec::new();
        for candidate in roots.clone().into_iter().chain(0..len) {
            if seen[candidate] {
                continue;
            }
            if parent[candidate].is_some_and(|p| p != candidate) {
                roots.push(candidate);
            }
            stack.push(candidate);
            while let Some(i) = stack.pop() {
                if !std::mem::replace(&mut seen[i], true) {
                    stack.extend(&children[i]);
                }
            }
        }
        self.hierarchy = Arc::new(Hierarchy {
            children,
            roots,
            parent,
        });
    }

    fn index_locks(&mut self) {
        let len = self.layers.len();
        let parent = &self.hierarchy.parent;
        // Memoised group locks, bounded even on corrupt/cyclic input. Transform parents
        // do not imply group locks (kernel's lock policy).
        let mut locked = vec![None; len];
        let mut chain = Vec::new();
        let mut visited = vec![None; len];
        for first in 0..len {
            let mut at = Some(first);
            let mut inherited = false;
            while let Some(i) = at {
                if let Some(value) = locked[i] {
                    inherited = value;
                    break;
                }
                if visited[i] == Some(first) {
                    inherited = chain.iter().any(|i: &usize| self.layers[*i].locked);
                    break;
                }
                visited[i] = Some(first);
                chain.push(i);
                at = parent[i];
            }
            for i in chain.drain(..).rev() {
                inherited |= self.layers[i].locked;
                locked[i] = Some(inherited);
            }
        }
        let mut locked_descendants = vec![false; len];
        for (i, layer) in self.layers.iter_mut().enumerate() {
            let effective = locked[i].unwrap_or(layer.locked);
            if layer.effectively_locked != effective {
                Arc::make_mut(layer).effectively_locked = effective;
            }
        }
        for (i, _) in self
            .layers
            .iter()
            .enumerate()
            .filter(|(_, layer)| layer.locked)
        {
            let mut at = parent[i];
            while let Some(p) = at {
                if p == i || self.layers[p].kind != "group" || locked_descendants[p] {
                    break;
                }
                locked_descendants[p] = true;
                at = parent[p];
            }
        }
        self.locked_descendants = Arc::new(locked_descendants);
    }

    fn index_keys(&mut self, old: &Self) {
        let previous: HashMap<*const Layer, &Arc<KeyBlock>> = old
            .key_blocks
            .iter()
            .filter_map(|b| Some((Arc::as_ptr(b.layers.first()?), b)))
            .collect();
        self.key_blocks = self
            .layers
            .chunks(KEY_BLOCK)
            .map(|chunk| match previous.get(&Arc::as_ptr(&chunk[0])) {
                Some(block) if block.holds(chunk) => Arc::clone(block),
                _ => Arc::new(KeyBlock::new(chunk)),
            })
            .collect();
    }
    /// One stored layer as the timeline reads it. Channels, path groups, and
    /// mask path ids are populated lazily on first access from `raw_node`.
    fn read_layer(
        layer: &Node,
        id: String,
        from: f64,
        duration: f64,
        _previous: Option<(&Layer, &Node)>,
    ) -> Layer {
        let content = layer.get("d");
        let effects: Vec<(String, String)> = array(layer.get("fx"))
            .iter()
            .filter_map(|fx| Some((string(fx.get("id"))?, string(fx.get("type"))?)))
            .collect();
        let missing_effects = array(layer.get("fx"))
            .iter()
            .filter(|fx| boolean(fx.get("missing")))
            .filter_map(|fx| string(fx.get("name")).or_else(|| string(fx.get("type"))))
            .collect();
        let asset = layer.get("d").and_then(|d| string(d.get("asset")));
        let audio = string(layer.get("type")).as_deref() == Some("audio");
        let transitions =
            [("transitionIn", "fadeIn"), ("transitionOut", "fadeOut")].map(|(field, fade)| {
                if audio {
                    return number(layer.get("d").and_then(|d| d.get(fade)))
                        .filter(|d| d.is_finite() && *d > 0.)
                        .map(|duration| Transition {
                            kind: "fade".into(),
                            duration,
                            missing: false,
                            params: vec![],
                        });
                }
                let t = layer.get(field)?;
                let kind = string(t.get("type"))?;
                let params = match t.get("p").map(Node::kind) {
                    Some(NodeKind::Object(fields)) => {
                        fields.iter().map(|(k, _)| k.to_string_lossy()).collect()
                    }
                    _ => vec![],
                };
                Some(Transition {
                    kind,
                    duration: number(t.get("dur")).filter(|d| d.is_finite())?.max(0.),
                    missing: boolean(t.get("missing")),
                    params,
                })
            });
        let masks: Vec<String> = array(layer.get("masks"))
            .iter()
            .filter_map(|m| string(m.get("id")))
            .collect();
        let field = |key: &str| layer.get("d").and_then(|d| d.get(key));
        let channel_value = |n: Option<&Node>| {
            number(n).or_else(|| number(n.and_then(|n| n.get("v"))))
        };
        let gain_node = field("gain");
        let gain_animated = gain_node.is_some_and(|g| {
            matches!(g.get("kf").map(Node::kind), Some(NodeKind::Array(k)) if !k.is_empty())
                || string(g.get("expr")).is_some_and(|e| !e.is_empty())
        });
        let fade = |key: &str| channel_value(field(key)).filter(|f| *f > 0.).unwrap_or(0.);
        Layer {
            gain: channel_value(gain_node).filter(|g| *g >= 0.).unwrap_or(1.),
            gain_animated,
            fade_in: fade("fadeIn"),
            fade_out: fade("fadeOut"),
            trim: number(layer.get("d").and_then(|d| d.get("trim")))
                .filter(|t| t.is_finite())
                .unwrap_or(0.)
                .max(0.),
            asset,
            missing_effects,
            transitions,
            has_authored_transition: ["transitionIn", "transitionOut"]
                .iter()
                .any(|field| matches!(layer.get(field).map(Node::kind), Some(NodeKind::Object(_)))),
            row_id: serde_json::to_string(&("layer", &id))
                .expect("row identifiers contain only strings"),
            id,
            name: js_string(layer.get("name")).unwrap_or_default(),
            kind: string(layer.get("type")).unwrap_or_default(),
            label_color: string(layer.get("labelColor")).filter(|s| pm_kernel::commands::layers::valid_label_color(s)),
            group: string(layer.get("group")),
            parent: string(layer.get("parent")),
            from,
            duration,
            locked: boolean(layer.get("lock")),
            effectively_locked: false,
            visible: match layer.get("on").map(Node::kind) {
                Some(NodeKind::Bool(b)) => *b,
                _ => !matches!(
                    layer.get("on").and_then(|n| n.get("v")).map(Node::kind),
                    Some(NodeKind::Bool(false))
                ),
            },
            solo: boolean(layer.get("solo")),
            shy: boolean(layer.get("shy")),
            three_d: boolean(layer.get("threeD"))
                || string(layer.get("type")).as_deref() == Some("camera")
                || string(content.and_then(|d| d.get("definition")))
                    .is_some_and(|def| def.starts_with("scene3d.")),
            motion_blur: boolean(layer.get("mblur").map(|v| v.get("v").unwrap_or(v))),
            blend_mode: string(layer.get("blend"))
                .or_else(|| string(layer.get("blend").and_then(|n| n.get("v"))))
                .unwrap_or_else(|| "normal".to_owned()),
            audio_muted: boolean(layer.get("d").and_then(|n| n.get("audioMuted"))),
            embedded_audio: boolean(layer.get("d").and_then(|n| n.get("embeddedAudio"))),
            detached_audio: string(layer.get("d").and_then(|n| n.get("detachedAudio"))),
            speed: number(layer.get("d").and_then(|d| d.get("speed")))
                .filter(|s| s.is_finite() && *s > 0.)
                .unwrap_or(1.),
            collapsed: string(layer.get("type")).as_deref() == Some("group")
                || !matches!(
                    layer.get("collapsed").map(Node::kind),
                    Some(NodeKind::Bool(false))
                ),
            smart_group: layer.get("smartControls").is_some(),
            group_collapsed: !matches!(
                layer.get("collapsed").map(Node::kind),
                Some(NodeKind::Bool(false))
            ),
            scale_linked: boolean(layer.get("scaleLinked")),
            scale_unlinked: matches!(
                layer.get("scaleLinked").map(Node::kind),
                Some(NodeKind::Bool(false))
            ),
            separate_dimensions: matches!(
                layer.get("separateDimensions").map(Node::kind),
                Some(NodeKind::Bool(true))
            ),
            position_separated: matches!(
                layer.get("separateDimensions").map(Node::kind),
                Some(NodeKind::Bool(true))
            ),
            effects: {
                let mut e = effects;
                e.shrink_to_fit();
                e
            },
            masks: {
                let mut m = masks;
                m.shrink_to_fit();
                m
            },
            comp: string(content.and_then(|d| d.get("comp"))),
            definition: string(content.and_then(|d| d.get("definition"))),
            preferred_track: number(layer.get("track")).unwrap_or(0.).max(0.).floor() as usize,
            raw_node: layer.clone(),
            channels_data: OnceLock::new(),
            summary: Default::default(),
        }
    }
    /// Original ordinal for the v4 index column; O(1), independent of viewport.
    pub fn layer_ordinal(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }
    pub fn layer(&self, id: &str) -> Option<&Layer> {
        self.by_id.get(id).map(|i| &*self.layers[*i])
    }
    pub fn has_locked_descendant(&self, group: &str) -> bool {
        self.layer_ordinal(group)
            .is_some_and(|i| self.locked_descendants[i])
    }

    /// The nearest explicit lock, including a lock inherited from a group.
    pub fn locking_layer(&self, id: &str) -> Option<&Layer> {
        let mut layer = self.layer(id)?;
        for _ in 0..self.layers.len() {
            if layer.locked {
                return Some(layer);
            }
            layer = self.layer(layer.group.as_deref()?)?;
        }
        None
    }
    pub fn channel(&self, layer: &str, channel: &str) -> Option<&Channel> {
        let child = self.layer(layer)?;
        child.channel(channel).or_else(|| {
            if !channel.starts_with("c.") {
                return None;
            }
            if child.kind == "text" && matches!(channel, "c.text" | "c.size" | "c.tracking" | "c.leading") {
                return child.static_content(channel);
            }
            if child.audio_paths().contains(&channel) {
                return child.static_content(channel);
            }
            self.ancestors(child).find(|group| {
                group.smart_group
                    && group
                        .controls()
                        .any(|(id, path, _)| id == layer && path == channel)
            })?;
            child.static_content(channel)
        })
    }

    pub(crate) fn ancestors<'a>(&'a self, child: &'a Layer) -> impl Iterator<Item = &'a Layer> {
        std::iter::successors(Some(child), |layer| self.layer(layer.group.as_deref()?))
            .skip(1)
            .take(self.layers.len())
    }
    /// The key `id` on layer `layer` (key ids may repeat across layers).
    pub fn key_on(&self, layer: &str, id: &str) -> Option<(&Layer, &Channel, &Key)> {
        let layer = self.layer(layer)?;
        let (channel, key) = layer.find_key(id)?;
        Some((layer, channel, key))
    }
    /// Every layer's key `id`, in layer order.
    pub fn key_holders(&self, id: &str) -> Vec<(&Layer, &Channel, &Key)> {
        self.key_blocks
            .iter()
            .flat_map(|block| block.holders(id))
            .filter_map(|layer| self.key_on(&layer.id, id))
            .collect()
    }
    /// The selected keys, each on the layer it was picked on; a key selected
    /// by id alone is selected on every layer holding it.
    pub fn selected_keys(&self, selection: &pm_kernel::Selection) -> Vec<(&Layer, &Channel, &Key)> {
        let mut owners: HashMap<&str, Vec<&str>> = HashMap::new();
        for (layer, key) in selection.key_layers() {
            owners.entry(key).or_default().push(layer);
        }
        let mut selected = Vec::new();
        for id in selection.keys() {
            if let Some(layers) = owners.get(id.as_str()) {
                selected.extend(layers.iter().filter_map(|layer| self.key_on(layer, id)));
            } else {
                selected.extend(self.key_holders(id));
            }
        }
        selected
    }
    /// A key by id alone: its last layer. Keys picked on a row resolve with
    /// [`key_on`](Self::key_on); the selection with
    /// [`selected_keys`](Self::selected_keys).
    pub fn key(&self, id: &str) -> Option<(&Layer, &Channel, &Key)> {
        let layer = self
            .key_blocks
            .iter()
            // A key id two layers share resolves to the later layer.
            .rev()
            .find_map(|block| block.keys.get(id).map(|offset| &block.layers[*offset]))?;
        let (channel, key) = layer.find_key(id)?;
        Some((layer, channel, key))
    }
    /// The nearest razor target can be found with a binary search. Equal
    /// distances prefer the playhead, then the original stack.
    pub(crate) fn split_targets(&self) -> &[(f64, usize)] {
        self.split_targets.get_or_init(|| {
            let layers = self.layers.iter().flat_map(|layer| {
                let keys = layer
                    .channels()
                    .iter()
                    .flat_map(|c| c.keys.iter().map(|k| layer.from + k.time));
                [layer.from, layer.from + layer.duration]
                    .into_iter()
                    .chain(keys)
            });
            let mut targets: Vec<_> = layers
                .enumerate()
                .filter(|(_, time)| time.is_finite())
                .map(|(i, time)| (time, i + 1))
                .collect();
            targets.sort_by(|(a, _), (b, _)| a.partial_cmp(b).expect("finite time"));
            targets.dedup_by(|(a, _), (b, _)| *a == *b);
            targets
        })
    }

    /// The latest time the timeline shows: the composition's end, or a
    /// layer or the work area running past it.
    pub fn maximum_time(&self) -> f64 {
        self.layer_time_bounds.1.max(self.duration).max(self.work[1])
    }
    pub fn minimum_time(&self) -> f64 {
        self.layer_time_bounds.0.min(self.work[0])
    }
    pub(crate) fn group_has_children(&self, id: &str) -> bool {
        self.layer_ordinal(id)
            .is_some_and(|i| !self.child_ordinals(i).is_empty())
    }

    pub(crate) fn child_ordinals(&self, ordinal: usize) -> &[usize] {
        &self.hierarchy.children[ordinal]
    }

    pub(crate) fn root_ordinals(&self) -> &[usize] {
        &self.hierarchy.roots
    }

    pub(crate) fn source_layers(&self) -> &[Node] {
        let comp = self
            .root()
            .and_then(|root| model::comp_node(root, self.comp_id.as_deref()));
        array(comp.and_then(|comp| comp.get("layers")))
    }

    pub fn matte_source(&self, id: &str) -> Option<String> {
        string(self.source_layers().get(self.source_ordinal(id)?)?.get("matteSource"))
    }

    pub fn effects_enabled(&self, id: &str) -> bool {
        let layer = self.source_ordinal(id).and_then(|i| self.source_layers().get(i));
        array(layer.and_then(|l| l.get("fx"))).iter().any(|fx| {
            !matches!(fx.get("on").map(Node::kind), Some(NodeKind::Bool(false)))
        })
    }

    pub(crate) fn source_ordinal(&self, id: &str) -> Option<usize> {
        self.layer_ordinal(id).map(|i| self.source_ordinals[i])
    }

    pub fn children(&self) -> HashMap<Option<String>, Vec<usize>> {
        let mut children: HashMap<Option<String>, Vec<usize>> = HashMap::new();
        for (i, l) in self.layers.iter().enumerate() {
            let group = l
                .group
                .as_ref()
                .filter(|id| id.as_str() != l.id && self.by_id.contains_key(*id))
                .cloned();
            children.entry(group).or_default().push(i);
        }
        children
    }
    pub fn roots(&self, children: &HashMap<Option<String>, Vec<usize>>) -> Vec<usize> {
        let mut roots = children.get(&None).cloned().unwrap_or_default();
        let mut seen = HashSet::new();
        let mut root_set: HashSet<_> = roots.iter().copied().collect();
        for candidate in roots.clone().into_iter().chain(0..self.layers.len()) {
            if seen.contains(&candidate) {
                continue;
            }
            if root_set.insert(candidate) {
                roots.push(candidate);
            }
            let mut todo = vec![candidate];
            while let Some(i) = todo.pop() {
                if seen.insert(i)
                    && let Some(kids) = children.get(&Some(self.layers[i].id.clone()))
                {
                    todo.extend(kids);
                }
            }
        }
        roots
    }
    /// Accumulate descendants once, from leaves to parents. On malformed
    /// cycles, each participant can reach the same remaining subtree.
    fn group_extents(&self) -> Vec<Option<(f64, f64)>> {
        let parent = |i: usize| self.hierarchy.parent[i].filter(|p| *p != i);
        let mut children = vec![0; self.layers.len()];
        for i in 0..self.layers.len() {
            if let Some(p) = parent(i) {
                children[p] += 1;
            }
        }
        let mut bounds: Vec<_> = self.layers.iter().map(|layer| {
            (layer.kind != "group").then_some((layer.from, layer.from + layer.duration))
        }).collect();
        let combine = |a: Option<(f64, f64)>, b: Option<(f64, f64)>| match (a, b) {
            (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
            _ => a.or(b),
        };
        let mut leaves: Vec<_> = children.iter().enumerate().filter_map(|(i, &n)| (n == 0).then_some(i)).collect();
        while let Some(i) = leaves.pop() {
            if let Some(p) = parent(i) {
                bounds[p] = combine(bounds[p], bounds[i]);
                children[p] -= 1;
                if children[p] == 0 {
                    leaves.push(p);
                }
            }
        }
        for start in 0..children.len() {
            let mut cycle = Vec::new();
            let mut extent = None;
            let mut at = start;
            while children[at] != 0 {
                children[at] = 0;
                cycle.push(at);
                extent = combine(extent, bounds[at]);
                at = parent(at).expect("remaining layers have a parent in their cycle");
            }
            for i in cycle {
                bounds[i] = extent;
            }
        }
        bounds
    }

    /// Groups display the union of their non-group descendants' timing; empty
    /// groups fall back to their stored timing (or the whole composition).
    pub fn strip_span(&self, layer: &Layer) -> (f64, f64) {
        if layer.kind != "group" {
            return (layer.from, layer.duration);
        }
        if let Some((start, end)) = self
            .by_id
            .get(&layer.id)
            .and_then(|&i| self.group_extents.get(i).copied().flatten())
        {
            return (start, (end - start).max(0.));
        }
        if layer.duration > 0. {
            (layer.from, layer.duration)
        } else {
            (0., self.duration)
        }
    }
    pub fn expanded_ids(&self, roots: &[String]) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut todo: Vec<_> = roots
            .iter()
            .filter_map(|id| self.layer_ordinal(id))
            .collect();
        while let Some(i) = todo.pop() {
            if seen.insert(i) {
                todo.extend(self.child_ordinals(i));
            }
        }
        let mut ordinals: Vec<_> = seen.into_iter().collect();
        ordinals.sort_unstable();
        ordinals
            .into_iter()
            .map(|i| self.layers[i].id.clone())
            .collect()
    }
}
fn collect_layer_channels(layer: &Node) -> LayerChannels {
    let mut channels = Vec::new();
    let mut path_groups = HashMap::new();
    let mut mask_path_ids = HashMap::new();
    collect_channels(layer.get("p"), "", &mut channels);
    collect_direct(layer.get("d"), "c", &mut channels);
    if let Some(NodeKind::Array(effects)) = layer.get("fx").map(Node::kind) {
        for effect in effects.iter() {
            if let Some(id) = string(effect.get("id")) {
                collect_channels(effect.get("p"), &id, &mut channels);
                collect_channels(effect.get("on"), &format!("{id}.$enabled"), &mut channels);
            }
        }
    }
    if let Some(NodeKind::Array(masks)) = layer.get("masks").map(Node::kind) {
        for mask in masks.iter() {
            if let Some(id) = string(mask.get("id")) {
                collect_direct(mask.get("p"), &format!("m.{id}"), &mut channels);
                for field in ["shape", "mode", "on"] {
                    collect_channels(
                        mask.get(field),
                        &format!("m.{id}.{field}"),
                        &mut channels,
                    );
                }
                if let Some(path) = mask.get("path") {
                    if let Some(path_id) = string(path.get("id")) {
                        mask_path_ids.insert(id.clone(), path_id);
                    }
                    collect_path(path, &format!("mp.{id}"), &mut channels, &mut path_groups);
                }
            }
        }
    }
    for (field, path) in [
        ("matteMode", "l.matteMode"),
        ("blend", "l.blend"),
        ("mblur", "l.mblur"),
    ] {
        collect_channels(layer.get(field), path, &mut channels);
    }
    let content = layer.get("d");
    collect_vector_style(content, "c", &mut channels);
    if let Some(binding) = layer.get("followPath") {
        for (name, label) in [("progress", "Follow Progress"), ("orient", "Orient to Path")] {
            if let Some(value) = binding.get(name) {
                collect_vector_channel(value, format!("followPath.{name}"), label.into(), &mut channels);
            }
        }
    }
    if string(layer.get("type")).as_deref() == Some("shader") {
        collect_direct(content.and_then(|d| d.get("uniforms")), "u", &mut channels);
    }
    if string(layer.get("type")).as_deref() == Some("extension") {
        collect_direct(content.and_then(|d| d.get("params")), "x", &mut channels);
    }
    for field in ["transitionIn", "transitionOut"] {
        collect_direct(
            layer.get(field).and_then(|t| t.get("p")),
            &format!("{field}.p"),
            &mut channels,
        );
    }
    if let Some(paths) = content.and_then(|d| d.get("paths")) {
        for path in array(Some(paths)) {
            if let Some(id) = string(path.get("id")) {
                collect_path(path, &format!("g.{id}"), &mut channels, &mut path_groups);
            }
        }
    }
    for animator in array(content.and_then(|d| d.get("shapeAnimators"))) {
        let (Some(id), Some(kind)) = (
            string(animator.get("id")),
            string(animator.get("kind")),
        ) else {
            continue;
        };
        let prefix = format!("sa.{id}");
        if kind == "wiggle"
            && animator.get("enabled").is_none_or(|enabled| {
                !matches!(enabled.get("v").unwrap_or(enabled).kind(), NodeKind::Bool(false))
            })
        {
            out_live(&prefix, &mut channels);
        }
        if let NodeKind::Object(fields) = animator.kind() {
            for (field, value) in fields.iter() {
                let field = field.to_string_lossy();
                if matches!(field.as_str(), "id" | "kind" | "pathId") {
                    continue;
                }
                let label = format!(
                    "{} · {}",
                    animator_name(&kind),
                    pm_surface::humanize(&field)
                );
                collect_vector_channel(value, format!("{prefix}.{field}"), label, &mut channels);
            }
        }
    }
    for (field, prefix) in [("animators", "ta"), ("styles", "ts")] {
        for item in array(content.and_then(|d| d.get(field))) {
            if let Some(id) = string(item.get("id")) {
                let first = channels.len();
                let full_prefix = format!("{prefix}.{id}");
                collect_direct(item.get("p"), &full_prefix, &mut channels);
                if field == "animators" {
                    for channel in &mut channels[first..] {
                        let Some(key) = channel.path.strip_prefix(&format!("{full_prefix}."))
                        else {
                            continue;
                        };
                        if let Some((fx_id, param)) =
                            pm_eval::text_anim::parse_effect_channel(key)
                        {
                            let fx_name = array(layer.get("fx"))
                                .iter()
                                .find(|fx| string(fx.get("id")).as_deref() == Some(fx_id))
                                .and_then(|fx| {
                                    string(fx.get("name"))
                                        .filter(|n| !n.is_empty())
                                        .or_else(|| string(fx.get("type")))
                                })
                                .unwrap_or_else(|| fx_id.to_owned());
                            channel.set_vertex_label(format!(
                                "{} · {}",
                                pm_surface::humanize(&fx_name),
                                pm_surface::humanize(param)
                            ));
                        } else if let Some(tag) = key.strip_prefix("fontAxis.") {
                            let label = match tag {
                                "wght" => "Weight".into(),
                                "wdth" => "Width".into(),
                                "slnt" => "Slant".into(),
                                "ital" => "Italic".into(),
                                "opsz" => "Optical Size".into(),
                                other => other.to_owned(),
                            };
                            channel.set_vertex_label(label);
                        }
                    }
                }
            }
        }
    }
    if let Some(extrusion) = content.and_then(|d| d.get("extrusion")) {
        collect_direct(extrusion.get("p"), "geo", &mut channels);
        if let Some(surfaces) = extrusion.get("surfaces") {
            for surface in ["front", "bevel", "side", "back"] {
                collect_direct(
                    surfaces.get(surface).and_then(|s| s.get("properties")),
                    &format!("ms.{surface}"),
                    &mut channels,
                );
            }
        }
    }
    if let Some(modeling) = content.and_then(|d| d.get("modeling")) {
        collect_direct(modeling.get("p"), "model", &mut channels);
    }
    let data = content.and_then(|d| d.get("data"));
    let scene = data.and_then(|d| d.get("scene"));
    for (field, prefix) in [("objects", "o"), ("lights", "light")] {
        for item in array(scene.and_then(|s| s.get(field))) {
            if let Some(id) = string(item.get("id")) {
                collect_direct(item.get("p"), &format!("{prefix}.{id}"), &mut channels);
                if field == "objects" {
                    collect_direct(
                        item.get("material").and_then(|m| m.get("p")),
                        &format!("o.{id}.m"),
                        &mut channels,
                    );
                }
            }
        }
    }
    for field in ["camera", "environment"] {
        collect_direct(
            scene.and_then(|s| s.get(field)).and_then(|n| n.get("p")),
            field,
            &mut channels,
        );
    }
    if scene.is_none()
        && let Some(data) = data
    {
        for field in ["camera", "environment", "light"] {
            collect_direct(
                data.get(field).and_then(|n| n.get("p")),
                field,
                &mut channels,
            );
        }
        if let Some(light) = data.get("light") {
            collect_direct(
                light.get("world").and_then(|w| w.get("p")),
                "world",
                &mut channels,
            );
        }
        if let Some(object) = data.get("object") {
            for kind in ["world", "fog", "terrain", "scatter", "materialOptions", "code"] {
                collect_direct(
                    object.get(kind).and_then(|n| n.get("p")),
                    kind,
                    &mut channels,
                );
            }
            for (i, region) in array(object.get("terrain").and_then(|t| t.get("regions")))
                .iter()
                .enumerate()
            {
                collect_direct(region.get("p"), &format!("terrain.region{i}"), &mut channels);
            }
            if let Some(material) = object.get("material") {
                collect_direct(material.get("p"), "m", &mut channels);
                collect_direct(
                    material.get("shader").and_then(|s| s.get("p")),
                    "shader",
                    &mut channels,
                );
            }
            for slot in array(object.get("slots")) {
                if let Some(sid) = string(slot.get("id"))
                    && let Some(material) = slot.get("material")
                {
                    collect_direct(material.get("p"), &format!("slots.{sid}"), &mut channels);
                    collect_direct(
                        material.get("shader").and_then(|s| s.get("p")),
                        &format!("slots.{sid}.shader"),
                        &mut channels,
                    );
                }
            }
            collect_direct(object.get("materialProperties"), "mi", &mut channels);
            if let Some(NodeKind::Object(sources)) =
                object.get("sourceMaterialProperties").map(Node::kind)
            {
                for (index, part) in sources.iter() {
                    let index = index.to_string_lossy();
                    collect_direct(Some(part), &format!("mi.{index}"), &mut channels);
                }
            }
            if let Some(NodeKind::Object(parts)) = object.get("parts").map(Node::kind) {
                for (key, part) in parts.iter() {
                    let key = key.to_string_lossy();
                    let prefix = format!("pt.{key}");
                    let first = channels.len();
                    collect_direct(part.get("p"), &prefix, &mut channels);
                    if first < channels.len() {
                        let name = string(part.get("name"))
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| key.clone());
                        path_groups.insert(prefix.clone(), name);
                        for channel in &mut channels[first..] {
                            let label = part_channel_label(&channel.path[prefix.len() + 1..]);
                            channel.set_path_group(prefix.clone());
                            channel.set_vertex_label(label);
                        }
                    }
                }
            }
        }
    }
    for ch in &mut channels {
        ch.keys.shrink_to_fit();
    }
    channels.shrink_to_fit();
    LayerChannels {
        channels,
        static_content: OnceLock::new(),
        path_groups,
        mask_path_ids,
    }
}

fn collect_channels(node: Option<&Node>, prefix: &str, out: &mut Vec<Channel>) {
    let Some(node) = node else {
        return;
    };
    let mut todo = vec![(node, prefix.to_owned())];
    while let Some((node, path)) = todo.pop() {
        if node.get("kf").is_some() && node.get("v").is_some() {
            let keys = match node.get("kf").map(Node::kind) {
                Some(NodeKind::Array(keys)) => keys
                    .iter()
                    .filter_map(|key| {
                        Some(Key {
                            id: string(key.get("i"))?,
                            time: number(key.get("t"))?,
                            value: key
                                .get("v")
                                .cloned()
                                .unwrap_or_else(|| Node::from_value(Value::Null, 0)),
                            stored: key.clone(),
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            };
            out.push(Channel {
                path,
                value: node.get("v").unwrap().clone(),
                expression: js_string(node.get("expr")),
                keys,
                labels: None,
            });
        } else if let NodeKind::Object(fields) = node.kind() {
            for (key, child) in fields.iter().rev() {
                let key = key.to_string_lossy();
                let next = if path.is_empty() {
                    key
                } else {
                    format!("{path}.{key}")
                };
                todo.push((child, next));
            }
        }
    }
}
pub(crate) fn number(n: Option<&Node>) -> Option<f64> {
    match n?.kind() {
        NodeKind::Number(n) if n.is_finite() => Some(*n),
        _ => None,
    }
}
pub(crate) fn boolean(n: Option<&Node>) -> bool {
    matches!(n.map(Node::kind), Some(NodeKind::Bool(true)))
}
pub(crate) fn js_string(n: Option<&Node>) -> Option<JsString> {
    match n?.kind() {
        NodeKind::String(s) => Some(s.clone()),
        _ => None,
    }
}
pub(crate) fn as_str(n: &Node) -> Option<&str> {
    match n.kind() {
        NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}
pub(crate) fn string(n: Option<&Node>) -> Option<String> {
    js_string(n).map(|s| s.to_string_lossy())
}

fn array(node: Option<&Node>) -> &[Node] {
    match node.map(Node::kind) {
        Some(NodeKind::Array(a)) => a,
        _ => &[],
    }
}
fn collect_direct(node: Option<&Node>, prefix: &str, out: &mut Vec<Channel>) {
    if let Some(NodeKind::Object(fields)) = node.map(Node::kind) {
        for (key, child) in fields.iter() {
            if child.get("kf").is_some() && child.get("v").is_some() {
                let path = if prefix.is_empty() {
                    key.to_string_lossy()
                } else {
                    format!("{prefix}.{}", key.to_string_lossy())
                };
                collect_channels(Some(child), &path, out);
            }
        }
    }
}
fn collect_path(
    path: &Node,
    prefix: &str,
    out: &mut Vec<Channel>,
    groups: &mut HashMap<String, String>,
) {
    let first = out.len();
    if let Some(geometry) = path.get("p").and_then(|p| p.get("path"))
        && geometry.get("v").and_then(|v| v.get("contours")).is_some()
    {
        collect_vector_channel(geometry, format!("{prefix}.path"), "Path".into(), out);
        for (field, label) in [
            ("fill", "Fill"),
            ("fillOpacity", "Fill Opacity"),
            ("fillRule", "Fill Rule"),
            ("stroke", "Stroke Color"),
            ("strokeOpacity", "Stroke Opacity"),
            ("strokeWidth", "Stroke Width"),
        ] {
            if let Some(value) = path.get("p").and_then(|p| p.get(field)) {
                collect_vector_channel(value, format!("{prefix}.{field}"), label.into(), out);
            }
        }
        collect_vector_style(Some(path), prefix, out);
        if let Some(NodeKind::Object(fields)) = path.get("p").map(Node::kind) {
            for (field, value) in fields.iter() {
                let field = field.to_string_lossy();
                if matches!(field.as_str(), "path" | "closed" | "fill" | "fillOpacity" | "fillRule"
                    | "stroke" | "strokeOpacity" | "strokeWidth") {
                    continue;
                }
                if value.get("kf").is_some() {
                    collect_vector_channel(value, format!("{prefix}.{field}"), pm_surface::humanize(&field), out);
                }
            }
        }
        // A converted path is authoritative even if a project still carries
        // its legacy vertices as extension data.
        return;
    }
    collect_direct(path.get("p"), prefix, out);
    for (index, vertex) in array(path.get("vertices")).iter().enumerate() {
        if let Some(id) = string(vertex.get("id")) {
            let vertex_prefix = format!("{prefix}.v.{id}");
            let first_vertex_channel = out.len();
            collect_direct(vertex.get("p"), &vertex_prefix, out);
            for channel in &mut out[first_vertex_channel..] {
                let key = &channel.path[vertex_prefix.len() + 1..];
                channel.set_vertex_label(pm_eval::address::vertex_label(index + 1, key));
            }
        }
    }
    if first < out.len() {
        let name = string(path.get("name"))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Path".into());
        groups.insert(prefix.to_owned(), name);
        for channel in &mut out[first..] {
            channel.set_path_group(prefix.to_owned());
        }
    }
}

fn collect_vector_style(owner: Option<&Node>, prefix: &str, out: &mut Vec<Channel>) {
    for (field, label, keys) in [
        ("strokeStyle", "Stroke", &["cap", "join", "align", "miterLimit", "dashOffset"][..]),
        ("strokePaint", "Stroke", &["color", "opacity", "x1", "y1", "x2", "y2", "radius", "focalX", "focalY"][..]),
        ("fillPaint", "Fill", &["color", "opacity", "x1", "y1", "x2", "y2", "radius", "focalX", "focalY"][..]),
    ] {
        let Some(style) = owner.and_then(|node| node.get(field)) else { continue };
        for key in keys {
            if let Some(value) = style.get(key) {
                collect_vector_channel(value, format!("{prefix}.{field}.{key}"),
                    format!("{label} {}", pm_surface::humanize(key)), out);
            }
        }
    }
}

fn collect_vector_channel(node: &Node, path: String, label: String, out: &mut Vec<Channel>) {
    let count = out.len();
    if node.get("kf").is_some() {
        collect_channels(Some(node), &path, out);
    } else if let Some(value) = node.get("v").or_else(|| {
        matches!(node.kind(), NodeKind::Bool(_) | NodeKind::Number(_) | NodeKind::String(_))
            .then_some(node)
    }) {
        out.push(Channel {
            path,
            value: value.clone(),
            keys: vec![],
            expression: js_string(node.get("expr")),
            labels: None,
        });
    }
    if let Some(channel) = out.get_mut(count) {
        channel.set_vertex_label(label);
    }
}

fn out_live(prefix: &str, out: &mut Vec<Channel>) {
    let mut channel = Channel {
        path: format!("{prefix}.$live"),
        value: Node::from_value(Value::Null, 0),
        expression: None,
        keys: vec![],
        labels: None,
    };
    channel.set_vertex_label("Wiggle Path · live, no keys needed".into());
    out.push(channel);
}

fn animator_name(kind: &str) -> String {
    match kind {
        "trim" => "Trim Path".into(),
        "offset" => "Offset Path".into(),
        "wiggle" => "Wiggle Path".into(),
        "puckerBloat" => "Pucker & Bloat".into(),
        _ => pm_surface::humanize(kind),
    }
}

fn part_channel_label(field: &str) -> String {
    match field {
        "x" => "Position X".into(),
        "y" => "Position Y".into(),
        "z" => "Position Z".into(),
        "rx" => "Rotation X".into(),
        "ry" => "Rotation Y".into(),
        "rz" => "Rotation Z".into(),
        "scale" => "Scale".into(),
        "visible" => "Visible".into(),
        other => pm_surface::humanize(other),
    }
}

#[cfg(test)]
mod part_keyframe_tests {
    use crate::{RowId, TimelineIndex, TimelineModel};
    use pm_kernel::Snapshot;
    use std::sync::Arc;

    #[test]
    fn model_part_and_3d_object_keyframes_appear_in_timeline_rows_and_summary() {
        let root = pm_model::Node::parse_bytes(
            br#"{
            "id": "p",
            "w": 1920,
            "h": 1080,
            "fps": 30,
            "dur": 5,
            "layers": [{
                "id": "model1",
                "name": "3D Model",
                "type": "ext",
                "from": 0,
                "dur": 5,
                "on": true,
                "collapsed": false,
                "p": {},
                "d": {
                    "definition": "powermove.3d.object",
                    "data": {
                        "object": {
                            "parts": {
                                "0_0": {
                                    "name": "bAabNnUHbmPKkJf",
                                    "p": {
                                        "x": {"v": 0, "kf": []},
                                        "rx": {"v": 0, "kf": [{"i": "k1", "t": 0, "v": 0}, {"i": "k2", "t": 1, "v": 90}]},
                                        "ry": {"v": 0, "kf": [{"i": "k3", "t": 0, "v": 0}]},
                                        "rz": {"v": 0, "kf": [{"i": "k4", "t": 0, "v": 0}]},
                                        "scale": {"v": 100, "kf": []}
                                    }
                                }
                            },
                            "materialProperties": {
                                "roughness": {"v": 0.5, "kf": [{"i": "k5", "t": 0.5, "v": 0.2}]}
                            }
                        }
                    }
                }
            }]
        }"#,
            1,
        )
        .unwrap();
        let snapshot = Snapshot {
            doc_id: 1,
            revision: 1,
            document: Arc::new(pm_model::Document::from_root(Some(root), 1)),
        };
        let mut model = TimelineModel::default();
        model.index = Arc::new(TimelineIndex::from_snapshot(&snapshot));
        model.rebuild_rows();
        let layer = model.index.layer("model1").expect("3D model layer");
        assert!(layer.has_keyframed_channels());
        assert_eq!(layer.path_name("pt.0_0"), "bAabNnUHbmPKkJf");
        let rx = layer.channel("pt.0_0.rx").expect("part rotation X channel");
        assert_eq!(rx.keys.len(), 2);
        assert_eq!(rx.vertex_label(), Some("Rotation X"));
        assert!(layer.channel("mi.roughness").is_some());

        let rows = model.rows();
        assert!(rows.iter().any(|r| r.id
            == RowId::Path {
                layer_id: "model1".into(),
                path: "pt.0_0".into(),
            }));
        assert!(rows.iter().any(|r| r.id
            == RowId::Property {
                layer_id: "model1".into(),
                channel: "pt.0_0.rx".into(),
            }));
        assert!(rows.iter().any(|r| r.id
            == RowId::Property {
                layer_id: "model1".into(),
                channel: "mi.roughness".into(),
            }));
    }
}
