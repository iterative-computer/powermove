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
use crate::expr::{CompiledExpression, ExprContext, ExpressionEngine, KeyedTracks, messages};
use crate::js_sem::{JsResult, JsValue};
use crate::keyframes::{PreparedTrack, interpolates_color};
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
    /// What `groupSpan` found in `layers`. It reads the layers' groups,
    /// types and times too, so it names the array it read
    /// ([`Evaluator::group_spans`]).
    groups: Option<crate::groups::GroupSpans>,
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
    indexes: HashMap<JsString, IndexEntry>,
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
            indexes: HashMap::new(),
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

    /// Drops every per-document cache.
    pub fn reset(&mut self) {
        self.indexes.clear();
        self.errors.clear();
        self.error_layers.clear();
        self.channel_memo.clear();
        self.tracks.clear();
    }

    pub(crate) fn camera_indices(&mut self, cx: &Comp<'_>) -> Option<&[usize]> {
        self.channel_memo.camera_indices(cx)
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


    /// `evalKfs(kf, t, interpolateColor)`.
    pub fn eval_keyframes(
        &mut self,
        kf: Option<&Node>,
        t: f64,
        interpolate_color: bool,
    ) -> JsResult<JsValue> {
        self.tracks
            .value(kf, t, interpolate_color, &mut self.springs)
    }

    /// Keeps what `ev` finds for the layers of `doc` from now until
    /// [`Evaluator::close_channel_memo`], and gives it back while `doc`'s
    /// edition is the same (`crate::channel_memo`): a renderer opens it
    /// around a frame's plan. Every answer is the one `ev` computes without
    /// it. The tracks read meanwhile stay prepared (`crate::track_cache`).
    pub fn open_channel_memo(&mut self, doc: &Document) {
        self.channel_memo.open(doc);
        self.tracks.begin_plan();
    }

    /// Stops consulting the memo (its entries stay for the same edition).
    pub fn close_channel_memo(&mut self) {
        self.channel_memo.close();
        self.tracks.end_plan();
    }

    /// Forgets the memo's entries.
    pub fn clear_channel_memo(&mut self) {
        self.channel_memo.clear();
    }

    /// The memo's hits and misses so far.
    pub fn channel_memo_stats(&self) -> (u64, u64) {
        (self.channel_memo.hits, self.channel_memo.misses)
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

    fn classify_prop(&mut self, layer: &Node, prop: &Node) -> crate::channel_memo::Found {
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
            return match self.tracks.prepared(kf) {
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
            return match self.tracks.prepared(kf) {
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
        // The expression's helpers read keys through the evaluator's tracks
        // and spring tables, which it holds while it runs.
        let tracks = KeyedTracks::new(
            std::mem::take(&mut self.tracks),
            std::mem::take(&mut self.springs),
        );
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
            tracks: &tracks,
        };
        let result = compiled.evaluate(&context);
        (self.tracks, self.springs) = tracks.into_inner();
        match result {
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
                groups: None,
            },
        );
        index
    }

    /// The composition's group spans, kept beside its layer index while
    /// its `layers` are the array they were read from.
    pub(crate) fn group_spans(&mut self, cx: &Comp<'_>) -> &mut crate::groups::GroupSpans {
        use crate::groups::GroupSpans;
        self.layer_index(cx);
        let entry = self
            .indexes
            .get_mut(cx.id())
            .expect("the index was just validated or built");
        let layers = cx.layers_node();
        if !entry
            .groups
            .as_ref()
            .is_some_and(|kept| kept.read_from(layers))
        {
            entry.groups = Some(GroupSpans::of(layers));
        }
        entry.groups.as_mut().expect("kept or read above")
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
    /// was a deep copy of every vertex on every frame). So is the `data` of a
    /// 3D scene layer, which the 3D pass reads from the document.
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
        let skipped: Option<&[u8]> = if drawn && ty.as_bytes() == b"shape" {
            Some(b"paths")
        } else if drawn && crate::parenting::Role3d::of(layer).is_some() {
            Some(b"data")
        } else {
            None
        };
        if let Got::Node(d) = &d
            && !node::is_nullish(Some(d))
        {
            if let pm_model::NodeKind::Object(map) = d.kind()
                && !map.keys().any(|k| node::array_index(k.as_bytes()).is_some())
            {
                for (key, value) in map.iter() {
                    if skipped == Some(key.as_bytes()) {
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
                    if skipped == Some(key.as_bytes()) {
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
