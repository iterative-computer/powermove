//! The evaluator: `PM.ev`, `PM.evP`, `PM.active`, and `PM.resolveContent`
//! as pure functions of (document, composition, time), plus the cached,
//! numerically addressed fast path the JavaScript bridge uses.
//!
//! # Two ways in
//!
//! * **By node** ([`Evaluator::ev`], [`Evaluator::ev_p`],
//!   [`Evaluator::active`], [`Evaluator::resolve_content`]): the legacy
//!   signatures over [`Node`] references. Nodes may belong to the document or
//!   be detached (`api.model.mkLayer(type)` evaluated ad hoc). These calls keep
//!   no per-node state: each prepares the track it reads (microseconds for
//!   ordinary tracks). Content-keyed caches apply (spring tables, compiled
//!   expressions), and `active` reads group ancestry through the
//!   composition's layer index, which is cached per `layers` node the way the
//!   legacy code caches it per `layers` array object (see "Invalidation").
//! * **By id** ([`Evaluator::intern`], [`Evaluator::ev_id`],
//!   [`Evaluator::ev_batch`]): a [`PropAddress`] (composition id, layer id,
//!   key, and how the key is read) interned to a [`PropId`]. Each id keeps its
//!   prepared track and its last answer, keyed by the document revision and
//!   the time, and survives edits that do not touch it (see "Invalidation").
//!   This is the JS fast path (section 7: numeric ids, results in a shared
//!   `Float64Array`) and what renderers use per frame.
//!
//! # Invalidation
//!
//! Caches are keyed by node identity (the layer id), input revision (the
//! `pm_model` node revisions), and time; a patch moves the revisions of what
//! it touched, so applying patches invalidates exactly the affected ids
//! without any notification. An id's prepared work is kept across a revision
//! when its layer is the same logical layer (the composition resolved to the
//! same node path, see [`Comp::at_root`]; the layer's `id` is unique in the
//! composition; and its `id` member did not change) and either the whole
//! layer is unchanged or, for object-only paths ([`Via::Channel`],
//! [`Via::Member`]), the addressed property node is unchanged. A node's
//! revision only moves forward, object members never move between keys, and
//! array elements only move within their array, so an unchanged revision at
//! the same path proves unchanged content. The path matters: the stored
//! form's open composition lives at the document root, and opening another
//! composition makes the same id resolve to its older copy in `comps`, whose
//! nodes are unchanged but are other nodes. Ids whose answer runs an
//! expression keep their last answer only while the document is unchanged,
//! since an expression may read anything in its composition.
//!
//! A composition's layer index (layer positions by id) is reused only for the
//! same `layers` node: the same document root and path, the same node
//! address, and no newer revision. The interned path also checks that the
//! layer found has the addressed id before using it
//! ([`CacheStats::stale_indexes`] counts repairs; zero unless the contract
//! below is broken).
//!
//! An evaluator follows one document's history: a revision names one state
//! of that document. The by-id calls reset the per-document caches when they
//! see a lower revision or another root node (another document, or the same
//! one moved in memory). Use [`Evaluator::reset`] after replacing a document
//! in place with an unrelated one at the same revision.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use pm_model::{Document, JsString, Node};

use crate::address::{self, DefinitionLabels, NoDefinitions, PropEntry};
use crate::comp::{Comp, LayerIndex, group_ancestors};
use crate::easing::SpringTables;
use crate::expr::{CompiledExpression, ExprContext, ExpressionEngine, messages};
use crate::js_sem::{JsResult, JsValue};
use crate::keyframes::{PreparedTrack, TemporalTrack, interpolates_color};
use crate::node::{self, Got};

/// A non-group layer whose numeric time span excludes `time`. The
/// evaluator still owns endpoint activity and paired cuts, which can extend
/// a layer's span. Useful when a caller can omit work for inactive layers.
pub fn outside_layer_span(layer: &Node, time: f64) -> bool {
    let (Some(from), Some(duration)) = (
        node::number(layer.get("from")),
        node::number(layer.get("dur")),
    ) else {
        return false;
    };
    const EPSILON: f64 = 1e-6;
    // At the composition endpoint, both the sample and the layer's end
    // may sit one epsilon away from the composition's end.
    (time < from - EPSILON || time > from + duration + 2. * EPSILON)
        && !node::is_str(layer.get("type"), "group")
        && !["transitionIn", "transitionOut"]
            .iter()
            .any(|edge| layer.get(edge).and_then(|edge| edge.get("paired")).is_some())
}

/// Extension points for later lanes. Every method has the legacy behavior as
/// its default.
pub trait EvalHooks: Send + Sync {
    /// Takes over evaluation of a channel (`ev`, `evP`, and interned ids) when
    /// it returns `Some`. Consulted only when [`EvalHooks::overrides_channels`]
    /// is true.
    fn channel(
        &self,
        _cx: &Comp<'_>,
        _layer: Option<&Node>,
        _key: &JsString,
        _time: f64,
    ) -> Option<JsResult<JsValue>> {
        None
    }

    /// Whether [`EvalHooks::channel`] can return `Some`.
    fn overrides_channels(&self) -> bool {
        false
    }

    /// Refines `PM.active` (precomp time, transitions, ...). `base` is the
    /// legacy answer.
    fn active(
        &self,
        _cx: &Comp<'_>,
        _layer: Option<&Node>,
        _time: f64,
        base: bool,
        _eval: &mut dyn PropEval,
    ) -> JsResult<bool> {
        Ok(base)
    }

    /// Adds to `PM.resolveContent`'s result after the declared channels.
    fn resolve_content(
        &self,
        _cx: &Comp<'_>,
        _layer: &Node,
        _time: f64,
        _content: &mut Content,
        _eval: &mut dyn PropEval,
    ) -> JsResult<()> {
        Ok(())
    }

    /// Labels for extension-layer parameters in `allProps`.
    fn extension_labels(
        &self,
        definition: &JsValue,
        param: &JsString,
    ) -> (Option<JsValue>, Option<JsValue>) {
        NoDefinitions.extension_labels(definition, param)
    }
}

/// The legacy behavior.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoHooks;

impl EvalHooks for NoHooks {}

struct HookLabels<'a>(&'a dyn EvalHooks);

impl DefinitionLabels for HookLabels<'_> {
    fn extension_labels(
        &self,
        definition: &JsValue,
        param: &JsString,
    ) -> (Option<JsValue>, Option<JsValue>) {
        self.0.extension_labels(definition, param)
    }
}

/// `evP` for hooks.
pub trait PropEval {
    fn ev_p(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        prop: Option<&Node>,
        time: f64,
        key: &JsString,
    ) -> JsResult<JsValue>;
}

/// `resolveContent`'s result: `{ ...layer.d }` with channels evaluated.
pub type Content = std::collections::BTreeMap<JsString, JsValue>;

/// A numeric property id (the JS fast path).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PropId(u32);

impl PropId {
    pub fn index(self) -> u32 {
        self.0
    }

    pub fn from_index(index: u32) -> PropId {
        PropId(index)
    }
}

/// How an interned key is read from its layer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Via {
    /// `PM.ev(L, key, T)`: `L.p[key]`; a missing channel answers 0.
    Channel,
    /// `PM.evP(L, PM.findProp(L, key), T, key)`.
    Find,
    /// `PM.evP(L, L[m0][m1]…, T, key)` (`l.on` is `["on"]`, content channels
    /// are `["d", field]`); a missing member is `undefined`.
    Member(Vec<JsString>),
}

/// What an interned id addresses.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PropAddress {
    pub comp: JsString,
    /// The layer's `id` (first layer with that id).
    pub layer: JsString,
    pub key: JsString,
    pub via: Via,
}

impl PropAddress {
    /// A transform channel read with `PM.ev`.
    pub fn channel(comp: &str, layer: &str, key: &str) -> PropAddress {
        PropAddress {
            comp: JsString::from(comp),
            layer: JsString::from(layer),
            key: JsString::from(key),
            via: Via::Channel,
        }
    }

    /// Any key read through `findProp`.
    pub fn find(comp: &str, layer: &str, key: &str) -> PropAddress {
        PropAddress {
            comp: JsString::from(comp),
            layer: JsString::from(layer),
            key: JsString::from(key),
            via: Via::Find,
        }
    }
}

/// The kind of a value written by [`Evaluator::ev_batch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ValueKind {
    /// The value is the number written.
    Number = 0,
    /// The value is not a number; NaN was written. Ask [`Evaluator::ev_id`].
    Other = 1,
    /// Evaluation threw; NaN was written.
    Threw = 2,
}

/// Counters of the interned-id caches (for tests and diagnostics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Plans built (an id resolved and its track prepared).
    pub plans: u64,
    /// Plans kept across a document revision.
    pub reused: u64,
    /// Answers served from an id's last answer at the same time (at the same
    /// revision, or kept across a revision that provably did not change it).
    pub memo_hits: u64,
    /// Layer indexes built.
    pub indexes: u64,
    /// Index lookups that found a layer without the addressed id and rebuilt
    /// the index. Zero unless the caller broke the one-document contract
    /// (see the module documentation).
    pub stale_indexes: u64,
}

/// Where expression errors are kept (`PM.expressionErrors`, keyed by the
/// channel object in JavaScript).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ErrorKey {
    pub comp: JsString,
    /// The layer's id, as a string (`""` when the layer has none).
    pub layer: JsString,
    pub key: JsString,
}

const EXPR_CACHE_MAX: usize = 256;

