//! The synchronous query context.
//!
//! [`QueryContext`] owns a [`pm_wasm::Engine`] used as a plain Rust library
//! (docs/gpui/engine-boundary.md, sections 2.3 and 5.2). The
//! [`DocumentStore`](crate::DocumentStore) feeds it every committed
//! transaction **before** it notifies subscribers, so a UI handler that runs
//! for revision *R* and then asks a question always gets an answer at *R*
//! (never at *R−1*, never at a later revision).
//!
//! The context never mutates the document by itself; it is a read mirror whose
//! tree is shared (copy-on-write) with the authoritative document.
//!
//! # What exists in `pm-wasm` and is wrapped here
//!
//! | Method | Engine query | Notes |
//! |---|---|---|
//! | [`QueryContext::layers`] | none (reads the tree) | the layers panel rows of a composition |
//! | [`QueryContext::evaluate`] | `ev` | one channel of `layer.p` (`opacity`, `position.x`, ...) at composition seconds; honours keyframes and expressions |
//! | [`QueryContext::world_opacity`] | `worldOpacity` | opacity multiplied through parents |
//! | [`QueryContext::local_matrix`], [`world_matrix`](QueryContext::world_matrix) | `localMatrix`, `worldMatrix` | 2D affine `[a, b, c, d, e, f]` |
//! | [`QueryContext::bounds`], [`group_bounds`](QueryContext::group_bounds) | `bounds`, `groupBounds` | `Bounds`; text, 3D models and fonts may answer *needs-X* instead |
//! | [`QueryContext::pick`] | `pick` | hit test in composition pixels, returns a layer **id** |
//! | [`QueryContext::query`] | any | raw JSON request/reply for everything else (`allProps`, `textLayout`, `hasKeyAt`, `edit.*` kernels, ...) |
//!
//! Not wrapped yet (TODO, tracked in `docs/gpui/core-api.md`): typed wrappers
//! for text layout/caret geometry (`textLayout`, `textRaster`), 3D object
//! boxes and cursor hits, the `edit.*` kernels (they return patches that
//! must become commands, never be applied directly), the interned
//! `intern`/`ev_id`/`ev_batch` fast path for drags, and 3D model preloading.
//! Fonts load through [`QueryContext::font_report`] and
//! [`QueryContext::add_fonts`]. Answers are not cached per revision/time yet
//! (section 5.2).
//!
//! Answers can be *conditional*: the engine replies `fonts`, `ink`, `models`,
//! `host`, or `unsupported` instead of a value when it lacks an input. These
//! are surfaced as [`QueryError::NeedsFonts`] etc. and must **not** be read as
//! "no layer".

use std::collections::{HashMap, HashSet};

use pm_eval::{
    bounds::NoHost,
    node,
    parenting::ParentSpace,
    space3d::{Mat4, multiply, translation},
};
use pm_model::consistency::ConsistencyHash;
use pm_model::json::{self, to_canonical_string};
use pm_model::{Document, Map, Node, Op, Value};
use pm_wasm::Engine;

use crate::model::{self, LayerInfo, LayerLoc};

