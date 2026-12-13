//! What [`Evaluator::ev`](crate::Evaluator::ev) found for a layer's channel,
//! kept across the frames of one unchanged document (docs/engine/perf.md,
//! "Channel memo").
//!
//! `PM.ev(L, key, T)` reads `L.p`, `L.p[key]`, its `expr`, its `kf` and its
//! length, `L.from`, and prepares the keyframe track (every key's time,
//! value, and easing) on every call: about a third of a 500-layer frame's
//! plan was string-keyed member lookups and track preparation, repeated
//! unchanged from frame to frame while the document stayed the same. The
//! memo keeps, per layer and channel, the part of that work that does not
//! depend on the time:
//!
//! - the channel is falsy: the answer is `0`;
//! - no `expr` and no keyframes: the answer is `prop.v`;
//! - no `expr` and a temporal track: the answer is the prepared track at
//!   `T - L.from`, for a finite local time.
//!
//! It also keeps each layer's group ancestry (`PM.groupAncestors(L)`, read
//! for every member's activity and transform), which reads only the
//! composition's layers.
//! And a layer's local matrix when every channel `PM.localMatrix` reads
//! was found time-independent: it is the same at every time then.
//!
//! Anything else (an expression, a discrete or throwing track, a read that
//! throws, a non-finite time) takes the ordinary path, which this mirrors
//! read for read, so every answer is the one the ordinary path gives.
//!
//! # Validity
//!
//! A renderer opens the memo for one document around a frame's plan
//! ([`Evaluator::open_channel_memo`](crate::Evaluator::open_channel_memo))
//! and closes it after; it is never consulted otherwise. Entries are keyed
//! by the layer node's address and the channel key, and kept only while the
//! document's [`edition`](pm_model::Document::edition) is the one they were
//! found at: a document value whose edition did not change had no node
//! created, dropped, moved, or changed, so an address names one node with one
//! content. The first plan at an edition only notes it: a document edited
//! between every two frames never pays for entries it cannot reuse. Only
//! layers of the composition being evaluated (an element of its
//! `layers` array, by address) are kept, so nodes made during a plan (which
//! can reuse a freed address) never reach the memo.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use pm_model::Node;

use crate::keyframes::TemporalTrack;

/// What a layer's channel answers without its nodes.
#[derive(Clone, Debug)]
pub(crate) enum Found {
    /// `L.p[key]` is null or undefined (`0` in `ev`, `fallback` in `value3d`).
    Nullish,
    /// `L.p[key]` is non-nullish falsy (`false`/`0`/`""`): `0`.
    Zero,
    /// No `expr`, no keyframes: `prop.v` (`undefined` when the channel is
    /// not an object).
    Static(crate::JsValue),
    /// No `expr`, a temporal track: its value at `T - from`.
    Track {
        from: f64,
        track: Arc<TemporalTrack>,
    },
    /// The ordinary path, every time.
    Ordinary,
}

/// The memo an [`Evaluator`](crate::Evaluator) keeps (see the module
/// documentation).
#[derive(Default)]
pub(crate) struct ChannelMemo {
    /// While the memo is open: the document's root node (address) and
    /// revision, which every composition evaluated in it shares (a guard:
    /// a composition of any other document is never answered).
    open: Option<(usize, u64)>,
    edition: Option<u64>,
    /// By layer address and key hash: the key (a span of `keys`) and
    /// what was found.
    entries: HashMap<(usize, u64), (u32, u32, Found), crate::scope::BuildAddressHasher>,
    /// The entries' keys, end to end (cleared with them; no allocation per
    /// entry).
    keys: Vec<u8>,
    /// `PM.groupAncestors(L)` by layer address, as positions in the
    /// composition's `layers` (`Evaluator::group_ancestors`).
    ancestors: HashMap<usize, crate::JsResult<Box<[u32]>>, crate::scope::BuildAddressHasher>,
    /// `PM.localMatrix(L, T)` by layer address when every channel it reads
    /// is time-independent (`None`: some channel is not; it is computed).
    locals: HashMap<usize, Option<crate::transform::Mat2d>, crate::scope::BuildAddressHasher>,
    /// Static path geometry also survives copy-on-write transform edits:
    /// its only input is the immutable shape content node.
    path_document: Option<(usize, u64)>,
    paths: HashMap<(usize, u64), StaticPath>,
    path_order: VecDeque<(usize, u64)>,
    path_vertices_kept: usize,
    /// Static evaluated vertices of an editable path, by `(layer, path)`
    /// node address, when no vertex channel of that path depends on time.
    path_vertices: HashMap<
        (usize, usize),
        Arc<Vec<Vec<(pm_model::JsString, f64)>>>,
        crate::scope::BuildAddressHasher,
    >,
    /// What `evP` finds for a property node inside `layer` (e.g. a path's
    /// animated `trimOffset` or `rotation`), by `(layer, prop)` node address.
    prop_tracks: HashMap<(usize, usize), Found, crate::scope::BuildAddressHasher>,
    /// Indices of `Role3d::Camera` layers per composition `layers` slice address.
    cameras: HashMap<usize, Box<[usize]>, crate::scope::BuildAddressHasher>,
    pub(crate) hits: u64,
    pub(crate) misses: u64,
}