#[derive(Default)]
struct CompiledCache {
    map: HashMap<JsString, Option<Arc<dyn CompiledExpression>>>,
    order: VecDeque<JsString>,
}

impl CompiledCache {
    fn get(
        &mut self,
        engine: Option<&dyn ExpressionEngine>,
        source: &JsString,
    ) -> Option<Arc<dyn CompiledExpression>> {
        if let Some(hit) = self.map.get(source) {
            return hit.clone();
        }
        let compiled = engine.and_then(|e| e.compile(source));
        if self.map.len() >= EXPR_CACHE_MAX
            && let Some(old) = self.order.pop_front()
        {
            self.map.remove(&old);
        }
        self.order.push_back(source.clone());
        self.map.insert(source.clone(), compiled.clone());
        compiled
    }
}

#[derive(Clone, Debug)]
enum Plan {
    /// A compiled source and optional static base value. Node/context reads still happen
    /// at the requested time; edits revalidate the complete document memo.
    Expression(ExpressionPlan),
    /// The answer does not depend on time.
    Const(JsResult<JsValue>),
    /// A temporal track read at `T - from`; `first` answers non-finite times.
    Temporal {
        track: Arc<TemporalTrack>,
        first: JsValue,
    },
    /// Read the nodes at every evaluation (mixed tracks, expressions, reads
    /// that throw).
    Live { expression: bool },
}

#[derive(Clone)]
struct ExpressionPlan {
    source: Option<Arc<dyn CompiledExpression>>,
    bound: bool,
    compiled: Option<Arc<dyn CompiledExpression>>,
    /// The static base (`v`) of a channel without keyframes.
    value: Option<JsValue>,
    /// A keyed base's numeric track, prepared once with the plan (it answers
    /// finite local times exactly as `evalKfs` on the same keys does).
    track: Option<Arc<TemporalTrack>>,
}

impl ExpressionPlan {
    /// The numeric base at local time `tl` without reading any node, when
    /// the plan has one: a static number, or a temporal track's value.
    fn scalar_base(&self, tl: f64) -> Option<f64> {
        match (&self.value, &self.track) {
            (Some(JsValue::Number(n)), _) => Some(*n),
            (None, Some(track)) if tl.is_finite() => match track.value(tl) {
                JsValue::Number(n) => Some(n),
                _ => None,
            },
            _ => None,
        }
    }

    /// The answer of a bound numeric plan: only time, local time and the
    /// base, no node, scope, channel string or context. `None` for anything
    /// else (including non-finite answers, which record an error).
    fn scalar(&self, from: f64, time: f64) -> Option<f64> {
        let tl = time - from;
        let n = self
            .compiled
            .as_ref()?
            .evaluate_scalars(tl, time, self.scalar_base(tl)?)?;
        n.is_finite().then_some(n)
    }
}

impl std::fmt::Debug for ExpressionPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExpressionPlan")
            .field("compiled", &self.compiled.is_some())
            .field("value", &self.value)
            .finish()
    }
}

#[derive(Clone, Debug)]
struct SlotState {
    validated: u64,
    position: usize,
    /// Whether the layer's id was unique in the composition when validated.
    unique: bool,
    /// [`Comp::at_root`] when validated: a layer under another path is
    /// another node, whatever its revision.
    at_root: bool,
    plan: Plan,
    from: f64,
    memo: Option<(u64, JsResult<JsValue>)>,
}

#[derive(Clone, Debug)]
struct Slot {
    address: Arc<PropAddress>,
    state: Option<SlotState>,
    live: bool,
}

/// A composition's layer index and what it was built from. It is reused only
/// for the same `layers` node: the same document root (by address), the same
/// resolution path ([`Comp::at_root`]), the same `layers` node address, and
/// unchanged indexed inputs (ids and nullish positions).
struct IndexEntry {
    validated: u64,
    len: usize,
    /// The address of the document root it was built in.
    root: usize,
    /// Whether the composition was the document root.
    at_root: bool,
    /// The address of the `layers` node (0 when there was none).
    layers: usize,
    index: Arc<LayerIndex>,
    // The index reads only each position's nullish state and id. A drag
    // changes the layers' subtree revision, but neither input. Addresses
    // detect reordered nodes even when reconciliation preserves revisions.
    ids: Vec<(bool, usize)>,
}

fn index_input(layer: &Node) -> (bool, usize) {
    (
        node::is_nullish(Some(layer)),
        address_of(node::member(Some(layer), "id")),
    )
}

fn address_of(node: Option<&Node>) -> usize {
    node.map_or(0, |n| n as *const Node as usize)
}

/// Compositions resolved during one call (a batch shares them).
#[derive(Default)]
struct Resolved<'d>(Vec<(JsString, Option<ResolvedComp<'d>>)>);

type ResolvedComp<'d> = (Comp<'d>, Arc<LayerIndex>);

/// The evaluator. See the module documentation.
pub struct Evaluator {
    expressions: Option<Arc<dyn ExpressionEngine>>,
    hooks: Arc<dyn EvalHooks>,
    has_hooks: bool,
    springs: SpringTables,
    compiled: CompiledCache,
    errors: HashMap<ErrorKey, String>,
    /// Outstanding error keys by composition and layer.
    error_layers: HashMap<(JsString, JsString), Vec<JsString>>,
    ids: HashMap<PropAddress, PropId>,
    slots: Vec<Slot>,
    free: Vec<u32>,
    indexes: HashMap<JsString, IndexEntry>,
    last_revision: u64,
    /// The address of the root of the document last seen by id.
    last_root: usize,
    stats: CacheStats,
    /// `ev` answers' time-independent part, per layer and channel, while a
    /// renderer has it open (`crate::channel_memo`).
    channel_memo: crate::channel_memo::ChannelMemo,
    /// Prepared keyframe tracks by array (`crate::track_cache`).
    tracks: crate::track_cache::TrackCache,
}

impl Default for Evaluator {
    fn default() -> Evaluator {
        Evaluator::new()
    }
}

impl core::fmt::Debug for Evaluator {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Evaluator")
            .field("expressions", &self.expressions.is_some())
            .field("ids", &self.ids.len())
            .field("last_revision", &self.last_revision)
            .finish_non_exhaustive()
    }
}

fn layer_id_string(layer: Option<&Node>) -> JsString {
    node::string(node::member(layer, "id"))
        .cloned()
        .unwrap_or_default()
}

/// `T - L.from` (throws when `L` is `null` or `undefined`).
fn local_time(layer: Option<&Node>, time: f64) -> JsResult<f64> {
    Ok(time - node::get_checked(layer, b"from")?.to_js().to_number())
}

/// `prop.kf?.length` is truthy.
fn kf_length_truthy(prop: &Got<'_>) -> bool {
    match prop {
        Got::Node(p) => {
            let kf = node::get(p, b"kf");
            match kf {
                Got::Node(k) if !node::is_nullish(Some(k)) => node::get(k, b"length").truthy(),
                Got::Value(JsValue::String(s)) => s.utf16_len() > 0,
                _ => false,
            }
        }
        _ => false,
    }
}

impl Evaluator {
    /// An evaluator without an expression engine (every expression reports
    /// invalid syntax) and with the legacy hooks.
    pub fn new() -> Evaluator {
        Evaluator {
            expressions: None,
            hooks: Arc::new(NoHooks),
            has_hooks: false,
            springs: SpringTables::new(),
            compiled: CompiledCache::default(),
            errors: HashMap::new(),
            error_layers: HashMap::new(),
            ids: HashMap::new(),
            slots: Vec::new(),
            free: Vec::new(),
            indexes: HashMap::new(),
            last_revision: 0,
            last_root: 0,
            stats: CacheStats::default(),
            channel_memo: Default::default(),
            tracks: crate::track_cache::TrackCache::default(),
        }
    }

    /// Uses `engine` for expressions.
    pub fn with_expressions(mut self, engine: Arc<dyn ExpressionEngine>) -> Evaluator {
        self.expressions = Some(engine);
        self.compiled = CompiledCache::default();
        self
    }

    /// Uses `hooks`.
    pub fn with_hooks(mut self, hooks: Arc<dyn EvalHooks>) -> Evaluator {
        self.hooks = hooks;
        self.has_hooks = true;
        self
    }