/// Why a query had no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum QueryError {
    /// No layer has this id in the composition.
    LayerNotFound(String),
    /// No such composition.
    CompNotFound(String),
    /// The evaluator threw (`TypeError`-style); the message is the legacy
    /// JavaScript message.
    Thrown { kind: String, message: String },
    /// Text layout met fonts the mirror does not have yet; load them (see
    /// [`QueryContext::add_fonts`]) and ask again.
    NeedsFonts,
    /// Glyph outlines are needed for ink bounds; see
    /// [`QueryContext::enable_font_outlines`].
    NeedsInk,
    /// 3D models must be loaded first (`Engine::set_model`); ids attached.
    NeedsModels(Vec<String>),
    /// Only today's browser 3D runtime can answer (Phase 1 leftovers).
    NeedsHost,
    /// The engine cannot answer for this content (unloadable model, ...).
    Unsupported(String),
    /// A malformed request or reply.
    Error(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueryError::LayerNotFound(id) => write!(f, "No layer {id}"),
            QueryError::CompNotFound(id) => write!(f, "No composition {id}"),
            QueryError::Thrown { message, .. } => f.write_str(message),
            QueryError::NeedsFonts => f.write_str("Text layout needs fonts that are not loaded"),
            QueryError::NeedsInk => f.write_str("Ink bounds need glyph outlines"),
            QueryError::NeedsModels(ids) => write!(f, "3D models not loaded: {}", ids.join(", ")),
            QueryError::NeedsHost => f.write_str("Only the legacy 3D runtime can answer this"),
            QueryError::Unsupported(m) => write!(f, "Unsupported: {m}"),
            QueryError::Error(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for QueryError {}

/// Layer bounds (pm-eval `Bounds`) in the layer's **own plane**, before its
/// transform: map corners with [`QueryContext::world_matrix`] to get
/// composition pixels (the old viewer did the same with `GL.bounds`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub w: f64,
    pub h: f64,
    /// Anchor point, in the same plane.
    pub ax: f64,
    pub ay: f64,
}

/// Options of [`QueryContext::pick`].
#[derive(Clone, Debug, Default)]
pub struct PickOptions {
    /// Hit locked layers too (the old selection tool skipped them).
    pub include_locked: bool,
    /// Restrict picking to descendants of this focused group layer.
    pub focus_group: Option<String>,
}

/// A frozen answer to "what is under the pointer".
#[derive(Clone, Debug, PartialEq)]
pub struct PickHit {
    /// Stable id of the hit layer; `None` when nothing was hit.
    pub layer_id: Option<String>,
    /// The revision the answer was computed at (declare it with the overlay
    /// that uses it, section 5.2: never mix revisions).
    pub revision: u64,
}

/// Evaluates one viewport frame against a single composition and layer index.
/// The scope shares transform and expression work between all of its items.
pub struct ViewportQueries<'a, 'd> {
    scope: pm_eval::Scope<'a, 'd>,
    document: &'d Document,
    time: f64,
    indices: HashMap<&'d str, usize>,
    locked: Option<HashSet<&'d str>>,
    group_spaces: HashMap<(Vec<*const Node>, Option<ParentSpace>), Mat4>,
    host_queries: Option<QueryContext>,
}

impl<'a, 'd> ViewportQueries<'a, 'd> {
    pub fn with_open<R>(
        document: &'d Document,
        time: f64,
        build: impl FnOnce(&mut ViewportQueries<'_, 'd>) -> R,
    ) -> Result<R, QueryError> {
        let comp_id = document
            .root()
            .and_then(model::render_comp_id)
            .unwrap_or_default();
        let comp = pm_eval::Comp::resolve(document, &comp_id)
            .map_err(|_| QueryError::CompNotFound(comp_id))?;
        let mut ev = pm_eval::Evaluator::new()
            .with_expressions(std::sync::Arc::new(pm_wasm::expr::PmExpressions));
        let mut scope = pm_eval::Scope::open(&mut ev, &comp);
        scope.memoize_transforms();
        let mut indices = HashMap::with_capacity(comp.layers().len());
        for (index, layer) in comp.layers().iter().enumerate() {
            if let Some(id) = layer.get("id").and_then(model::str_of) {
                indices.entry(id).or_insert(index);
            }
        }
        Ok(build(&mut ViewportQueries {
            scope,
            document,
            time,
            indices,
            locked: None,
            group_spaces: HashMap::new(),
            host_queries: None,
        }))
    }

    pub fn layer(&self, id: &str) -> Option<(usize, &'d Node)> {
        let index = *self.indices.get(id)?;
        Some((index, &self.scope.layers()[index]))
    }

    pub fn active_plane(&mut self, layer: &'d Node) -> bool {
        // Spans give a cheap rejection before walking the group graph. Keep
        // paired cuts and the composition endpoint in the evaluator.
        !pm_eval::evaluator::outside_layer_span(layer, self.time)
            && self.scope.is_3d_layer(layer).unwrap_or(false)
            && self.scope.active(layer, self.time).unwrap_or(false)
    }

    pub fn plane_worlds(&mut self, layer: &'d Node) -> Option<(Mat4, Mat4)> {
        let t = self.time;
        if node::truthy(layer.get("parent")) {
            return Some((
                self.scope.world3d(layer, t, false).ok()?,
                self.scope.world3d(layer, t, true).ok()?,
            ));
        }
        // Without a transform parent the full parent matrix depends only on
        // the actual group chain and the units the layer recorded for it. Key
        // by the whole chain to preserve cycles and duplicate-id behavior in
        // the evaluator's group walk.
        let groups: Vec<_> = self
            .scope
            .group_ancestors(layer)
            .ok()?
            .into_iter()
            .map(std::ptr::from_ref)
            .collect();
        let key = (groups, ParentSpace::of_group(layer));
        let parent = match self.group_spaces.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                *entry.insert(self.scope.parent3d(layer, t, None).ok()?)
            }
        };
        let local = self.scope.local3d(layer, t).ok()?;
        let z = if node::truthy(layer.get("threeD")) {
            self.scope.value3d(layer, "position.z", t, 0.).ok()?
        } else {
            0.
        };
        Some((
            multiply(&parent, &local),
            multiply(&parent, &translation(0., 0., z)),
        ))
    }

    pub fn channels(&mut self, layer: &'d Node, keys: [&str; 3], default: f64) -> [f64; 3] {
        keys.map(|key| match self.scope.channel(layer, key, self.time) {
            Ok(pm_eval::JsValue::Number(value)) => value,
            _ => default,
        })
    }

    /// Default bounds for the standalone viewport. Queries requiring the
    /// font registry or extension geometry retain the engine's host path.
    pub fn bounds(&mut self, index: usize, layer: &'d Node) -> Option<Bounds> {
        let kind = layer.get("type").and_then(model::str_of);
        if matches!(kind, Some("text" | "captions" | "extension" | "group"))
            || pm_scene3d::layer_role(layer).is_some()
        {
            let queries = self
                .host_queries
                .get_or_insert_with(|| QueryContext::new(self.document));
            let comp = queries.open_comp();
            return bounds_of(
                queries
                    .layer_query_at("bounds", &comp, &comp, index, self.time, &[])
                    .ok()?,
            )
            .ok()
            .flatten();
        }
        let b = self
            .scope
            .bounds_with_measure(layer, self.time, &mut None, &mut NoHost)
            .ok()??;
        Some(Bounds {
            x0: b.x0,
            y0: b.y0,
            x1: b.x1,
            y1: b.y1,
            w: b.w,
            h: b.h,
            ax: b.ax,
            ay: b.ay,
        })
    }

    pub fn locked(&mut self, id: &str) -> bool {
        self.locked
            .get_or_insert_with(|| viewport_locks(self.scope.layers()))
            .contains(id)
    }
}