struct StaticPath {
    // Keep the object allocation alive for the lifetime of the address key.
    _content: Node,
    geometry: Arc<crate::bounds::PathGeometry>,
    vertices: usize,
}

fn path_key(layer: &Node) -> Option<((usize, u64), &Node)> {
    let content = layer.get("d")?;
    let pm_model::NodeKind::Object(fields) = content.kind() else {
        return None;
    };
    Some(((Arc::as_ptr(fields) as usize, content.rev()), content))
}

/// Fast inline hash over the key's bytes (single-word fast path for `len <= 8`).
#[inline]
fn key_hash(key: &[u8]) -> u64 {
    let len = key.len();
    if len <= 8 {
        let mut buf = [0u8; 8];
        buf[..len].copy_from_slice(key);
        return (u64::from_le_bytes(buf) ^ ((len as u64) << 56)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (len as u64);
    let mut chunks = key.chunks_exact(8);
    for c in &mut chunks {
        let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        h = (h ^ w).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut buf = [0u8; 8];
        buf[..rem.len()].copy_from_slice(rem);
        h = (h ^ u64::from_le_bytes(buf)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    h
}

impl ChannelMemo {
    /// Opens the memo for a document at `edition` (dropping entries found
    /// at another one).
    pub(crate) fn open(&mut self, doc: &pm_model::Document) {
        self.path_document = doc.root().map(|root| (address(root), doc.revision()));
        let edition = doc.edition();
        if self.edition != Some(edition) {
            self.entries.clear();
            self.keys.clear();
            self.ancestors.clear();
            self.locals.clear();
            self.path_vertices.clear();
            self.prop_tracks.clear();
            self.cameras.clear();
            self.edition = Some(edition);
            // The first plan at an edition only notes it (see above).
            self.open = None;
            return;
        }
        self.open = doc.root().map(|root| (address(root), doc.revision()));
    }

    pub(crate) fn close(&mut self) {
        self.open = None;
        self.path_document = None;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Forgets every entry and releases backing map capacity on idle.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
        self.keys.clear();
        self.keys.shrink_to_fit();
        self.ancestors.clear();
        self.ancestors.shrink_to_fit();
        self.locals.clear();
        self.locals.shrink_to_fit();
        self.paths.clear();
        self.paths.shrink_to_fit();
        self.path_order.clear();
        self.path_order.shrink_to_fit();
        self.path_vertices_kept = 0;
        self.path_document = None;
        self.path_vertices.clear();
        self.path_vertices.shrink_to_fit();
        self.prop_tracks.clear();
        self.prop_tracks.shrink_to_fit();
        self.cameras.clear();
        self.cameras.shrink_to_fit();
        self.edition = None;
    }

    /// Cached indices of `Role3d::Camera` layers for `cx`, computed once per
    /// composition per document edition so `active_camera_3d` / `active_camera_dof`
    /// never scan thousands of layers on every frame.
    pub(crate) fn camera_indices(&mut self, cx: &crate::Comp<'_>) -> Option<&[usize]> {
        if self.open != Some((address(cx.root()), cx.revision())) {
            return None;
        }
        let layers = cx.layers();
        let key = layers.as_ptr() as usize;
        let entry = self.cameras.entry(key).or_insert_with(|| {
            layers
                .iter()
                .enumerate()
                .filter_map(|(i, layer)| {
                    (crate::parenting::Role3d::of(layer) == Some(crate::parenting::Role3d::Camera))
                        .then_some(i)
                })
                .collect::<Vec<_>>()
                .into_boxed_slice()
        });
        Some(entry)
    }

    /// The entry of `layer`'s channel `key`, when the memo is open and the
    /// layer is an element of `layers`.
    pub(crate) fn get(&mut self, cx: &crate::Comp<'_>, layer: &Node, key: &[u8]) -> Option<&Found> {
        if self.open != Some((address(cx.root()), cx.revision())) {
            return None;
        }
        let layers = cx.layers();
        if !is_element(layers, layer) {
            return None;
        }
        let k = (address(layer), key_hash(key));
        let keys = &self.keys;
        match self.entries.get(&k) {
            Some((at, len, found))
                if keys.get(*at as usize..(*at + *len) as usize) == Some(key) =>
            {
                self.hits += 1;
                Some(found)
            }
            _ => None,
        }
    }

    /// Keeps what the channel was found to be (when the memo is open, the
    /// layer is an element of `layers`, and no other key holds the slot).
    pub(crate) fn insert(&mut self, cx: &crate::Comp<'_>, layer: &Node, key: &[u8], found: Found) {
        if self.open != Some((address(cx.root()), cx.revision())) || !is_element(cx.layers(), layer)
        {
            return;
        }
        self.misses += 1;
        let bytes = key;
        let (Ok(at), Ok(len)) = (u32::try_from(self.keys.len()), u32::try_from(bytes.len())) else {
            return;
        };
        if at.checked_add(len).is_none() {
            return;
        }
        let k = (address(layer), key_hash(bytes));
        if let std::collections::hash_map::Entry::Vacant(slot) = self.entries.entry(k) {
            self.keys.extend_from_slice(bytes);
            slot.insert((at, len, found));
        }
    }
}

impl ChannelMemo {
    /// The time-independent path geometry kept for `layer`.
    pub(crate) fn path_geometry(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
    ) -> Option<Arc<crate::bounds::PathGeometry>> {
        if !self.paths_open(cx, layer) {
            return None;
        }
        let (key, _) = path_key(layer)?;
        let geometry = self.paths.get(&key)?.geometry.clone();
        if self.answers(cx) {
            self.hits += 1;
        }
        Some(geometry)
    }

    /// Keeps `layer`'s time-independent path geometry, within a bounded
    /// set of recently admitted content nodes.
    pub(crate) fn keep_path_geometry(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        geometry: Arc<crate::bounds::PathGeometry>,
    ) {
        const MAX_SHAPES: usize = 256;
        const MAX_VERTICES: usize = 128 * 1024;
        if !self.paths_open(cx, layer) {
            return;
        }
        let Some((key, content)) = path_key(layer) else {
            return;
        };
        let vertices = geometry
            .0
            .iter()
            .map(|path| path.vertices.len())
            .sum::<usize>();
        if vertices > MAX_VERTICES || self.paths.contains_key(&key) {
            return;
        }
        while self.paths.len() >= MAX_SHAPES || self.path_vertices_kept + vertices > MAX_VERTICES {
            let Some(oldest) = self.path_order.pop_front() else {
                break;
            };
            if let Some(old) = self.paths.remove(&oldest) {
                self.path_vertices_kept -= old.vertices;
            }
        }
        self.path_order.push_back(key);
        self.path_vertices_kept += vertices;
        self.paths.insert(
            key,
            StaticPath {
                _content: content.clone(),
                geometry,
                vertices,
            },
        );
        if self.answers(cx) {
            self.misses += 1;
        }
    }

    fn paths_open(&self, cx: &crate::Comp<'_>, layer: &Node) -> bool {
        self.path_document == Some((address(cx.root()), cx.revision()))
            && is_element(cx.layers(), layer)
    }

    /// The time-independent vertex list kept for `path` (a node inside `layer`).
    pub(crate) fn path_vertices(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        path: &Node,
    ) -> Option<Arc<Vec<Vec<(pm_model::JsString, f64)>>>> {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return None;
        }
        let found = self
            .path_vertices
            .get(&(address(layer), address(path)))?
            .clone();
        self.hits += 1;
        Some(found)
    }

    /// Keeps `path`'s time-independent vertex list.
    pub(crate) fn keep_path_vertices(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        path: &Node,
        vertices: Arc<Vec<Vec<(pm_model::JsString, f64)>>>,
    ) {
        if self.answers(cx) && is_element(cx.layers(), layer) {
            self.misses += 1;
            self.path_vertices
                .insert((address(layer), address(path)), vertices);
        }
    }

    /// What was kept for property node `prop` inside `layer`.
    pub(crate) fn prop_track(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        prop: &Node,
    ) -> Option<&Found> {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return None;
        }
        let found = self.prop_tracks.get(&(address(layer), address(prop)))?;
        self.hits += 1;
        Some(found)
    }

    /// Keeps what was found for property node `prop` inside `layer`.
    pub(crate) fn keep_prop_track(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        prop: &Node,
        found: Found,
    ) {
        if self.answers(cx) && is_element(cx.layers(), layer) {
            self.misses += 1;
            self.prop_tracks
                .insert((address(layer), address(prop)), found);
        }
    }

    /// Whether the memo answers for compositions of `cx`'s document.
    fn answers(&self, cx: &crate::Comp<'_>) -> bool {
        self.open == Some((address(cx.root()), cx.revision()))
    }

    /// The group ancestors kept for `layer`, an element of `cx`'s layers.
    pub(crate) fn ancestors<'d>(
        &mut self,
        cx: &crate::Comp<'d>,
        layer: &Node,
    ) -> Option<crate::JsResult<Vec<&'d Node>>> {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return None;
        }
        let found = self.ancestors.get(&address(layer))?;
        self.hits += 1;
        let layers = cx.layers();
        Some(match found {
            Ok(at) => Ok(at.iter().map(|&i| &layers[i as usize]).collect()),
            Err(e) => Err(e.clone()),
        })
    }

    /// Keeps `layer`'s group ancestors (each an element of `cx`'s layers).
    pub(crate) fn keep_ancestors(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        found: &crate::JsResult<Vec<&Node>>,
    ) {
        let layers = cx.layers();
        if !self.answers(cx) || !is_element(layers, layer) {
            return;
        }
        let kept = match found {
            Ok(groups) => {
                let mut at = Vec::with_capacity(groups.len());
                for g in groups {
                    let Some(i) = position(layers, g) else {
                        return;
                    };
                    at.push(i);
                }
                Ok(at.into_boxed_slice())
            }
            Err(e) => Err(e.clone()),
        };
        self.misses += 1;
        self.ancestors.insert(address(layer), kept);
    }
}