    /// Drops every per-document cache (interned ids stay valid and re-resolve).
    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.state = None;
        }
        self.indexes.clear();
        self.errors.clear();
        self.error_layers.clear();
        self.last_revision = 0;
        self.last_root = 0;
        self.channel_memo.clear();
        self.tracks.clear();
    }

    /// Follows the document the by-id API is called with: a lower revision or
    /// another root node (a different document, or the same one moved in
    /// memory) drops the per-document caches.
    fn observe(&mut self, doc: &Document) {
        let revision = doc.revision();
        let root = address_of(doc.root());
        if revision < self.last_revision || (self.last_root != 0 && root != self.last_root) {
            self.reset();
        }
        self.last_revision = revision;
        self.last_root = root;
    }

    /// The interned-id cache counters.
    pub fn cache_stats(&self) -> CacheStats {
        self.stats
    }

    pub(crate) fn camera_indices(&mut self, cx: &Comp<'_>) -> Option<&[usize]> {
        self.channel_memo.camera_indices(cx)
    }

    /// After an applied patch, proven unaffected layer-local plans validated
    /// at its exact base need no address/context revalidation. Older slots still
    /// take the ordinary path: they may predate another edit.
    pub fn document_patched(&mut self, doc: &Document, base: u64, ops: &[pm_model::ops::Op]) {
        if ops.is_empty() {
            return;
        }
        fn key(part: Option<&pm_model::PathPart>) -> Option<&str> {
            match part? {
                pm_model::PathPart::Key(key) => key.as_str(),
                _ => None,
            }
        }
        let preserves = |op: &pm_model::ops::Op, address: &PropAddress, state: &SlotState| {
            let path = op.path();
            if matches!(key(path.first()), Some("params" | "edits" | "revision")) {
                return true;
            }
            // Only a leaf inside another layer can bypass validation. Whole
            // layers, ordering, IDs and unknown composition paths stay slow:
            // even another layer's ID can change the first-ID resolution.
            if !matches!(op, pm_model::ops::Op::Leaf(_)) {
                return false;
            }
            let offset = if state.at_root && key(path.first()) == Some("layers") {
                1
            } else if !state.at_root
                && key(path.first()) == Some("comps")
                && key(path.get(1))
                    == address
                        .comp
                        .as_str()
                        .map(|id| id.strip_prefix(crate::comp::ROOT_VIEW).unwrap_or(id))
                && key(path.get(2)) == Some("layers")
            {
                3
            } else {
                return false;
            };
            path.len() > offset + 1
                && key(path.get(offset + 1)) != Some("id")
                && matches!(path.get(offset), Some(pm_model::PathPart::Index(index))
                    if *index != state.position as f64)
        };
        self.observe(doc);
        let revision = doc.revision();
        for slot in &mut self.slots {
            if let Some(state) = &mut slot.state
                && state.validated == base
                && let Plan::Expression(plan) = &state.plan
                && plan.bound
                && plan
                    .compiled
                    .as_ref()
                    .is_some_and(|c| c.binding_is_layer_local())
                && ops.iter().all(|op| preserves(op, &slot.address, state))
            {
                state.validated = revision;
                self.stats.reused += 1;
            }
        }
    }

    /// The spring tables built so far.
    pub fn springs(&mut self) -> &mut SpringTables {
        &mut self.springs
    }

    /// `PM.expressionErrors.get(prop)` for a channel.
    pub fn expression_error(&self, comp: &str, layer: &str, key: &str) -> Option<&str> {
        if self.errors.is_empty() {
            return None;
        }
        self.errors
            .get(&ErrorKey {
                comp: JsString::from(comp),
                layer: JsString::from(layer),
                key: JsString::from(key),
            })
            .map(String::as_str)
    }

    /// An interned address already owns the exact JS strings. Avoid round trips
    /// through UTF-8 (and all allocation on the usual empty-error-map path).
    pub fn expression_error_at(&self, address: &PropAddress) -> Option<&str> {
        if self.errors.is_empty() {
            return None;
        }
        self.errors
            .get(&ErrorKey {
                comp: address.comp.clone(),
                layer: address.layer.clone(),
                key: address.key.clone(),
            })
            .map(String::as_str)
    }

    /// All recorded expression errors.
    pub fn expression_errors(&self) -> impl Iterator<Item = (&ErrorKey, &str)> {
        self.errors.iter().map(|(k, v)| (k, v.as_str()))
    }

    fn error_key(cx: &Comp<'_>, layer: Option<&Node>, key: &JsString) -> ErrorKey {
        ErrorKey {
            comp: cx.id().clone(),
            layer: layer_id_string(layer),
            key: key.clone(),
        }
    }

    fn has_owner_error(&self, cx: &Comp<'_>, layer: Option<&Node>) -> bool {
        if self.error_layers.is_empty() {
            return false;
        }
        let cid = cx.id().as_bytes();
        let lid_node = layer.and_then(|l| node::string(l.get("id")));
        let lid_bytes: Option<&[u8]> = lid_node.map(JsString::as_bytes);
        if self.error_layers.len() <= 8 {
            return self.error_layers.keys().any(|(c, l)| {
                c.as_bytes() == cid
                    && match lid_bytes {
                        Some(b) => l.as_bytes() == b,
                        None => l.as_bytes().is_empty(),
                    }
            });
        }
        self.error_layers
            .contains_key(&(cx.id().clone(), layer_id_string(layer)))
    }

    pub(crate) fn has_layer_errors(&self, cx: &Comp<'_>, layer: Option<&Node>) -> bool {
        self.has_owner_error(cx, layer)
    }

    pub(crate) fn has_path_errors(&self, cx: &Comp<'_>, layer: &Node) -> bool {
        if !self.has_owner_error(cx, Some(layer)) {
            return false;
        }
        self.error_layers
            .get(&(cx.id().clone(), layer_id_string(Some(layer))))
            .is_some_and(|keys| keys.iter().any(|k| k.as_bytes().starts_with(b"g.")))
    }

    pub(crate) fn has_vertex_errors(&self, cx: &Comp<'_>, layer: &Node) -> bool {
        if !self.has_owner_error(cx, Some(layer)) {
            return false;
        }
        self.error_layers
            .get(&(cx.id().clone(), layer_id_string(Some(layer))))
            .is_some_and(|keys| {
                keys.iter().any(|k| {
                    let b = k.as_bytes();
                    b.starts_with(b"g.") && b.windows(3).any(|w| w == b".v.")
                })
            })
    }

    pub(crate) fn has_channel_error(&self, cx: &Comp<'_>, layer: &Node, key: &str) -> bool {
        if !self.has_owner_error(cx, Some(layer)) {
            return false;
        }
        self.errors.contains_key(&ErrorKey {
            comp: cx.id().clone(),
            layer: layer_id_string(Some(layer)),
            key: JsString::from(key),
        })
    }

    fn record_error(&mut self, cx: &Comp<'_>, layer: Option<&Node>, key: &JsString, message: String) {
        let key = Self::error_key(cx, layer, key);
        let owner = (key.comp.clone(), key.layer.clone());
        let err_key = key.key.clone();
        if self.errors.insert(key, message).is_none() {
            self.error_layers.entry(owner).or_default().push(err_key);
        }
    }

    /// Forgets the expression error of a channel that evaluated without one.
    fn clear_error(&mut self, cx: &Comp<'_>, layer: Option<&Node>, key: &JsString) {
        if self.error_layers.is_empty() {
            return;
        }
        if self.error_layers.len() <= 8 {
            let kb = key.as_bytes();
            if !self
                .error_layers
                .values()
                .any(|keys| keys.iter().any(|k| k.as_bytes() == kb))
            {
                return;
            }
            if !self.has_owner_error(cx, layer) {
                return;
            }
        }
        let owner = (cx.id().clone(), layer_id_string(layer));
        if let std::collections::hash_map::Entry::Occupied(mut layer) = self.error_layers.entry(owner)
            && self
                .errors
                .remove(&ErrorKey {
                    comp: layer.key().0.clone(),
                    layer: layer.key().1.clone(),
                    key: key.clone(),
                })
                .is_some()
        {
            layer.get_mut().retain(|k| k != key);
            if layer.get().is_empty() {
                layer.remove();
            }
        }
    }

    fn clear_error_str(&mut self, cx: &Comp<'_>, layer: Option<&Node>, key: &str) {
        if self.error_layers.is_empty() {
            return;
        }
        if self.error_layers.len() <= 8 {
            let kb = key.as_bytes();
            if !self
                .error_layers
                .values()
                .any(|keys| keys.iter().any(|k| k.as_bytes() == kb))
            {
                return;
            }
            if !self.has_owner_error(cx, layer) {
                return;
            }
        }
        self.clear_error(cx, layer, &JsString::from(key));
    }

    // ── by node ──────────────────────────────────────────────────────────

    /// `evalKfs(kf, t, interpolateColor)`.
    pub fn eval_keyframes(
        &mut self,
        kf: Option<&Node>,
        t: f64,
        interpolate_color: bool,
    ) -> JsResult<JsValue> {
        // A long track is prepared once per array, as today's
        // `temporalEvaluate` caches it per array and version.
        if let Some(track) = self.tracks.get(kf) {
            return track.value(kf, t, interpolate_color, &mut self.springs);
        }
        crate::keyframes::evaluate(kf, t, interpolate_color, &mut self.springs)
    }

    /// Keeps what `ev` finds for the layers of `doc` from now until
    /// [`Evaluator::close_channel_memo`], and gives it back while `doc`'s
    /// edition is the same (`crate::channel_memo`): a renderer opens it
    /// around a frame's plan. Every answer is the one `ev` computes without
    /// it.
    pub fn open_channel_memo(&mut self, doc: &Document) {
        self.channel_memo.open(doc);
    }

    /// Stops consulting the memo (its entries stay for the same edition).
    pub fn close_channel_memo(&mut self) {
        self.channel_memo.close();
    }

    /// Forgets the memo's entries.
    pub fn clear_channel_memo(&mut self) {
        self.channel_memo.clear();
    }

    /// The memo's hits and misses so far.
    pub fn channel_memo_stats(&self) -> (u64, u64) {
        (self.channel_memo.hits, self.channel_memo.misses)
    }

    /// The prepared-track cache's counters: reads answered from a kept
    /// track, tracks prepared, tracks held.
    pub fn track_cache_stats(&self) -> (u64, u64, usize) {
        (self.tracks.hits, self.tracks.prepared, self.tracks.len())
    }

    /// Estimated bytes of the prepared-track cache.
    pub fn track_cache_bytes(&self) -> usize {
        self.tracks.bytes()
    }

    /// `PM.ev(L, key, T)`: one channel of `L.p` at composition time `T`.
    pub fn ev(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        key: &JsString,
        time: f64,
    ) -> JsResult<JsValue> {
        if self.hooks.overrides_channels()
            && let Some(r) = self.hooks.clone().channel(cx, layer, key, time)
        {
            return r;
        }
        if let Some(l) = layer
            && let Some((value, clear)) = self.memo_answer(cx, l, key.as_bytes(), time)
        {
            if clear {
                self.clear_error(cx, layer, key);
            }
            return Ok(value);
        }
        self.ev_ordinary(cx, layer, key, time)
    }

    /// A layer's local matrix kept across the frames of an unchanged
    /// document (`crate::channel_memo`): `Some(Some(m))` when every channel
    /// it reads is time-independent, `Some(None)` when one is not, `None`
    /// when nothing is known (or channel reads have effects the memo does
    /// not reproduce: hooks, or expression errors to forget).
    pub(crate) fn kept_local_matrix(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
    ) -> Option<Option<crate::transform::Mat2d>> {
        if self.hooks.overrides_channels() || self.has_layer_errors(cx, Some(layer)) {
            return None;
        }
        self.channel_memo.local(cx, layer)
    }

    /// `layer`'s path geometry kept across the frames of an unchanged
    /// document when every path channel it reads is time-independent
    /// (`crate::channel_memo`).
    pub(crate) fn kept_path_geometry(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
    ) -> Option<Arc<crate::bounds::PathGeometry>> {
        if self.hooks.overrides_channels() || self.has_path_errors(cx, layer) {
            return None;
        }
        self.channel_memo.path_geometry(cx, layer)
    }

    /// Keeps `geometry`, computed from time-independent channels only.
    pub(crate) fn keep_path_geometry(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        geometry: Arc<crate::bounds::PathGeometry>,
    ) {
        if !self.hooks.overrides_channels() && !self.has_path_errors(cx, layer) {
            self.channel_memo.keep_path_geometry(cx, layer, geometry);
        }
    }

    /// `path`'s time-independent vertices kept across the frames of an
    /// unchanged document (`crate::channel_memo`).
    pub(crate) fn kept_path_vertices(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        path: &Node,
    ) -> Option<Arc<Vec<Vec<(JsString, f64)>>>> {
        if self.hooks.overrides_channels() || self.has_vertex_errors(cx, layer) {
            return None;
        }
        self.channel_memo.path_vertices(cx, layer, path)
    }

    /// Keeps `vertices`, computed from time-independent vertex channels only.
    pub(crate) fn keep_path_vertices(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        path: &Node,
        vertices: Arc<Vec<Vec<(JsString, f64)>>>,
    ) {
        if !self.hooks.overrides_channels() && !self.has_vertex_errors(cx, layer) {
            self.channel_memo
                .keep_path_vertices(cx, layer, path, vertices);
        }
    }

    /// Memoized `ev_p` for a property node inside `layer` when the channel
    /// memo is open and the caller has already verified no recorded expression
    /// error needs to be cleared for this channel.
    pub(crate) fn memo_prop_no_error(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        prop: &Node,
        time: f64,
    ) -> Option<(JsValue, bool)> {
        use crate::channel_memo::Found;
        if !self.channel_memo.is_open() || self.hooks.overrides_channels() {
            return None;
        }
        let answer = |found: &Found| match found {
            Found::Nullish | Found::Zero => Some((JsValue::Null, true)),
            Found::Static(v) => Some((v.clone(), true)),
            Found::Track { from, track } => {
                let tl = time - from;
                tl.is_finite().then(|| (track.value(tl), false))
            }
            Found::Ordinary => None,
        };
        if let Some(found) = self.channel_memo.prop_track(cx, layer, prop) {
            return answer(found);
        }
        let found = self.classify_prop(layer, prop);
        let result = answer(&found);
        self.channel_memo.keep_prop_track(cx, layer, prop, found);
        result
    }

    /// Static channel evaluation when the caller already verified no recorded
    /// expression error needs to be cleared for this channel.
    pub(crate) fn static_channel_no_error(&self, prop: Option<&Node>) -> Option<JsValue> {
        if self.hooks.overrides_channels() {
            return None;
        }
        let p = prop.filter(|p| {
            node::truthy(Some(p))
                && matches!(
                    p.kind(),
                    pm_model::NodeKind::Object(_) | pm_model::NodeKind::Array(_)
                )
        })?;
        let got = Got::Node(p);
        if node::get(p, b"expr").truthy() || kf_length_truthy(&got) {
            return None;
        }
        Some(node::get(p, b"v").to_js())
    }

    fn classify_prop(&self, layer: &Node, prop: &Node) -> crate::channel_memo::Found {
        use crate::channel_memo::Found;
        if !node::truthy(Some(prop))
            || !matches!(
                prop.kind(),
                pm_model::NodeKind::Object(_) | pm_model::NodeKind::Array(_)
            )
        {
            return Found::Zero;
        }
        if node::get(prop, b"expr").truthy() {
            return Found::Ordinary;
        }
        let got = Got::Node(prop);
        if kf_length_truthy(&got) {
            let Ok(from) = node::get_checked(Some(layer), b"from") else {
                return Found::Ordinary;
            };
            let from = from.to_js().to_number();
            let kf = node::member(Some(prop), "kf");
            return match PreparedTrack::prepare(kf) {
                PreparedTrack::Temporal(track) => Found::Track { from, track },
                _ => Found::Ordinary,
            };
        }
        Found::Static(node::get(prop, b"v").to_js())
    }

    /// Keeps `m`, `layer`'s local matrix just computed from `keys`, when
    /// every one of them was found time-independent.
    pub(crate) fn keep_local_matrix(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        keys: &[&str],
        m: crate::transform::Mat2d,
    ) {
        if self.hooks.overrides_channels() || self.has_layer_errors(cx, Some(layer)) {
            return;
        }
        let fixed = keys
            .iter()
            .all(|k| self.channel_memo.is_static(cx, layer, k.as_bytes()));
        self.channel_memo.keep_local(cx, layer, fixed.then_some(m));
    }

    /// `PM.ev(L, key, T)` for a literal key: [`Evaluator::ev`] without
    /// making the key a string when the channel memo answers.
    pub fn ev_key(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        key: &str,
        time: f64,
    ) -> JsResult<JsValue> {
        if !self.hooks.overrides_channels()
            && let Some(l) = layer
            && let Some((value, clear)) = self.memo_answer(cx, l, key.as_bytes(), time)
        {
            if clear && !self.error_layers.is_empty() {
                self.clear_error_str(cx, layer, key);
            }
            return Ok(value);
        }
        self.ev(cx, layer, &JsString::from(key), time)
    }

    /// Fast `value3d` backed by `ChannelMemo`: distinguishes missing/nullish
    /// (`fallback`) from falsy (`0.0`) without touching `ObjectMap::get`.
    pub(crate) fn ev_value3d(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        key: &str,
        time: f64,
        fallback: f64,
    ) -> JsResult<f64> {
        use crate::channel_memo::Found;
        if !self.hooks.overrides_channels() && self.channel_memo.is_open() {
            let answer = |found: &Found| match found {
                Found::Nullish => Some((fallback, false)),
                Found::Zero => Some((0.0, false)),
                Found::Static(v) => {
                    let n = v.to_number();
                    Some((if n.is_finite() { n } else { fallback }, true))
                }
                Found::Track { from, track } => {
                    let tl = time - from;
                    tl.is_finite().then(|| {
                        let n = track.value(tl).to_number();
                        (if n.is_finite() { n } else { fallback }, true)
                    })
                }
                Found::Ordinary => None,
            };
            let hit = if let Some(found) = self.channel_memo.get(cx, layer, key.as_bytes()) {
                answer(found)
            } else {
                let found = self.find_channel(layer, key.as_bytes());
                let res = answer(&found);
                self.channel_memo.insert(cx, layer, key.as_bytes(), found);
                res
            };
            if let Some((v, clear)) = hit {
                if clear && !self.error_layers.is_empty() {
                    self.clear_error_str(cx, Some(layer), key);
                }
                return Ok(v);
            }
        }
        let p = node::get(layer, b"p");
        let prop = match p {
            node::Got::Node(p) => node::get(p, key.as_bytes()),
            _ => node::Got::Undefined,
        };
        if prop.is_nullish() {
            return Ok(fallback);
        }
        let v = self.ev_key(cx, Some(layer), key, time)?.to_number();
        Ok(if v.is_finite() { v } else { fallback })
    }

    /// The channel memo's answer for `layer`'s channel `key` at `time`, and
    /// whether the ordinary path would forget the channel's expression
    /// error there; `None`: the ordinary path answers (`crate::channel_memo`).
    fn memo_answer(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        key: &[u8],
        time: f64,
    ) -> Option<(JsValue, bool)> {
        use crate::channel_memo::Found;
        if !self.channel_memo.is_open() {
            return None;
        }
        let answer = |found: &Found| match found {
            Found::Nullish | Found::Zero => Some((JsValue::Number(0.0), false)),
            Found::Static(v) => Some((v.clone(), true)),
            Found::Track { from, track } => {
                let tl = time - from;
                tl.is_finite().then(|| (track.value(tl), true))
            }
            Found::Ordinary => None,
        };
        if let Some(found) = self.channel_memo.get(cx, layer, key) {
            return answer(found);
        }
        let found = self.find_channel(layer, key);
        let result = answer(&found);
        self.channel_memo.insert(cx, layer, key, found);
        result
    }

    /// What `ev` reads for `layer`'s channel `key` that does not depend on
    /// the time, read for read as [`Evaluator::ev_ordinary`] reads it
    /// (`crate::channel_memo`).
    fn find_channel(&mut self, layer: &Node, key: &[u8]) -> crate::channel_memo::Found {
        use crate::channel_memo::Found;
        let Ok(p) = node::get_checked(Some(layer), b"p") else {
            return Found::Ordinary;
        };
        let prop = match p {
            Got::Node(p) => match node::get_checked(Some(p), key) {
                Ok(prop) => prop,
                Err(_) => return Found::Ordinary,
            },
            _ => return Found::Ordinary,
        };
        if prop.is_nullish() {
            return Found::Nullish;
        }
        if !prop.truthy() {
            return Found::Zero;
        }
        let expr = match &prop {
            Got::Node(n) => node::get(n, b"expr"),
            _ => Got::Undefined,
        };
        if expr.truthy() {
            return Found::Ordinary;
        }
        if kf_length_truthy(&prop) {
            let Ok(from) = node::get_checked(Some(layer), b"from") else {
                return Found::Ordinary;
            };
            let from = from.to_js().to_number();
            let kf = prop.node().and_then(|p| node::member(Some(p), "kf"));
            return match PreparedTrack::prepare(kf) {
                PreparedTrack::Temporal(track) => Found::Track { from, track },
                _ => Found::Ordinary,
            };
        }
        Found::Static(match prop {
            Got::Node(p) => node::get(p, b"v").to_js(),
            _ => JsValue::Undefined,
        })
    }

    /// `ev` without the memo.
    fn ev_ordinary(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        key: &JsString,
        time: f64,
    ) -> JsResult<JsValue> {
        let p = node::get_checked(layer, b"p")?;
        let prop = match p {
            Got::Node(p) => node::get_checked(Some(p), key.as_bytes())?,
            _ => node::get_checked(None, key.as_bytes())?,
        };
        if !prop.truthy() {
            return Ok(JsValue::Number(0.0));
        }
        let expr = match &prop {
            Got::Node(n) => node::get(n, b"expr"),
            _ => Got::Undefined,
        };
        let color = interpolates_color(key.as_bytes());
        if !expr.truthy() {
            self.clear_error(cx, layer, key);
            return self.static_or_track(&prop, layer, time, color);
        }
        let tl = local_time(layer, time)?;
        let prop_node = prop.node().expect("an expression lives on an object");
        self.eval_prop(cx, layer, prop_node, &expr, tl, time, key)
    }

    /// `prop.kf?.length ? evalKfs(prop.kf, tl, color) : prop.v`, with `tl`
    /// (`T - L.from`) read only for a track. `L` is an object here (its `p`
    /// was read), so reading `L.from` cannot throw and the order of reads
    /// does not show.
    fn static_or_track(
        &mut self,
        prop: &Got<'_>,
        layer: Option<&Node>,
        time: f64,
        color: bool,
    ) -> JsResult<JsValue> {
        if kf_length_truthy(prop) {
            let tl = local_time(layer, time)?;
            let kf = prop.node().and_then(|p| node::member(Some(p), "kf"));
            return self.eval_keyframes(kf, tl, color);
        }
        Ok(match prop {
            Got::Node(p) => node::get(p, b"v").to_js(),
            _ => JsValue::Undefined,
        })
    }

    /// What [`Self::ev_p`] answers for `prop` at any time and key, when that
    /// needs neither: no hook overrides channels, no expression error is
    /// recorded (none to clear), and `prop` is a channel object with no
    /// `expr` and no keyframes. `None` otherwise.
    pub fn static_channel(
        &self,
        cx: &Comp<'_>,
        layer: &Node,
        prop: Option<&Node>,
    ) -> Option<JsValue> {
        if self.hooks.overrides_channels() || self.has_layer_errors(cx, Some(layer)) {
            return None;
        }
        let p = prop.filter(|p| {
            node::truthy(Some(p))
                && matches!(
                    p.kind(),
                    pm_model::NodeKind::Object(_) | pm_model::NodeKind::Array(_)
                )
        })?;
        let got = Got::Node(p);
        if node::get(p, b"expr").truthy() || kf_length_truthy(&got) {
            return None;
        }
        Some(node::get(p, b"v").to_js())
    }

    /// `PM.evP(L, prop, T, key)`: any channel object at composition time `T`.
    pub fn ev_p(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        prop: Option<&Node>,
        time: f64,
        key: &JsString,
    ) -> JsResult<JsValue> {
        if self.hooks.overrides_channels()
            && let Some(r) = self.hooks.clone().channel(cx, layer, key, time)
        {
            return r;
        }
        let Some(p) = prop.filter(|p| {
            node::truthy(Some(p))
                && matches!(
                    p.kind(),
                    pm_model::NodeKind::Object(_) | pm_model::NodeKind::Array(_)
                )
        }) else {
            return Ok(JsValue::Null);
        };
        let is_path = key.as_bytes().ends_with(b".path");
        if is_path
            && (node::truthy(node::member(Some(p), "legacyVertices"))
                || node::truthy(node::member(Some(p), "legacyShape")))
            && let Some(layer) = layer
            && let Some(prefix) = key.as_str().and_then(|s| s.strip_suffix(".path"))
            && let Some(path) = crate::vector::path_by_prefix(layer, prefix)
        {
            let mut scope = crate::Scope::open(self, cx);
            let geometry = scope.editable_path(layer, path, time, prefix)?;
            return Ok(JsValue::from(pm_model::schema::Codec::encode(&geometry)));
        }
        let color = interpolates_color(key.as_bytes());
        if !is_path
            && !color
            && let Some(l) = layer
            && let Some((value, _)) = self.memo_prop_no_error(cx, l, p, time)
        {
            self.clear_error(cx, layer, key);
            return Ok(value);
        }
        let expr = node::get(p, b"expr");
        if !expr.truthy() {
            self.clear_error(cx, layer, key);
            let got = Got::Node(p);
            if kf_length_truthy(&got) {
                let tl = local_time(layer, time)?;
                return self.eval_keyframes(node::member(Some(p), "kf"), tl, color);
            }
            return Ok(node::get(p, b"v").to_js());
        }
        let tl = local_time(layer, time)?;
        self.eval_prop(cx, layer, p, &expr, tl, time, key)
    }

    /// `evalProp(prop, tLocal, ctx)` for a channel with a truthy `expr`.
    #[allow(clippy::too_many_arguments)]
    fn eval_prop(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        prop: &Node,
        expr: &Got<'_>,
        tl: f64,
        time: f64,
        key: &JsString,
    ) -> JsResult<JsValue> {
        let keys = node::member(Some(prop), "kf")
            .filter(|k| node::array(Some(k)).is_some_and(|a| !a.is_empty()));
        let value = match keys {
            Some(kf) => self.eval_keyframes(Some(kf), tl, interpolates_color(key.as_bytes()))?,
            None => node::get(prop, b"v").to_js(),
        };
        let compiled = match expr {
            Got::Node(n) => node::string(Some(n)).cloned(),
            _ => None,
        }
        .and_then(|src| self.compiled.get(self.expressions.as_deref(), &src));
        self.eval_compiled(cx, layer, compiled.as_deref(), value, tl, time, key)
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_compiled(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        compiled: Option<&dyn CompiledExpression>,
        value: JsValue,
        tl: f64,
        time: f64,
        key: &JsString,
    ) -> JsResult<JsValue> {
        let Some(compiled) = compiled else {
            self.record_error(cx, layer, key, messages::INVALID.to_owned());
            return Ok(value);
        };
        let fps = cx.expression_fps();
        let idx = if compiled.needs_idx() {
            cx.index_of_layer(layer)
        } else {
            0.0
        };
        let context = ExprContext {
            t: tl,
            time,
            fps: &fps,
            frame: if compiled.needs_frame() {
                cx.frame_at(time)
            } else {
                None
            },
            value: &value,
            layer,
            comp: cx,
            channel: key,
            idx,
        };
        match compiled.evaluate(&context) {
            Ok(r) if r.is_finite_number() || matches!(r, JsValue::String(_) | JsValue::Bool(_)) => {
                self.clear_error(cx, layer, key);
                Ok(r)
            }
            Ok(_) => {
                self.record_error(cx, layer, key, messages::NOT_FINITE.to_owned());
                Ok(value)
            }
            Err(e) => {
                self.record_error(
                    cx,
                    layer,
                    key,
                    e.message.unwrap_or_else(|| messages::FAILED.to_owned()),
                );
                Ok(value)
            }
        }
    }

    /// The composition's layer index, reused while its `layers` node provably
    /// did not change (see [`IndexEntry`]).
    pub(crate) fn layer_index(&mut self, cx: &Comp<'_>) -> Arc<LayerIndex> {
        let layers_node = cx.layers_node();
        let layers_rev = layers_node.map_or(0, Node::rev);
        let len = cx.layers().len();
        let root = address_of(Some(cx.root()));
        let layers = address_of(layers_node);
        if let Some(entry) = self.indexes.get_mut(cx.id())
            && entry.root == root
            && entry.at_root == cx.at_root()
            && entry.layers == layers
            && entry.validated <= cx.revision()
            && entry.len == len
            && (layers_rev <= entry.validated
                || cx.layers().iter().zip(&entry.ids).all(|(layer, input)| {
                    index_input(layer) == *input
                        && node::member(Some(layer), "id")
                            .is_none_or(|id| id.rev() <= entry.validated)
                }))
        {
            entry.validated = cx.revision();
            return entry.index.clone();
        }
        self.build_layer_index(cx)
    }

    fn build_layer_index(&mut self, cx: &Comp<'_>) -> Arc<LayerIndex> {
        let index = Arc::new(LayerIndex::build(cx.layers()));
        self.stats.indexes += 1;
        self.indexes.insert(
            cx.id().clone(),
            IndexEntry {
                validated: cx.revision(),
                len: cx.layers().len(),
                root: address_of(Some(cx.root())),
                at_root: cx.at_root(),
                layers: address_of(cx.layers_node()),
                index: index.clone(),
                ids: cx.layers().iter().map(index_input).collect(),
            },
        );
        index
    }

    /// `PM.groupAncestors(L)` in the composition.
    pub fn group_ancestors<'d>(
        &mut self,
        cx: &Comp<'d>,
        layer: &'d Node,
    ) -> JsResult<Vec<&'d Node>> {
        // Kept across the frames of an unchanged document, as channels are
        // (`crate::channel_memo`): the answer reads only the composition's
        // layers.
        if let Some(found) = self.channel_memo.ancestors(cx, layer) {
            return found;
        }
        let index = self.layer_index(cx);
        let found = group_ancestors(layer, cx.layers(), &index);
        self.channel_memo.keep_ancestors(cx, layer, &found);
        found
    }

    /// `isProperty(x.on) ? evP(x, x.on, T, 'l.on') : x.on`, truthy.
    fn on(&mut self, cx: &Comp<'_>, layer: Option<&Node>, time: f64) -> JsResult<bool> {
        let on = node::member(layer, "on");
        if node::is_property(on) {
            Ok(self
                .ev_p(cx, layer, on, time, &JsString::from("l.on"))?
                .truthy())
        } else {
            Ok(node::truthy(on))
        }
    }

    /// `PM.active(L, T)`: whether the layer is on and its time span holds `T`.
    pub fn active(&mut self, cx: &Comp<'_>, layer: Option<&Node>, time: f64) -> JsResult<bool> {
        let base = self.active_base(cx, layer, time, false)?;
        if !self.has_hooks {
            return Ok(base);
        }
        let hooks = self.hooks.clone();
        hooks.active(cx, layer, time, base, self)
    }

    /// `PM.active({ ...L, on: true }, T)`: the track matte pass's reading of
    /// a matte source, which renders even when the source is switched off
    /// (its enclosing groups and time span still apply).
    pub fn active_forced_on(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        time: f64,
    ) -> JsResult<bool> {
        let base = self.active_base(cx, layer, time, true)?;
        if !self.has_hooks {
            return Ok(base);
        }
        let hooks = self.hooks.clone();
        hooks.active(cx, layer, time, base, self)
    }

    fn active_base(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        time: f64,
        forced_on: bool,
    ) -> JsResult<bool> {
        if let Some(l) = layer
            && node::truthy(node::member(Some(l), "group"))
        {
            for group in self.group_ancestors(cx, l)? {
                if !self.on(cx, Some(group), time)? {
                    return Ok(false);
                }
            }
        }
        let start = node::to_number(node::member(layer, "from"));
        let duration = node::to_number(node::member(layer, "dur"));
        if !(forced_on || self.on(cx, layer, time)?)
            || !start.is_finite()
            || !duration.is_finite()
            || duration <= 0.0
            || !time.is_finite()
        {
            return Ok(false);
        }
        if node::is_str(node::member(layer, "type"), "group") {
            return Ok(true);
        }
        if let Some(layer) = layer
            && crate::cut_transition::overlap(cx.root(), layer, cx.layers(), time).is_some()
        {
            return Ok(true);
        }
        let end = start + duration;
        if time < start - 1e-6 {
            return Ok(false);
        }
        let comp_end = cx.duration();
        Ok(time < end - 1e-6
            || (comp_end.is_finite()
                && (time - comp_end).abs() <= 1e-6
                && (end - comp_end).abs() <= 1e-6))
    }

    /// `PM.resolveContent(L, T)`: `{ ...L.d }` with every declared content
    /// channel (and `fontAxis.*` on text) evaluated.
    pub fn resolve_content(&mut self, cx: &Comp<'_>, layer: &Node, time: f64) -> JsResult<Content> {
        self.resolve_content_with(cx, layer, time, false)
    }

    /// [`Self::resolve_content`] for drawing: a shape's editable `paths` are
    /// left out (a shape draws them from their path channels; copying them
    /// was a deep copy of every vertex on every frame).
    pub fn resolve_drawn_content(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        time: f64,
    ) -> JsResult<Content> {
        self.resolve_content_with(cx, layer, time, true)
    }

    fn resolve_content_with(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        time: f64,
        drawn: bool,
    ) -> JsResult<Content> {
        let d = node::get_checked(Some(layer), b"d")?;
        let mut content = Content::new();
        let ty = node::to_js_string(node::member(Some(layer), "type"));
        let fields = address::content_fields(ty.as_bytes());
        let is_text = ty.as_bytes() == b"text";
        let skip_paths = drawn && ty.as_bytes() == b"shape";
        if let Got::Node(d) = &d
            && !node::is_nullish(Some(d))
        {
            if let pm_model::NodeKind::Object(map) = d.kind()
                && !map.keys().any(|k| node::array_index(k.as_bytes()).is_some())
            {
                for (key, value) in map.iter() {
                    if skip_paths && key.as_bytes() == b"paths" {
                        continue;
                    }
                    let declared = fields.iter().any(|f| f.as_bytes() == key.as_bytes())
                        || (is_text && address::is_font_axis_key(key.as_bytes()));
                    let resolved = if declared && node::is_property(Some(value)) {
                        let path = concat_key("c.", key);
                        self.ev_p(cx, Some(layer), Some(value), time, &path)?
                    } else {
                        Got::Node(value).to_js()
                    };
                    content.insert(key.clone(), resolved);
                }
            } else {
                let sources = node::entries(d);
                for (key, value) in &sources {
                    if skip_paths && key.as_bytes() == b"paths" {
                        continue;
                    }
                    let declared = fields.iter().any(|f| f.as_bytes() == key.as_bytes())
                        || (is_text && address::is_font_axis_key(key.as_bytes()));
                    let resolved = if declared && node::is_property(value.node()) {
                        let path = concat_key("c.", key);
                        self.ev_p(cx, Some(layer), value.node(), time, &path)?
                    } else {
                        value.to_js()
                    };
                    content.insert(key.clone(), resolved);
                }
            }
        }
        if self.has_hooks {
            let hooks = self.hooks.clone();
            hooks.resolve_content(cx, layer, time, &mut content, self)?;
        }
        Ok(content)
    }

    /// `PM.findProp(L, key)`.
    pub fn find_prop<'d>(&self, layer: &'d Node, key: &JsString) -> JsResult<Got<'d>> {
        address::find_prop(layer, key)
    }

    /// `PM.allProps(L)`, with extension labels from the hooks.
    pub fn all_props<'d>(&self, layer: &'d Node) -> JsResult<Vec<PropEntry<'d>>> {
        address::all_props(layer, &HookLabels(self.hooks.as_ref()))
    }

    // ── by id ────────────────────────────────────────────────────────────

    /// The id of an address, interning it on first use.
    pub fn intern(&mut self, address: PropAddress) -> PropId {
        if let Some(&id) = self.ids.get(&address) {
            return id;
        }
        let slot = Slot {
            address: Arc::new(address.clone()),
            state: None,
            live: true,
        };
        let id = match self.free.pop() {
            Some(i) => {
                self.slots[i as usize] = slot;
                PropId(i)
            }
            None => {
                self.slots.push(slot);
                PropId((self.slots.len() - 1) as u32)
            }
        };
        self.ids.insert(address, id);
        id
    }

    /// The address of an id.
    pub fn address(&self, id: PropId) -> Option<&PropAddress> {
        self.slots
            .get(id.0 as usize)
            .filter(|s| s.live)
            .map(|s| s.address.as_ref())
    }

    /// Releases an id; it may be reused by a later [`Evaluator::intern`].
    pub fn release(&mut self, id: PropId) {
        if let Some(slot) = self.slots.get_mut(id.0 as usize)
            && slot.live
        {
            slot.live = false;
            slot.state = None;
            self.ids.remove(slot.address.as_ref());
            self.free.push(id.0);
        }
    }

    /// The number of live ids.
    pub fn interned(&self) -> usize {
        self.ids.len()
    }

    /// Evaluates an interned id at composition time `T` (seconds).
    pub fn ev_id(&mut self, doc: &Document, id: PropId, time: f64) -> JsResult<JsValue> {
        self.ev_id_in(doc, id, time, &mut Resolved::default())
    }

    fn ev_id_in<'d>(
        &mut self,
        doc: &'d Document,
        id: PropId,
        time: f64,
        resolved: &mut Resolved<'d>,
    ) -> JsResult<JsValue> {
        self.observe(doc);
        let revision = doc.revision();
        let index = id.0 as usize;
        let Some(slot) = self.slots.get(index).filter(|s| s.live) else {
            return Ok(JsValue::Undefined);
        };
        let time_bits = time.to_bits();
        if let Some(state) = &slot.state
            && state.validated == revision
        {
            if let Some((t, value)) = &state.memo
                && *t == time_bits
            {
                self.stats.memo_hits += 1;
                return value.clone();
            }
            match &state.plan {
                Plan::Const(value) => return value.clone(),
                Plan::Temporal { track, first } => {
                    let tl = time - state.from;
                    let value = if tl.is_finite() {
                        Ok(track.value(tl))
                    } else {
                        Ok(first.clone())
                    };
                    let state = self.slots[index].state.as_mut().expect("state");
                    state.memo = Some((time_bits, value.clone()));
                    return value;
                }
                Plan::Expression(plan) => {
                    // A bound numeric plan reads only time/local time/base.
                    // With no outstanding errors, it needs no layer, scope,
                    // channel string or context construction on a warm frame.
                    if self.errors.is_empty()
                        && let Some(n) = plan.scalar(state.from, time)
                    {
                        let value = Ok(JsValue::Number(n));
                        self.slots[index].state.as_mut().expect("state").memo =
                            Some((time_bits, value.clone()));
                        return value;
                    }
                    // At the same document revision, the slot's resolved layer
                    // position and compiled plan are already proven. Resolve the
                    // composition once for the batch, without revalidating every
                    // channel's node paths, id strings and source again.
                    let plan = plan.clone();
                    let position = state.position;
                    let from = state.from;
                    let address = self.slots[index].address.clone();
                    let entry = self.resolve_batch_comp(doc, &address.comp, resolved);
                    let value = match &resolved.0[entry].1 {
                        Some((cx, _)) => cx.layers().get(position).map(|layer| {
                            self.eval_expression_plan(cx, layer, &address, plan, from, time)
                        }),
                        None => Some(Ok(JsValue::Undefined)),
                    };
                    // The revision proves the position; should it not hold,
                    // revalidate below instead of trusting it.
                    if let Some(value) = value {
                        self.slots[index].state.as_mut().expect("state").memo =
                            Some((time_bits, value.clone()));
                        return value;
                    }
                }
                Plan::Live { .. } => {}
            }
        }
        let value = self.ev_slot_slow(doc, index, time, resolved);
        if let Some(state) = self.slots[index].state.as_mut() {
            state.memo = Some((time_bits, value.clone()));
        }
        value
    }

    /// Evaluates an interned id at a tick of its composition's grid. The tick
    /// becomes the document's own float seconds ([`Comp::seconds_at`]), so a
    /// frame-aligned tick evaluates exactly where the legacy evaluator does.
    pub fn ev_id_ticks(
        &mut self,
        doc: &Document,
        id: PropId,
        ticks: pm_time::Tick,
    ) -> JsResult<JsValue> {
        let Some(address) = self.address(id) else {
            return Ok(JsValue::Undefined);
        };
        let seconds = match Comp::resolve(doc, &address.comp.to_string_lossy()) {
            Ok(cx) => cx.seconds_at(ticks),
            Err(_) => pm_time::seconds_from_ticks(ticks),
        };
        self.ev_id(doc, id, seconds)
    }

    /// Evaluates many ids at one time into `out` (numbers) and `kinds`.
    ///
    /// # Panics
    ///
    /// Panics if `out` or `kinds` is shorter than `ids`.
    pub fn ev_batch(
        &mut self,
        doc: &Document,
        ids: &[PropId],
        time: f64,
        out: &mut [f64],
        kinds: &mut [ValueKind],
    ) {
        assert!(out.len() >= ids.len() && kinds.len() >= ids.len());
        let mut resolved = Resolved::default();
        for (i, &id) in ids.iter().enumerate() {
            match self.ev_id_in(doc, id, time, &mut resolved) {
                Ok(JsValue::Number(n)) => {
                    out[i] = n;
                    kinds[i] = ValueKind::Number;
                }
                Ok(_) => {
                    out[i] = f64::NAN;
                    kinds[i] = ValueKind::Other;
                }
                Err(_) => {
                    out[i] = f64::NAN;
                    kinds[i] = ValueKind::Threw;
                }
            }
        }
    }

    fn resolve_batch_comp<'d>(
        &mut self,
        doc: &'d Document,
        comp: &JsString,
        resolved: &mut Resolved<'d>,
    ) -> usize {
        match resolved.0.iter().position(|(id, _)| id == comp) {
            Some(i) => i,
            None => {
                let resolved_comp = Comp::resolve(doc, &comp.to_string_lossy()).ok().map(|cx| {
                    let index = self.layer_index(&cx);
                    (cx, index)
                });
                resolved.0.push((comp.clone(), resolved_comp));
                resolved.0.len() - 1
            }
        }
    }

    /// Revalidates (or plans) a slot at the current revision and evaluates.
    fn ev_slot_slow<'d>(
        &mut self,
        doc: &'d Document,
        index: usize,
        time: f64,
        resolved: &mut Resolved<'d>,
    ) -> JsResult<JsValue> {
        let revision = doc.revision();
        let address = self.slots[index].address.clone();
        let entry = self.resolve_batch_comp(doc, &address.comp, resolved);
        let Some((cx, layer_index)) = &resolved.0[entry].1 else {
            self.slots[index].state = None;
            return Ok(JsValue::Undefined);
        };
        let mut layers = cx.layers();
        // An edit outside the layer list preserves every validated address,
        // owner, base and local-time offset in that list. No id/property walk
        // is needed just to revise a parameter at the project root.
        let stable_layers = self.slots[index].state.as_ref().is_some_and(|state| {
            state.unique
                && state.at_root == cx.at_root()
                && state.validated <= revision
                && state.position < layers.len()
                && cx.layers_node().is_some_and(|n| n.rev() <= state.validated)
        });
        let mut found = if stable_layers {
            Some((
                self.slots[index].state.as_ref().expect("stable").position,
                false,
            ))
        } else {
            layer_index.strings.get(&address.layer).copied()
        };
        // A changed list uses the shared current index and verifies its id.
        let mut id_node = if stable_layers {
            None
        } else {
            found.and_then(|(pos, _)| node::member(layers.get(pos), "id"))
        };
        // The index belongs to this `layers` node (see `layer_index`), so the
        // layer at `pos` has the addressed id. Check anyway: a caller that
        // breaks the one-document contract gets a rebuilt index, not another
        // layer's answer.
        if !stable_layers
            && found.is_some()
            && node::string(id_node).is_none_or(|s| *s != address.layer)
        {
            self.stats.stale_indexes += 1;
            let rebuilt = self.build_layer_index(cx);
            found = rebuilt.strings.get(&address.layer).copied();
            if let Some((_, slot_index)) = resolved.0[entry].1.as_mut() {
                *slot_index = rebuilt;
            }
            let Some((cx, _)) = &resolved.0[entry].1 else {
                unreachable!("resolved above");
            };
            layers = cx.layers();
            id_node = found.and_then(|(pos, _)| node::member(layers.get(pos), "id"));
        }
        let Some((cx, _)) = &resolved.0[entry].1 else {
            unreachable!("resolved above");
        };
        let Some((pos, duplicated)) = found else {
            self.slots[index].state = None;
            return Ok(JsValue::Undefined);
        };
        let layer = &layers[pos];
        let unique = !duplicated;
        let at_root = cx.at_root();

        // Keep the previous plan when the inputs provably did not change.
        let keep = match &self.slots[index].state {
            Some(state) if state.validated <= revision => {
                // Unique now and then: the same logical layer (see the module
                // documentation).
                let same_layer = unique
                    && state.unique
                    && state.at_root == at_root
                    && (stable_layers
                        || layer.rev() <= state.validated
                        || id_node.is_some_and(|n| n.rev() <= state.validated));
                let unchanged = same_layer
                    && (layer.rev() <= state.validated
                        || match &address.via {
                            Via::Channel => {
                                node::member(node::member(Some(layer), "p"), &key_str(&address.key))
                                    .is_some_and(|n| n.rev() <= state.validated)
                            }
                            Via::Member(path) => {
                                member_path(layer, path).is_some_and(|n| n.rev() <= state.validated)
                            }
                            Via::Find => false,
                        });
                let expression = matches!(
                    state.plan,
                    Plan::Live { expression: true } | Plan::Expression(_)
                );
                if unchanged {
                    let from = if layer.rev() <= state.validated {
                        state.from
                    } else {
                        node::to_number(node::member(Some(layer), "from"))
                    };
                    let same_from = from.to_bits() == state.from.to_bits();
                    match &state.plan {
                        Plan::Expression(plan) if cx.root().rev() > state.validated => {
                            if plan.bound
                                && layer.rev() <= state.validated
                                && pos == state.position
                                && plan
                                    .compiled
                                    .as_ref()
                                    .is_some_and(|c| c.binding_is_layer_local())
                            {
                                Some((same_from, from, None))
                            } else if plan.bound {
                                let fps = cx.expression_fps();
                                let value = JsValue::Undefined;
                                let context = ExprContext {
                                    t: 0.0,
                                    time: 0.0,
                                    fps: &fps,
                                    frame: None,
                                    value: &value,
                                    layer: Some(layer),
                                    comp: cx,
                                    channel: &address.key,
                                    idx: if plan.source.as_ref().is_some_and(|s| s.needs_idx()) {
                                        pos as f64
                                    } else {
                                        0.0
                                    },
                                };
                                if plan
                                    .compiled
                                    .as_ref()
                                    .and_then(|c| c.binding_matches(&context))
                                    == Some(true)
                                {
                                    Some((same_from, from, None))
                                } else {
                                    let bound = plan.source.as_ref().and_then(|s| s.bind(&context));
                                    let rebound = ExpressionPlan {
                                        compiled: bound.clone().or_else(|| plan.source.clone()),
                                        source: plan.source.clone(),
                                        bound: bound.is_some(),
                                        value: plan.value.clone(),
                                        track: plan.track.clone(),
                                    };
                                    Some((false, from, Some(rebound)))
                                }
                            } else {
                                // No fixed binding exists. Keep the immutable source;
                                // unknown document reads invalidate its last answer.
                                Some((false, from, None))
                            }
                        }
                        Plan::Live { expression: true } if cx.root().rev() > state.validated => {
                            None
                        }
                        _ => Some((
                            !expression || cx.root().rev() <= state.validated,
                            from,
                            None,
                        ))
                        .map(|(memo, from, plan)| (memo && same_from, from, plan)),
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        match keep {
            Some((memo_ok, from, rebound)) => {
                if rebound.is_some() {
                    self.stats.plans += 1;
                }
                self.stats.reused += 1;
                let state = self.slots[index].state.as_mut().expect("state");
                state.validated = revision;
                state.position = pos;
                state.unique = unique;
                state.from = from;
                if let Some(plan) = rebound {
                    state.plan = Plan::Expression(plan);
                }
                if !memo_ok {
                    state.memo = None;
                }
            }
            None => {
                self.stats.plans += 1;
                let (plan, from) = self.plan(cx, layer, &address, pos);
                self.slots[index].state = Some(SlotState {
                    validated: revision,
                    position: pos,
                    unique,
                    at_root,
                    plan,
                    from,
                    memo: None,
                });
            }
        }
        let state = self.slots[index].state.as_ref().expect("planned");
        if let Some((t, value)) = &state.memo
            && *t == time.to_bits()
        {
            self.stats.memo_hits += 1;
            return value.clone();
        }
        match &state.plan {
            Plan::Const(value) => value.clone(),
            Plan::Temporal { track, first } => {
                let tl = time - state.from;
                Ok(if tl.is_finite() {
                    track.value(tl)
                } else {
                    first.clone()
                })
            }
            Plan::Expression(plan) => {
                // Revalidation must retain the numeric execution path too:
                // a drag revises the document on every evaluated frame.
                if self.errors.is_empty()
                    && let Some(n) = plan.scalar(state.from, time)
                {
                    return Ok(JsValue::Number(n));
                }
                let plan = plan.clone();
                let from = state.from;
                self.eval_expression_plan(cx, layer, &address, plan, from, time)
            }
            Plan::Live { .. } => self.ev_address(cx, layer, &address, time),
        }
    }

    fn eval_expression_plan(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        address: &PropAddress,
        plan: ExpressionPlan,
        from: f64,
        time: f64,
    ) -> JsResult<JsValue> {
        let tl = time - from;
        // A keyed base's prepared track answers finite times; the scalar plan
        // then needs no node either. Errors elsewhere in the document only
        // mean this channel's own entry must be cleared like `evaluate` does.
        if let Some(n) = plan.scalar(from, time) {
            self.clear_error(cx, Some(layer), &address.key);
            return Ok(JsValue::Number(n));
        }
        let track = plan
            .track
            .as_ref()
            .filter(|_| tl.is_finite())
            .map(|track| track.value(tl));
        let value = match (plan.value, track) {
            (Some(value), _) => value,
            (None, Some(value)) => value,
            (None, None) => {
                let prop = match &address.via {
                    Via::Channel => {
                        node::member(node::member(Some(layer), "p"), &key_str(&address.key))
                    }
                    Via::Member(path) => member_path(layer, path),
                    Via::Find => address::find_prop(layer, &address.key)?.node(),
                };
                self.eval_keyframes(
                    node::member(prop, "kf"),
                    tl,
                    interpolates_color(address.key.as_bytes()),
                )?
            }
        };
        self.eval_compiled(
            cx,
            Some(layer),
            plan.compiled.as_deref(),
            value,
            tl,
            time,
            &address.key,
        )
    }

    /// Evaluates an address on its nodes, uncached.
    fn ev_address(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        address: &PropAddress,
        time: f64,
    ) -> JsResult<JsValue> {
        match &address.via {
            Via::Channel => self.ev(cx, Some(layer), &address.key, time),
            Via::Find => {
                let prop = address::find_prop(layer, &address.key)?;
                self.ev_p(cx, Some(layer), prop.node(), time, &address.key)
            }
            Via::Member(path) => {
                let prop = member_path(layer, path);
                self.ev_p(cx, Some(layer), prop, time, &address.key)
            }
        }
    }

    /// Decides how an address evaluates at this revision.
    fn plan(
        &mut self,
        cx: &Comp<'_>,
        layer: &Node,
        address: &PropAddress,
        position: usize,
    ) -> (Plan, f64) {
        let from = node::to_number(node::member(Some(layer), "from"));
        if self.hooks.overrides_channels() {
            return (Plan::Live { expression: true }, from);
        }
        // The property, with ev's and evP's own answers for missing ones.
        let prop: Got<'_> = match &address.via {
            Via::Channel => {
                let p = node::member(Some(layer), "p");
                match p {
                    Some(p) if !node::is_nullish(Some(p)) => node::get(p, address.key.as_bytes()),
                    _ => return (Plan::Live { expression: false }, from),
                }
            }
            Via::Find => match address::find_prop(layer, &address.key) {
                Ok(p) => p,
                Err(e) => return (Plan::Const(Err(e)), from),
            },
            Via::Member(path) => member_path(layer, path).map_or(Got::Undefined, Got::Node),
        };
        let missing = match &address.via {
            Via::Channel => !prop.truthy(),
            _ => {
                !matches!(
                    prop.node().map(Node::kind),
                    Some(pm_model::NodeKind::Object(_) | pm_model::NodeKind::Array(_))
                ) || !prop.truthy()
            }
        };
        if missing {
            let value = if address.via == Via::Channel {
                JsValue::Number(0.0)
            } else {
                JsValue::Null
            };
            return (Plan::Const(Ok(value)), from);
        }
        // A computed value (a string's character) has no members.
        let Some(p) = prop.node() else {
            return (Plan::Const(Ok(JsValue::Undefined)), from);
        };
        let expr = node::get(p, b"expr");
        if expr.truthy() {
            // Retain the compiled source in the slot, including keyed bases:
            // a document with >256 unique sources must not churn the shared
            // source cache on every frame. The original keyframe evaluator
            // still answers nonempty tracks at the exact requested local time.
            let kf = node::member(Some(p), "kf");
            let keyed = node::array(kf).is_some_and(|keys| !keys.is_empty());
            // The same preparation `evalKfs` makes on every call; only a
            // temporal (numeric) track is kept. Other keys read their nodes.
            let track = if keyed {
                match PreparedTrack::prepare(kf) {
                    PreparedTrack::Temporal(track) => Some(track),
                    _ => None,
                }
            } else {
                None
            };
            let source = expr
                .node()
                .and_then(|n| node::string(Some(n)))
                .and_then(|source| self.compiled.get(self.expressions.as_deref(), source));
            let bound = source.as_ref().and_then(|compiled| {
                let fps = cx.expression_fps();
                let value = JsValue::Undefined;
                let context = ExprContext {
                    t: 0.0,
                    time: 0.0,
                    fps: &fps,
                    frame: None,
                    value: &value,
                    layer: Some(layer),
                    comp: cx,
                    channel: &address.key,
                    idx: if compiled.needs_idx() {
                        position as f64
                    } else {
                        0.0
                    },
                };
                compiled.bind(&context)
            });
            return (
                Plan::Expression(ExpressionPlan {
                    compiled: bound.clone().or_else(|| source.clone()),
                    bound: bound.is_some(),
                    source,
                    value: (!keyed).then(|| node::get(p, b"v").to_js()),
                    track,
                }),
                from,
            );
        }
        self.clear_error(cx, Some(layer), &address.key);
        if !kf_length_truthy(&prop) {
            return (Plan::Const(Ok(node::get(p, b"v").to_js())), from);
        }
        let kf = node::member(Some(p), "kf");
        match PreparedTrack::prepare(kf) {
            PreparedTrack::Null => (Plan::Const(Ok(JsValue::Null)), from),
            PreparedTrack::Temporal(track) => {
                let first = node::array(kf)
                    .and_then(|k| k.first())
                    .map_or(JsValue::Null, |k| {
                        node::get(k, b"v").to_js().or_nullish(JsValue::Null)
                    });
                (Plan::Temporal { track, first }, from)
            }
            _ => (Plan::Live { expression: false }, from),
        }
    }
}

fn key_str(key: &JsString) -> String {
    key.to_string_lossy()
}

/// `prefix + key` as a JavaScript string.
fn concat_key(prefix: &str, key: &JsString) -> JsString {
    match key.as_str() {
        Some(k) => JsString::from(format!("{prefix}{k}")),
        None => {
            let units: Vec<u16> = prefix.encode_utf16().chain(key.utf16_units()).collect();
            JsString::from_utf16_units(&units)
        }
    }
}

/// `L[m0][m1]…` through object members, `None` where one is missing.
fn member_path<'d>(layer: &'d Node, path: &[JsString]) -> Option<&'d Node> {
    let mut node = layer;
    for part in path {
        node = match node::get(node, part.as_bytes()) {
            Got::Node(n) => n,
            _ => return None,
        };
    }
    Some(node)
}

impl PropEval for Evaluator {
    fn ev_p(
        &mut self,
        cx: &Comp<'_>,
        layer: Option<&Node>,
        prop: Option<&Node>,
        time: f64,
        key: &JsString,
    ) -> JsResult<JsValue> {
        Evaluator::ev_p(self, cx, layer, prop, time, key)
    }
}