// Layer-panel locking uses the first group with a matching id.
fn viewport_locks(layers: &[Node]) -> HashSet<&str> {
    let groups = model::GroupLocks::new(layers);
    layers
        .iter()
        .filter_map(|layer| {
            let id = layer.get("id").and_then(model::str_of)?;
            groups.locked(layer, id).then_some(id)
        })
        .collect()
}

/// The box an imported model's import recorded for asset `id`: its least and
/// greatest corner.
pub(crate) fn model_box(root: &Node, id: &str) -> Option<([f64; 3], [f64; 3])> {
    use pm_scene3d::geometry::{AssetGeometry, RetainedAssets};
    let record = pm_scene3d::from_model(&root.get("assets")?.get(id)?.to_value()).ok()?;
    let b = RetainedAssets.bounds(id, &record, 0.).ok()?;
    Some((b.min, b.max))
}

/// The synchronous query facade. See the module documentation.
pub struct QueryContext {
    engine: Engine,
    layer_indices: HashMap<Option<String>, HashMap<String, usize>>,
    /// Whether a composition holds any layer marked `threeD`, at a revision:
    /// `(revision, composition, marked)`. See [`QueryContext::is_3d_layer`].
    marked_3d: Option<(u64, String, bool)>,
}

impl QueryContext {
    /// A context at `document`'s revision, sharing its tree.
    pub fn new(document: &Document) -> QueryContext {
        let mut engine = Engine::new();
        engine.adopt_document(document.clone(), ConsistencyHash::default());
        QueryContext {
            engine,
            layer_indices: HashMap::new(),
            marked_3d: None,
        }
    }