impl ChannelMemo {
    /// Whether `layer`'s channel `key` was found time-independent (falsy,
    /// or a static value).
    pub(crate) fn is_static(&self, cx: &crate::Comp<'_>, layer: &Node, key: &[u8]) -> bool {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return false;
        }
        let keys = &self.keys;
        matches!(
            self.entries.get(&(address(layer), key_hash(key))),
            Some((at, len, Found::Nullish | Found::Zero | Found::Static(_)))
                if keys.get(*at as usize..(*at + *len) as usize) == Some(key)
        )
    }

    /// What was kept of `layer`'s local matrix: `Some(Some(m))` a
    /// time-independent matrix, `Some(None)` one that is not.
    pub(crate) fn local(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
    ) -> Option<Option<crate::transform::Mat2d>> {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return None;
        }
        let found = *self.locals.get(&address(layer))?;
        self.hits += 1;
        Some(found)
    }

    pub(crate) fn keep_local(
        &mut self,
        cx: &crate::Comp<'_>,
        layer: &Node,
        m: Option<crate::transform::Mat2d>,
    ) {
        if !self.answers(cx) || !is_element(cx.layers(), layer) {
            return;
        }
        self.misses += 1;
        self.locals.insert(address(layer), m);
    }
}

/// `node`'s position in `layers`, when it is one of its elements.
fn position(layers: &[Node], node: &Node) -> Option<u32> {
    u32::try_from(crate::comp::layer_position(layers, node)?).ok()
}

fn address(node: &Node) -> usize {
    std::ptr::from_ref(node) as usize
}

/// Whether `node` is one of the elements of `layers` (by address).
fn is_element(layers: &[Node], node: &Node) -> bool {
    crate::comp::layer_position(layers, node).is_some()
}