    /// Follows a committed transaction. `base` must be the revision this
    /// context is at; on any mismatch the mirror is replaced from `current`
    /// (a resync, never a silent divergence).
    pub(crate) fn apply(&mut self, ops: &[Op], base: u64, revision: u64, current: &Document) {
        let ok = self.engine.revision() == base
            && pm_model::binary::encode(ops)
                .ok()
                .is_some_and(|body| self.engine.apply(&body, base, revision).is_ok());
        if ok {
            if model::changes_layer_index(ops, false) {
                self.layer_indices.clear();
            }
        } else {
            self.resync(current);
        }
    }

    pub(crate) fn resync(&mut self, document: &Document) {
        self.layer_indices.clear();
        self.engine
            .adopt_document(document.clone(), ConsistencyHash::default());
    }

    /// Equals the store's current revision.
    pub fn revision(&self) -> u64 {
        self.engine.revision()
    }

    pub fn document(&self) -> &Document {
        self.engine.document()
    }

    /// Turns on glyph outlines for ink bounds; `false` when already on.
    pub fn enable_font_outlines(&mut self) -> bool {
        let enabled = !self.engine.font_outlines();
        self.engine.set_font_outlines(true);
        enabled
    }

    /// JSON `{misses, pending}`: the fonts the last text question lacked.
    pub fn font_report(&mut self) -> String {
        self.engine.font_report()
    }

    /// Adds resolver `answers` (JSON) and the faces they name.
    pub fn add_fonts(
        &mut self,
        answers: &[u8],
        faces: impl IntoIterator<Item = (String, u32, pm_text::font::FontBytes)>,
    ) -> Result<(), String> {
        self.engine.add_font_answers(answers)?;
        // The registry serves whole font files: each face is read at its own
        // index (a collection's Bold, not its first face).
        for (blob, index, bytes) in faces {
            self.engine.add_whole_font_bytes(&blob, index, bytes);
        }
        Ok(())
    }

    fn root(&self) -> Option<&Node> {
        self.engine.document().root()
    }

    /// The layers panel rows of composition `comp_id` (`None`: the open one),
    /// top of the stack first, at the mirror's revision.
    pub fn layers(&self, comp_id: Option<&str>) -> Vec<LayerInfo> {
        self.root()
            .map(|root| model::list_layers(root, comp_id))
            .unwrap_or_default()
    }

    /// Several channels of one layer at composition time `t` (seconds).
    pub fn values(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        channels: &[&str],
        t: f64,
    ) -> Vec<Result<Value, QueryError>> {
        channels
            .iter()
            .map(|c| self.evaluate(comp_id, layer_id, c, t))
            .collect()
    }

    fn resolve(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
    ) -> Result<(String, usize), QueryError> {
        let root = self
            .engine
            .document()
            .root()
            .ok_or_else(|| QueryError::Error("no document".into()))?;
        let comp = comp_id
            .map(str::to_owned)
            .or_else(|| model::open_comp_id(root));
        let indices = match self.layer_indices.entry(comp.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let node = model::comp_node(root, comp.as_deref())
                    .ok_or_else(|| QueryError::CompNotFound(comp.clone().unwrap_or_default()))?;
                entry.insert(model::layer_positions(node))
            }
        };
        let index = *indices
            .get(layer_id)
            .ok_or_else(|| QueryError::LayerNotFound(layer_id.to_owned()))?;
        Ok((comp.unwrap_or_default(), index))
    }

    fn open_comp(&self) -> String {
        self.root()
            .and_then(model::open_comp_id)
            .unwrap_or_default()
    }

    // ── raw ────────────────────────────────────────────────────────────────

    /// One raw `pm-wasm` query (`{"op": ..., "comp": ..., "t": ...}`).
    /// Returns the `ok` value with special numbers (`NaN`, `±Infinity`, `-0`)
    /// revived, or the typed reason there was no answer.
    pub fn query(&mut self, request: &Value) -> Result<Value, QueryError> {
        // Callers name a root-level composition "" (no compId); the engine
        // addresses it by the project id.
        let mut request = request.clone();
        if let (Some(id), Value::Object(map)) =
            (self.root().and_then(model::render_comp_id), &mut request)
        {
            for key in ["comp", "open"] {
                if map.get(key).and_then(Value::as_str) == Some("") {
                    map.insert(key, Value::from(id.as_str()));
                }
            }
        }
        let bytes = to_canonical_string(&request).into_bytes();
        let reply = self.engine.query(&bytes);
        let parsed = json::parse(&reply.text)
            .map_err(|e| QueryError::Error(format!("unreadable reply: {e}")))?;
        let Value::Object(map) = parsed else {
            return Err(QueryError::Error("unreadable reply".into()));
        };
        if let Some(ok) = map.get("ok") {
            return Ok(revive(ok.clone()));
        }
        if let Some(t) = map.get("throw") {
            return Err(QueryError::Thrown {
                kind: t.get("kind").and_then(Value::as_str).unwrap_or("").into(),
                message: t
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .into(),
            });
        }
        if map.get("fonts").is_some() {
            return Err(QueryError::NeedsFonts);
        }
        if map.get("ink").is_some() {
            return Err(QueryError::NeedsInk);
        }
        if let Some(models) = map.get("models").and_then(Value::as_array) {
            return Err(QueryError::NeedsModels(
                models
                    .iter()
                    .filter_map(|m| m.as_str().map(str::to_owned))
                    .collect(),
            ));
        }
        if map.get("host").is_some() {
            return Err(QueryError::NeedsHost);
        }
        if let Some(u) = map.get("unsupported") {
            return Err(QueryError::Unsupported(u.as_str().unwrap_or("").into()));
        }
        Err(QueryError::Error(
            map.get("error")
                .and_then(Value::as_str)
                .unwrap_or("unreadable reply")
                .to_owned(),
        ))
    }

    fn layer_query(
        &mut self,
        op: &str,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
        extra: &[(&str, Value)],
    ) -> Result<Value, QueryError> {
        let (comp, index) = self.resolve(comp_id, layer_id)?;
        self.layer_query_at(op, &comp, &self.open_comp(), index, t, extra)
    }

    fn layer_query_at(
        &mut self,
        op: &str,
        comp: &str,
        open: &str,
        index: usize,
        t: f64,
        extra: &[(&str, Value)],
    ) -> Result<Value, QueryError> {
        let mut m = Map::new();
        m.insert("op", Value::from(op));
        m.insert("open", Value::from(open));
        m.insert("comp", Value::from(comp));
        m.insert("layer", Value::Number(index as f64));
        m.insert("t", Value::Number(t));
        for (k, v) in extra {
            m.insert(*k, v.clone());
        }
        self.query(&Value::Object(m))
    }

    // ── values ─────────────────────────────────────────────────────────────

    /// One channel of the layer's `p` table at composition time `t` seconds
    /// (`PM.ev`). `comp_id` `None` is the open composition.
    pub fn evaluate(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        channel: &str,
        t: f64,
    ) -> Result<Value, QueryError> {
        self.layer_query("ev", comp_id, layer_id, t, &[("key", Value::from(channel))])
    }

    /// An addressed property (including effect parameters, shader uniforms and
    /// extension parameters) at composition time `t`. Unlike `evaluate`, this
    /// resolves outside `layer.p` and passes the stored channel to `PM.evP`,
    /// preserving its keyframes, expressions and collection values.
    pub fn evaluate_property(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        channel: &str,
        t: f64,
    ) -> Result<Value, QueryError> {
        let (comp, index) = self.resolve(comp_id, layer_id)?;
        let root = self.root().expect("resolved document");
        let layer = model::comp_node(root, (!comp.is_empty()).then_some(comp.as_str()))
            .and_then(|node| model::layers_of(node).nth(index))
            .ok_or_else(|| QueryError::LayerNotFound(layer_id.into()))?;
        let prop = pm_eval::address::find_prop(layer, &channel.into())
            .map_err(|e| QueryError::Error(format!("{e:?}")))?
            .node()
            .map(Node::to_value)
            .ok_or_else(|| QueryError::Error(format!("Missing property {channel}")))?;
        self.layer_query(
            "evP",
            comp_id,
            layer_id,
            t,
            &[("key", Value::from(channel)), ("prop", prop)],
        )
    }

    /// Opacity (percent) multiplied through the parent chain.
    pub fn world_opacity(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<f64, QueryError> {
        number(self.layer_query("worldOpacity", comp_id, layer_id, t, &[])?)
    }

    /// `PM.active`: inside its time range (with the shipped boundary
    /// tolerance) and switched on, its group ancestors included.
    pub fn active(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<bool, QueryError> {
        Ok(self.layer_query("active", comp_id, layer_id, t, &[])? == Value::Bool(true))
    }

    /// The 2D affine matrix `[a, b, c, d, e, f]` of the layer alone.
    pub fn local_matrix(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<[f64; 6], QueryError> {
        matrix6(self.layer_query("localMatrix", comp_id, layer_id, t, &[])?)
    }

    /// The layer's matrix including its parents.
    pub fn world_matrix(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<[f64; 6], QueryError> {
        matrix6(self.layer_query("worldMatrix", comp_id, layer_id, t, &[])?)
    }

    /// Whether the layer (or any enclosing group) is in 2.5D 3D mode.
    ///
    /// Only a layer or group of the same composition marked `threeD` makes a
    /// layer 3D, so a composition without one answers here (the viewer asks
    /// for every layer it snaps to at each pointer move).
    pub fn is_3d_layer(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<bool, QueryError> {
        let (comp, _) = self.resolve(comp_id, layer_id)?;
        let revision = self.engine.revision();
        let marked = match &self.marked_3d {
            Some((at, of, marked)) if *at == revision && *of == comp => *marked,
            _ => {
                let marked = self
                    .root()
                    .and_then(|root| model::comp_node(root, (!comp.is_empty()).then_some(&*comp)))
                    .is_some_and(|node| {
                        model::layers_of(node)
                            .any(|layer| layer.get("threeD").is_some_and(model::truthy))
                    });
                self.marked_3d = Some((revision, comp, marked));
                marked
            }
        };
        if !marked {
            return Ok(false);
        }
        Ok(self.layer_query("is3DLayer", comp_id, layer_id, t, &[])? == Value::Bool(true))
    }

    /// Column-major 3×3 perspective homography mapping layer pixels (or parent
    /// plane when `positioning` is true) to composition pixels.
    pub fn plane_matrix(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
        positioning: bool,
    ) -> Result<[f64; 9], QueryError> {
        matrix9(self.layer_query(
            "planeMatrix",
            comp_id,
            layer_id,
            t,
            &[("positioning", Value::Bool(positioning))],
        )?)
    }

    /// Column-major 4×4 3D world matrix of a layer in composition pixel space.
    pub fn world_3d(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
        positioning: bool,
    ) -> Result<[f64; 16], QueryError> {
        matrix16(self.layer_query(
            "world3D",
            comp_id,
            layer_id,
            t,
            &[("positioning", Value::Bool(positioning))],
        )?)
    }

    /// A text layer's caret geometry at `t` (`PM.textLayout` / raster.ts
    /// `textCaretLayout`): lines with UTF-16 caret boundaries in layer
    /// space. May answer *needs fonts*.
    pub fn text_layout(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<Value, QueryError> {
        self.layer_query("textLayout", comp_id, layer_id, t, &[])
    }

    /// How far typography anchoring shifts the layer's glyphs (`[x, y]`,
    /// layer space; zero without `fontAnchorBounds`). May need fonts.
    pub fn text_font_offset(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<[f64; 2], QueryError> {
        let v = self.layer_query("textFontOffset", comp_id, layer_id, t, &[])?;
        let n = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.);
        Ok([n("x"), n("y")])
    }

    // ── geometry ───────────────────────────────────────────────────────────

    /// The layer's bounds, or `None` when it has none at `t` (inactive or
    /// empty). May answer *needs fonts / ink / models*.
    pub fn bounds(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<Option<Bounds>, QueryError> {
        bounds_of(self.layer_query("bounds", comp_id, layer_id, t, &[])?)
    }

    /// [`Self::bounds`], with imported models not loaded here standing in as
    /// the boxes their imports recorded.
    pub fn bounds_with_boxes(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<Option<Bounds>, QueryError> {
        let ids = match self.bounds(comp_id, layer_id, t) {
            Err(QueryError::NeedsModels(ids)) => ids,
            answer => return answer,
        };
        let root = self.root().cloned();
        for id in &ids {
            let corners = root.as_ref().and_then(|root| model_box(root, id));
            let (kind, text) = match corners {
                Some((a, b)) => (
                    pm_wasm::geometry::ModelKind::Obj,
                    format!(
                        "v {} {} {}\nv {} {} {}\nf 1 2 1\n",
                        a[0], a[1], a[2], b[0], b[1], b[2]
                    ),
                ),
                None => (pm_wasm::geometry::ModelKind::Missing, String::new()),
            };
            self.engine
                .set_model(id, kind, text.as_bytes())
                .map_err(QueryError::Error)?;
        }
        let answer = self.bounds(comp_id, layer_id, t);
        // Other questions need the model itself.
        for id in &ids {
            self.engine.forget_model(id);
        }
        answer
    }

    /// Bounds of a group layer including its members.
    pub fn group_bounds(
        &mut self,
        comp_id: Option<&str>,
        layer_id: &str,
        t: f64,
    ) -> Result<Option<Bounds>, QueryError> {
        bounds_of(self.layer_query("groupBounds", comp_id, layer_id, t, &[])?)
    }

    /// Hit test at `(x, y)` composition pixels, time `t` seconds.
    ///
    /// The engine answers with a *layer index*; this binds it back to the
    /// stable id **inside the same call**, at the same revision, so a later
    /// reorder cannot make the answer point at the wrong layer.
    pub fn pick(
        &mut self,
        comp_id: Option<&str>,
        x: f64,
        y: f64,
        t: f64,
        options: &PickOptions,
    ) -> Result<PickHit, QueryError> {
        let root = self
            .root()
            .ok_or_else(|| QueryError::Error("no document".into()))?;
        let comp = comp_id
            .map(str::to_owned)
            .or_else(|| model::open_comp_id(root))
            .unwrap_or_default();
        let open = self.open_comp();
        let mut m = Map::new();
        m.insert("op", Value::from("pick"));
        m.insert("open", Value::from(open.as_str()));
        m.insert("comp", Value::from(comp.as_str()));
        m.insert("t", Value::Number(t));
        m.insert("x", Value::Number(x));
        m.insert("y", Value::Number(y));
        m.insert("includeLocked", Value::Bool(options.include_locked));
        if let Some(group) = &options.focus_group {
            m.insert("focusGroup", Value::from(group.as_str()));
        }
        let reply = self.query(&Value::Object(m))?;
        let revision = self.revision();
        let index = reply
            .as_array()
            .and_then(|a| a.first())
            .and_then(Value::as_f64)
            .filter(|i| *i >= 0.0)
            .map(|i| i as usize);
        let layer_id = index.and_then(|i| {
            let root = self.root()?;
            let comp_ref = (!comp.is_empty()).then_some(comp.as_str());
            let loc = LayerLoc {
                comp_id: comp_ref.map(str::to_owned),
                index: i,
            };
            model::layer_at(root, &loc)?
                .get("id")
                .and_then(model::str_of)
                .map(str::to_owned)
        });
        Ok(PickHit { layer_id, revision })
    }
}

/// Revives the marker objects `{"\u0000": "NaN" | "Infinity" | "-Infinity" |
/// "-0" | "undefined"}` that JSON cannot spell.
fn revive(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            if map.len() == 1
                && let Some(Value::String(s)) = map.get("\u{0}")
            {
                return match s.as_str() {
                    Some("NaN") => Value::Number(f64::NAN),
                    Some("Infinity") => Value::Number(f64::INFINITY),
                    Some("-Infinity") => Value::Number(f64::NEG_INFINITY),
                    Some("-0") => Value::Number(-0.0),
                    _ => Value::Null,
                };
            }
            Value::Object(map.into_iter().map(|(k, v)| (k, revive(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(revive).collect()),
        other => other,
    }
}

fn number(v: Value) -> Result<f64, QueryError> {
    v.as_f64()
        .ok_or_else(|| QueryError::Error("expected a number".into()))
}

fn matrix6(v: Value) -> Result<[f64; 6], QueryError> {
    let items = v
        .as_array()
        .filter(|a| a.len() == 6)
        .ok_or_else(|| QueryError::Error("expected a 6-number matrix".into()))?;
    let mut out = [0.0; 6];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item
            .as_f64()
            .ok_or_else(|| QueryError::Error("expected a 6-number matrix".into()))?;
    }
    Ok(out)
}

fn matrix9(v: Value) -> Result<[f64; 9], QueryError> {
    let items = v
        .as_array()
        .filter(|a| a.len() == 9)
        .ok_or_else(|| QueryError::Error("expected a 9-number matrix".into()))?;
    let mut out = [0.0; 9];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item
            .as_f64()
            .ok_or_else(|| QueryError::Error("expected a 9-number matrix".into()))?;
    }
    Ok(out)
}

fn matrix16(v: Value) -> Result<[f64; 16], QueryError> {
    let items = v
        .as_array()
        .filter(|a| a.len() == 16)
        .ok_or_else(|| QueryError::Error("expected a 16-number matrix".into()))?;
    let mut out = [0.0; 16];
    for (slot, item) in out.iter_mut().zip(items) {
        *slot = item
            .as_f64()
            .ok_or_else(|| QueryError::Error("expected a 16-number matrix".into()))?;
    }
    Ok(out)
}

fn bounds_of(v: Value) -> Result<Option<Bounds>, QueryError> {
    if v.is_null() {
        return Ok(None);
    }
    let get = |k: &str| {
        v.get(k)
            .and_then(Value::as_f64)
            .ok_or_else(|| QueryError::Error(format!("bounds reply lacks {k}")))
    };
    Ok(Some(Bounds {
        x0: get("x0")?,
        y0: get("y0")?,
        x1: get("x1")?,
        y1: get("y1")?,
        w: get("w")?,
        h: get("h")?,
        ax: get("ax")?,
        ay: get("ay")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_queries_follow_layer_reorders_and_resyncs() {
        let root = json::parse(
            r#"{"id":"project","layers":[
                {"id":"first","p":{"position.x":{"v":12,"kf":[]}}},
                {"id":"second","p":{"position.x":{"v":34,"kf":[]}}}
            ]}"#,
        )
        .unwrap();
        let mut current = Document::new(Some(root), 1);
        let mut queries = QueryContext::new(&current);
        let position = |q: &mut QueryContext| {
            q.evaluate(None, "first", "position.x", 0.)
                .unwrap()
                .as_f64()
        };
        assert_eq!(position(&mut queries), Some(12.));
        let order = Op::Order {
            path: vec!["layers".into()],
            ids: vec!["second".into(), "first".into()],
        };
        let ops = [order];
        current.apply_ops_at(&ops, 2).unwrap();
        queries.apply(&ops, 1, 2, &current);
        assert_eq!(position(&mut queries), Some(12.));
        let replacement = json::parse(
            r#"{"id":"project","layers":[{"id":"first","p":{"position.x":{"v":56,"kf":[]}}}]}"#,
        )
        .unwrap();
        queries.resync(&Document::new(Some(replacement), 3));
        assert_eq!(position(&mut queries), Some(56.));
    }
}
