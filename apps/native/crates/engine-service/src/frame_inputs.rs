//! What each frame of a composition is drawn from, as one digest per frame
//! (`crate::render_cache`'s keys): an edit changes only the digests of the
//! frames whose inputs it touched, so the disk render cache keeps every
//! other frame.
//!
//! A frame's inputs are, conservatively:
//!
//! - the composition's own fields and the root's (`Comp::member` falls back
//!   to the root), except bookkeeping no frame reads ([`BOOKKEEPING`]);
//! - in stacking order, every layer whose span meets the frame (widened by
//!   half the composition's shutter and a frame each side, for motion-blur
//!   samples), every layer those name anywhere in their subtree (parent,
//!   group, track matte, an effect's layer parameter), and every member of
//!   a group among them (its transitions time from all its members),
//!   transitively;
//! - every composition and asset those layers name, whole (a precomp's own
//!   layers, transitively).
//!
//! Anything that can couple a frame to inputs it does not name makes every
//! frame depend on the whole document ([`Inputs::Whole`]): a solo switch,
//! an expression whose code reads `comp` or calls `sample` or `motionPath`
//! (another layer's channels, whatever its span), one that does not compile
//! ([`Reads`], from the renderer's own expression engine), or (the caller's
//! `whole`) extension raster overrides, whose reads of the document are not
//! tracked. An expression reading `idx` adds its layer's index to the
//! frames it draws in. A key that missed an input would play a stale frame;
//! re-rendering is the lesser cost.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pm_model::{Node, NodeKind};
use pm_time::Rate;

/// Root and composition fields that never change a frame: the edit log and
/// its counter, notes, the agent's memory, export defaults and the work area.
const BOOKKEEPING: [&str; 9] = [
    "revision",
    "edits",
    "created",
    "notes",
    "library",
    "memory",
    "memoryEnabled",
    "exportDefaults",
    "work",
];
/// Fields handled structurally (per layer, per named composition or asset).
const STRUCTURAL: [&str; 3] = ["layers", "comps", "assets"];

/// One digest per frame `0..count` of `comp` (`None`: no such composition).
pub(crate) fn frame_digests(
    doc: &pm_model::Document,
    comp: &str,
    rate: Rate,
    count: i64,
    whole: bool,
) -> Option<Vec<[u8; 32]>> {
    let resolved = pm_eval::Comp::resolve(doc, comp).ok()?;
    let (root, node) = (resolved.root(), resolved.node());
    let mut base = blake3::Hasher::new_derive_key("powermove frame inputs v1");
    base.update(comp.as_bytes());
    let skip: Vec<&str> = BOOKKEEPING.iter().chain(&STRUCTURAL).copied().collect();
    base.update(&fields_digest(node, &skip));
    if !std::ptr::eq(node, root) {
        base.update(&fields_digest(root, &skip));
    }
    let layers = resolved.layers();
    let seconds = |n: i64| {
        rate.frame_start(n).map_or(0., |t| {
            t as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
        })
    };
    let frame = seconds(1) - seconds(0);
    // Motion-blur samples reach half the shutter each side; one frame more
    // for rounding.
    let margin = (pm_render::motion::shutter_frames(node) / 2. + 1.) * frame;
    let mut reads = Reads::default();
    if whole || matches!(inputs(layers, root, &mut reads), Inputs::Whole) {
        // Every frame reads every layer, composition and asset.
        base.update(b"whole");
        base.update(&fields_digest(root, &BOOKKEEPING));
        if !std::ptr::eq(node, root) {
            base.update(&fields_digest(node, &BOOKKEEPING));
        }
        let all = *base.finalize().as_bytes();
        return Some(vec![all; count.max(0) as usize]);
    }
    let index = Index::new(layers, root);
    let mut named = Named::new(root);
    let digests: Vec<[u8; 32]> = layers
        .iter()
        .map(pm_model::hash::canonical_digest)
        .collect();
    // `idx` is the layer's position among all the composition's layers:
    // a layer added, removed or moved before it changes what it draws.
    let indexed: Vec<bool> = layers.iter().map(|l| reads.of(l).index).collect();
    let mut out = Vec::with_capacity(count.max(0) as usize);
    let mut last: Option<(Vec<usize>, [u8; 32])> = None;
    for n in 0..count {
        let (from, to) = (seconds(n) - margin, seconds(n) + frame + margin);
        let drawn = index.closure(from, to);
        // Neighbouring frames usually draw the same layers.
        if let Some((same, digest)) = &last
            && *same == drawn
        {
            out.push(*digest);
            continue;
        }
        let mut hash = base.clone();
        let (mut comps, mut assets) = (BTreeSet::new(), BTreeSet::new());
        for &i in &drawn {
            hash.update(&digests[i]);
            if indexed[i] {
                hash.update(b"idx");
                hash.update(&(i as u64).to_le_bytes());
            }
            comps.extend(index.comps[i].iter().cloned());
            assets.extend(index.assets[i].iter().cloned());
        }
        for (id, digest) in named.comps(comps) {
            hash.update(id.as_bytes());
            hash.update(&digest);
        }
        assets.extend(named.assets_seen.iter().cloned());
        for id in &assets {
            if let Some(asset) = named.asset(id) {
                hash.update(id.as_bytes());
                hash.update(&asset);
            }
        }
        let digest = *hash.finalize().as_bytes();
        out.push(digest);
        last = Some((drawn, digest));
    }
    Some(out)
}

enum Inputs {
    /// Each frame reads the layers it names (see the module).
    Named,
    /// Every frame reads the whole document.
    Whole,
}

/// Whether the layers' frames can read layers they don't name.
fn inputs(layers: &[Node], root: &Node, reads: &mut Reads) -> Inputs {
    let solo = layers
        .iter()
        .any(|l| matches!(l.get("solo").map(Node::kind), Some(NodeKind::Bool(true))));
    let comps = root.get("comps").into_iter();
    if solo || layers.iter().chain(comps).any(|n| reads.of(n).others) {
        Inputs::Whole
    } else {
        Inputs::Named
    }
}

/// What the expressions of a subtree read beyond their own layer.
#[derive(Clone, Copy, Default)]
struct Reach {
    /// Other layers or compositions, or nothing that can be proved.
    others: bool,
    /// `idx`.
    index: bool,
}

/// Expression sources compiled once each, as the renderer compiles them
/// (`pm_render::expr::PmExprEngine`): what a frame reads is what the
/// program's code can reach, never a guess from its text.
#[derive(Default)]
struct Reads {
    sources: HashMap<pm_model::JsString, Reach>,
}
impl Reads {
    /// Every `expr` in `node`'s subtree. A string that does not compile, or
    /// any other value the evaluator takes for an expression (truthy), reads
    /// nothing that can be proved.
    fn of(&mut self, node: &Node) -> Reach {
        let mut reach = Reach::default();
        self.walk(node, &mut reach);
        reach
    }
    fn walk(&mut self, node: &Node, reach: &mut Reach) {
        match node.kind() {
            NodeKind::Object(map) => {
                for (key, value) in map.iter() {
                    if key.as_str() == Some("expr") {
                        let own = self.expression(value);
                        reach.others |= own.others;
                        reach.index |= own.index;
                    }
                    self.walk(value, reach);
                }
            }
            NodeKind::Array(items) => items.iter().for_each(|n| self.walk(n, reach)),
            _ => {}
        }
    }
    fn expression(&mut self, value: &Node) -> Reach {
        use pm_eval::ExpressionEngine as _;
        const UNKNOWN: Reach = Reach {
            others: true,
            index: true,
        };
        let NodeKind::String(source) = value.kind() else {
            return if pm_eval::node::truthy(Some(value)) {
                UNKNOWN
            } else {
                Reach::default()
            };
        };
        if let Some(known) = self.sources.get(source) {
            return *known;
        }
        let reach = if source.as_bytes().is_empty() {
            Reach::default()
        } else {
            pm_render::expr::PmExprEngine
                .compile(source)
                .map_or(UNKNOWN, |compiled| {
                    let deps = compiled.dependencies();
                    Reach {
                        others: deps.comp || deps.document,
                        index: deps.index || compiled.needs_idx(),
                    }
                })
        };
        self.sources.insert(source.clone(), reach);
        reach
    }
}

/// The digest of `node`'s members other than `skip`.
fn fields_digest(node: &Node, skip: &[&str]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    if let NodeKind::Object(map) = node.kind() {
        let mut members: Vec<(String, &Node)> = map
            .iter()
            .filter_map(|(k, v)| {
                let k = k.to_string_lossy();
                (!skip.contains(&k.as_str())).then_some((k, v))
            })
            .collect();
        members.sort_by(|a, b| a.0.cmp(&b.0));
        for (key, value) in members {
            hash.update(key.as_bytes());
            hash.update(&pm_model::hash::canonical_digest(value));
        }
    } else {
        hash.update(&pm_model::hash::canonical_digest(node));
    }
    *hash.finalize().as_bytes()
}

/// Every string in `node`'s subtree.
fn strings<'a>(node: &'a Node, out: &mut Vec<&'a pm_model::JsString>) {
    match node.kind() {
        NodeKind::String(s) => out.push(s),
        NodeKind::Array(items) => items.iter().for_each(|n| strings(n, out)),
        NodeKind::Object(map) => map.iter().for_each(|(_, n)| strings(n, out)),
        _ => {}
    }
}

/// The composition's layers: spans and what each names.
struct Index {
    /// `[from, to)` seconds a layer draws in (`None`: never directly, a
    /// group or an audio layer, drawn through what names it).
    spans: Vec<Option<(f64, f64)>>,
    layers: Vec<Vec<usize>>,
    /// A group's members: its transitions time from all of them.
    members: Vec<Vec<usize>>,
    comps: Vec<Vec<String>>,
    assets: Vec<Vec<String>>,
}
impl Index {
    fn new(layers: &[Node], root: &Node) -> Self {
        let by_id: HashMap<String, usize> = layers
            .iter()
            .enumerate()
            .filter_map(|(i, l)| Some((string(l.get("id")?)?, i)))
            .collect();
        let keys = |member: &str| -> BTreeSet<String> {
            match root.get(member).map(Node::kind) {
                Some(NodeKind::Object(map)) => map.keys().map(|k| k.to_string_lossy()).collect(),
                _ => BTreeSet::new(),
            }
        };
        let (comp_ids, asset_ids) = (keys("comps"), keys("assets"));
        let mut index = Index {
            spans: Vec::new(),
            layers: Vec::new(),
            members: vec![Vec::new(); layers.len()],
            comps: Vec::new(),
            assets: Vec::new(),
        };
        for (i, layer) in layers.iter().enumerate() {
            if let Some(&g) = layer
                .get("group")
                .and_then(string)
                .and_then(|g| by_id.get(&g))
                && g != i
            {
                index.members[g].push(i);
            }
        }
        for (i, layer) in layers.iter().enumerate() {
            let ty = layer.get("type").and_then(string);
            let number = |key: &str| match layer.get(key).map(Node::kind) {
                Some(NodeKind::Number(v)) if v.is_finite() => Some(*v),
                _ => None,
            };
            let span = match ty.as_deref() {
                Some("group" | "audio") => None,
                _ => {
                    let from = number("from").unwrap_or(f64::NEG_INFINITY);
                    let to = number("dur").map_or(f64::INFINITY, |d| from + d.max(0.));
                    Some((from, to))
                }
            };
            let mut found = Vec::new();
            strings(layer, &mut found);
            let (mut l, mut c, mut a) = (Vec::new(), Vec::new(), Vec::new());
            for s in found {
                let s = s.to_string_lossy();
                if let Some(&j) = by_id.get(&s)
                    && j != i
                {
                    l.push(j);
                }
                if comp_ids.contains(&s) {
                    c.push(s.clone());
                }
                if asset_ids.contains(&s) {
                    a.push(s);
                }
            }
            index.spans.push(span);
            index.layers.push(l);
            index.comps.push(c);
            index.assets.push(a);
        }
        index
    }

    /// The layers drawn in `[from, to)` and everything they name, in
    /// stacking order.
    fn closure(&self, from: f64, to: f64) -> Vec<usize> {
        let mut seen = vec![false; self.spans.len()];
        let mut stack: Vec<usize> = self
            .spans
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_some_and(|(a, b)| a < to && b > from))
            .map(|(i, _)| i)
            .collect();
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut seen[i], true) {
                continue;
            }
            stack.extend(
                self.layers[i]
                    .iter()
                    .chain(&self.members[i])
                    .filter(|&&j| !seen[j]),
            );
        }
        seen.iter()
            .enumerate()
            .filter(|(_, s)| **s)
            .map(|(i, _)| i)
            .collect()
    }
}

/// A named composition's digest, and the compositions and assets it names.
type NamedComp = ([u8; 32], Vec<String>, Vec<String>);

/// Compositions and assets by id, digested once, with what a named
/// composition names in turn.
struct Named<'a> {
    root: &'a Node,
    comps: HashMap<String, Option<NamedComp>>,
    assets: HashMap<String, Option<[u8; 32]>>,
    /// Assets named from inside named compositions.
    assets_seen: BTreeSet<String>,
}
impl<'a> Named<'a> {
    fn new(root: &'a Node) -> Self {
        Self {
            root,
            comps: HashMap::new(),
            assets: HashMap::new(),
            assets_seen: BTreeSet::new(),
        }
    }
    /// The named compositions and those they name, transitively, with
    /// their digests, ordered by id.
    fn comps(&mut self, named: BTreeSet<String>) -> BTreeMap<String, [u8; 32]> {
        self.assets_seen.clear();
        let mut out = BTreeMap::new();
        let mut stack: Vec<String> = named.into_iter().collect();
        while let Some(id) = stack.pop() {
            if out.contains_key(&id) {
                continue;
            }
            let Some((digest, comps, assets)) = self.comp(&id) else {
                continue;
            };
            out.insert(id, digest);
            stack.extend(comps.into_iter().filter(|c| !out.contains_key(c)));
            self.assets_seen.extend(assets);
        }
        out
    }
    fn comp(&mut self, id: &str) -> Option<NamedComp> {
        let root = self.root;
        self.comps
            .entry(id.to_owned())
            .or_insert_with(|| {
                let comps = root.get("comps")?;
                let node = comps.get(id)?;
                let mut found = Vec::new();
                strings(node, &mut found);
                let has = |member: &str, s: &str| root.get(member).and_then(|m| m.get(s)).is_some();
                let (mut c, mut a) = (Vec::new(), Vec::new());
                for s in found {
                    let s = s.to_string_lossy();
                    if s != id && has("comps", &s) {
                        c.push(s.clone());
                    }
                    if has("assets", &s) {
                        a.push(s);
                    }
                }
                Some((fields_digest(node, &BOOKKEEPING), c, a))
            })
            .clone()
    }
    fn asset(&mut self, id: &str) -> Option<[u8; 32]> {
        let root = self.root;
        *self.assets.entry(id.to_owned()).or_insert_with(|| {
            Some(pm_model::hash::canonical_digest(
                root.get("assets")?.get(id)?,
            ))
        })
    }
}

/// Whether `comp`, or a composition it nests (a precomp layer's, transitively),
/// has a layer the path-traced 3D renderer draws: a 3D object, or a layer in
/// 3D with its extrusion on (what `pm_render`'s plan sends to it). Such a
/// composition keeps no frames on disk (`crate::render_cache`): a path-traced
/// frame also depends on its render quality, its model and environment files
/// and a material source's own clock, none of which a frame's key carries.
/// A look at each layer's own fields, nothing more: it runs for every edit.
pub fn draws_studio(doc: &pm_model::Document, comp: &str) -> bool {
    use pm_eval::node::{is_str, member, truthy};
    use pm_eval::parenting::Role3d;
    let Ok(resolved) = pm_eval::Comp::resolve(doc, comp) else {
        return false;
    };
    let comps = resolved.root().get("comps");
    let mut seen: Vec<&Node> = Vec::new();
    let mut stack = vec![resolved.node()];
    while let Some(node) = stack.pop() {
        let Some(NodeKind::Array(layers)) = node.get("layers").map(Node::kind) else {
            continue;
        };
        for layer in layers.iter() {
            let d = member(Some(layer), "d");
            if Role3d::of(layer) == Some(Role3d::Object)
                || (truthy(member(Some(layer), "threeD"))
                    && truthy(member(member(d, "extrusion"), "enabled")))
            {
                return true;
            }
            if is_str(member(Some(layer), "type"), "precomp")
                && let Some(nested) = member(d, "comp")
                    .and_then(string)
                    .and_then(|id| comps?.get(&id))
                && !seen.iter().any(|known| std::ptr::eq(*known, nested))
            {
                seen.push(nested);
                stack.push(nested);
            }
        }
    }
    false
}

#[cfg(feature = "kernel")]
pub(crate) fn model_asset_id(layer: &Node) -> Option<String> {
    let source = layer.get("d")?.get("data")?.get("object")?.get("source")?;
    string(source.get("assetId")?).filter(|id| !id.is_empty())
}

/// An imported model, or one written as code: not a light, or a plain shape.
#[cfg(feature = "kernel")]
fn loads_model(layer: &Node) -> bool {
    let code = || {
        string(layer.get("d")?.get("data")?.get("object")?.get("source")?.get("code")?)
    };
    model_asset_id(layer).is_some() || code().is_some_and(|code| !code.trim().is_empty())
}

/// A moment at which 3D models with much to load appear.
#[cfg(feature = "kernel")]
#[derive(Clone)]
struct ShotEntry {
    /// In the indexed composition's own seconds.
    at: f64,
    /// The composition they are in, when it is nested, its time then and how
    /// fast that passes.
    nested: Option<(String, f64, f64)>,
}

/// The first frame of a 3D shot, in the time of the composition it is in.
#[cfg(feature = "kernel")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NextShot {
    /// None for the composition that plays.
    pub nested: Option<String>,
    pub ticks: i64,
}

/// A cheap, conservative Studio check for the viewer. Direct object spans
/// can be indexed once per setup edition. Nested comp time remapping and
/// paired cuts are left to the render plan.
#[derive(Default)]
pub(crate) struct StudioActivity {
    rate: Option<pm_model::ingest::IngestRate>,
    spans: Vec<(f64, f64)>,
    #[cfg(feature = "kernel")]
    models: Vec<(f64, f64, String)>,
    #[cfg(feature = "kernel")]
    entry_order: [Vec<usize>; 2],
    #[cfg(feature = "kernel")]
    requested: Vec<String>,
    #[cfg(feature = "kernel")]
    lifetime: std::sync::Arc<()>,
    /// When models with much to load first appear, and any 3D where there was
    /// none, in order: the frames that need everything about them at once.
    #[cfg(feature = "kernel")]
    shots: Vec<ShotEntry>,
    #[cfg(feature = "kernel")]
    fps: f64,
    dynamic: bool,
}

impl StudioActivity {
    pub(crate) fn new(doc: &pm_model::Document, composition: &str) -> Self {
        // Only speculative child walks spend this budget. The root visibility
        // check always examines its full composition, even on very large cuts.
        Self::index(doc, composition, &mut Vec::new(), &mut 4096)
    }

    fn index(
        doc: &pm_model::Document,
        composition: &str,
        parents: &mut Vec<String>,
        remaining: &mut usize,
    ) -> Self {
        use pm_eval::node::{is_str, member, number, truthy};
        use pm_eval::parenting::Role3d;
        let Ok(comp) = pm_eval::Comp::resolve(doc, composition) else {
            return Self::default();
        };
        let layers = comp.layers();
        if !parents.is_empty() {
            if layers.len() > *remaining
                || parents.len() > pm_render::plan::PRECOMP_MAX_DEPTH as usize
                || parents.iter().any(|id| id == composition)
            {
                return Self::default();
            }
            *remaining -= layers.len();
        }
        parents.push(composition.to_owned());
        #[cfg(feature = "kernel")]
        let level_fps = pm_render::motion::level_fps(&comp);
        let matte_ids: BTreeSet<_> = layers
            .iter()
            .filter_map(|layer| pm_eval::node::string(layer.get("matteSource")))
            .collect();
        let mut activity = Self {
            rate: comp.rate(),
            #[cfg(feature = "kernel")]
            fps: level_fps,
            ..Self::default()
        };
        let mut nested = HashMap::new();
        #[cfg(feature = "kernel")]
        let mut opens: Vec<(f64, f64)> = Vec::new();
        #[cfg(feature = "kernel")]
        let peers = std::cell::OnceCell::new();
        #[cfg(feature = "kernel")]
        let fit = |layer: &Node, edge: &str, incoming: bool| {
            let id = pm_eval::node::string(layer.get(edge)?.get("paired"))?;
            let by_id = peers.get_or_init(|| {
                let mut by_id = HashMap::new();
                for peer in layers {
                    if let Some(id) = pm_eval::node::string(peer.get("id")) {
                        by_id.entry(id).or_insert(peer);
                    }
                }
                by_id
            });
            pm_eval::cut_transition::fitted_pair(comp.root(), layer, by_id.get(id)?, incoming)
        };
        for layer in layers {
            let d = member(Some(layer), "d");
            let on = layer.get("on");
            let matte = pm_eval::node::string(layer.get("id"))
                .is_some_and(|id| matte_ids.contains(&id));
            if !truthy(on) && !matte {
                continue;
            }
            let child = is_str(layer.get("type"), "precomp")
                .then(|| member(d, "comp").and_then(string))
                .flatten()
                .filter(|id| {
                    // Nested passes only collect models, never decide visibility.
                    parents.len() > 1 || *nested.entry(id.clone()).or_insert_with(|| draws_studio(doc, id))
                });
            let extrusion = (is_str(layer.get("type"), "text") || is_str(layer.get("type"), "shape"))
                && truthy(layer.get("threeD"))
                && truthy(member(member(d, "extrusion"), "enabled"));
            if child.is_none() && Role3d::of(layer) != Some(Role3d::Object) && !extrusion {
                continue;
            }
            let paired = ["transitionIn", "transitionOut"].iter().any(|edge| {
                layer.get(edge).and_then(|edge| edge.get("paired")).is_some()
            });
            // A paired cut still needs the render plan for actual visibility.
            // Its fitted overlap is enough to schedule speculative model I/O.
            activity.dynamic |= paired;
            let (Some(from), Some(dur)) = (number(layer.get("from")), number(layer.get("dur"))) else {
                activity.dynamic = true;
                continue;
            };
            if dur > 0. {
                let shutter = if matte || truthy(layer.get("mblur")) {
                    pm_render::motion::shutter_frames(comp.node()).abs()
                        / (2. * pm_render::motion::level_fps(&comp))
                } else {
                    0.
                };
                // Allow the evaluator's endpoint tolerance and all shutter taps.
                let span = (from - shutter - 1e-6, from + dur + shutter + 2e-6);
                if !paired && parents.len() == 1 {
                    activity.spans.push(span);
                }
                #[cfg(feature = "kernel")]
                if !paired && truthy(on) {
                    if loads_model(layer) {
                        activity.shots.push(ShotEntry { at: from, nested: None });
                    } else if parents.len() == 1 && child.is_none() {
                        opens.push((from, span.0));
                    }
                }
                #[cfg(feature = "kernel")]
                if child.is_some() || Role3d::of(layer) == Some(Role3d::Object) {
                    let mut entry = span;
                    if let Some(cut) = fit(layer, "transitionIn", true) {
                        entry.0 += cut.offset;
                    }
                    if let Some(cut) = fit(layer, "transitionOut", false) {
                        entry.1 += cut.offset + cut.duration;
                    }
                    let Some(id) = child else {
                        if let Some(asset) = model_asset_id(layer) {
                            activity.models.push((entry.0, entry.1, asset));
                        }
                        continue;
                    };
                    let Some((speed, trim)) = Self::constant_timing(layer) else {
                        continue;
                    };
                    let nested = Self::index(doc, &id, parents, remaining);
                    if speed > 0. && !paired && truthy(on) {
                        // What it opens on, and what appears in it later on.
                        let opens = nested.models.iter().any(|(start, end, _)| (*start..=*end).contains(&trim));
                        if opens {
                            activity.shots.push(ShotEntry { at: from, nested: Some((id.clone(), trim, speed)) });
                        }
                        for shot in &nested.shots {
                            let at = from + (shot.at - trim) / speed;
                            if at < from || at >= from + dur || (opens && at == from) {
                                continue;
                            }
                            let (comp, time, rate) = shot.nested.clone().unwrap_or_else(|| (id.clone(), shot.at, 1.));
                            activity.shots.push(ShotEntry { at, nested: Some((comp, time, rate * speed)) });
                        }
                    }
                    for (start, end, asset) in nested.models {
                        // Invert child_time = (time - from) * speed + trim,
                        // then clip the result to the visible parent interval.
                        if speed == 0. {
                            if (start..=end).contains(&trim) {
                                activity.models.push((entry.0, entry.1, asset));
                            }
                            continue;
                        }
                        let t0 = from + (start - trim) / speed;
                        let t1 = from + (end - trim) / speed;
                        let a = entry.0.max(t0.min(t1) - shutter);
                        let b = entry.1.min(t0.max(t1) + shutter);
                        if a <= b {
                            activity.models.push((a, b, asset));
                        }
                    }
                }
            }
        }
        parents.pop();
        #[cfg(feature = "kernel")]
        if parents.is_empty() {
            activity.index_model_entries();
            // The first 3D after none, however little it is, needs pipelines
            // and letters made solid.
            for (at, opens) in opens {
                let before = opens - 1. / level_fps;
                let flat = !activity.spans.iter().any(|&(from, to)| from <= before && before <= to);
                if flat && !activity.shots.iter().any(|shot| shot.at == at) {
                    activity.shots.push(ShotEntry { at, nested: None });
                }
            }
            activity.shots.sort_by(|a, b| a.at.total_cmp(&b.at));
        }
        activity
    }

    // Child spans must first be trimmed and mapped to the parent timeline.
    // Sort once on the root, keeping layer order for simultaneous cuts.
    #[cfg(feature = "kernel")]
    fn index_model_entries(&mut self) {
        let mut forward: Vec<_> = (0..self.models.len()).collect();
        let mut reverse = forward.clone();
        forward.sort_by(|&a, &b| self.models[a].0.total_cmp(&self.models[b].0));
        reverse.sort_by(|&a, &b| self.models[b].1.total_cmp(&self.models[a].1));
        self.entry_order = [forward, reverse];
    }

    // Avoid evaluating expressions or approximating a remapped playhead on
    // the playback thread. These models still load normally when drawn.
    #[cfg(feature = "kernel")]
    fn constant_timing(layer: &Node) -> Option<(f64, f64)> {
        use pm_eval::node::{array, is_property, number, truthy};
        let d = layer.get("d")?;
        if pm_eval::cut_transition::needs_signed_retiming(layer) || truthy(d.get("keepFrameRate")) {
            return None;
        }
        let scalar = |key, default| {
            let Some(prop) = d.get(key) else { return Some(default) };
            if truthy(prop.get("expr")) || array(prop.get("kf")).is_some_and(|keys| !keys.is_empty()) {
                return None;
            }
            number(if is_property(Some(prop)) { prop.get("v") } else { Some(prop) })
                .filter(|v| v.is_finite())
        };
        Some((scalar("speed", 1.)?, scalar("trim", 0.)?))
    }

    fn seconds(&self, ticks: i64) -> f64 {
        self.rate.map_or_else(
            || pm_time::seconds_from_ticks(ticks),
            |rate| rate.seconds_of(ticks),
        )
    }

    /// Project release and setup changes retire this index. A worker may
    /// finish its current file but should never keep reading the old list.
    #[cfg(feature = "kernel")]
    pub(crate) fn lifetime(&self) -> std::sync::Weak<()> {
        std::sync::Arc::downgrade(&self.lifetime)
    }

    // A short layer can start AND finish inside the window. Use the entry
    // boundary in playback order, rather than testing only the far endpoint.
    #[cfg(feature = "kernel")]
    pub(crate) fn upcoming_models(&mut self, now: i64, ahead: i64) -> Option<Vec<String>> {
        let (now, ahead) = (self.seconds(now), self.seconds(ahead));
        let reverse = ahead < now;
        let order = &self.entry_order[usize::from(reverse)];
        let first = order.partition_point(|&i| {
            let (start, end, _) = self.models[i];
            if reverse { end >= now } else { start <= now }
        });
        // Keep half the cache available to the current shot. Borrow names
        // until the selection changes, so repeated queries don't allocate.
        let mut ids = [""; 16];
        let mut count = 0;
        for &i in &order[first..] {
            let (start, end, id) = &self.models[i];
            if (reverse && *end < ahead) || (!reverse && *start > ahead) {
                break;
            }
            if !ids[..count].contains(&id.as_str()) {
                ids[count] = id;
                count += 1;
                if count == ids.len() {
                    break;
                }
            }
        }
        let ids = &ids[..count];
        if self.requested == ids {
            return None;
        }
        self.requested = ids.iter().map(|id| (*id).to_owned()).collect();
        (!self.requested.is_empty()).then(|| self.requested.clone())
    }

    /// The frames after `now`, and no later than `ahead`, on which models with
    /// much to load appear.
    #[cfg(feature = "kernel")]
    pub(crate) fn next_shots(&self, now: i64, ahead: i64) -> Vec<NextShot> {
        let second = pm_protocol::common::TICKS_PER_SECOND as f64;
        let frame = |seconds: f64| (seconds * self.fps - 1e-3).ceil() / self.fps;
        let ticks = |seconds: f64| (seconds * second).round() as i64;
        let first = self.shots.partition_point(|shot| ticks(frame(shot.at)) <= now);
        let mut shots: Vec<NextShot> = Vec::new();
        for shot in &self.shots[first..] {
            let at = frame(shot.at);
            if ticks(at) > ahead || shots.len() == 8 {
                break;
            }
            let next = match &shot.nested {
                None => NextShot { nested: None, ticks: ticks(at) },
                Some((comp, time, rate)) => NextShot {
                    nested: Some(comp.clone()),
                    ticks: ticks(time + (at - shot.at) * rate),
                },
            };
            if !shots.contains(&next) {
                shots.push(next);
            }
        }
        shots
    }

    /// [`Self::next_shots`] of a playhead that goes from the end of `turns` back
    /// to its start: a shot past the end never comes, and the one at the start
    /// comes again if another took its place.
    #[cfg(feature = "kernel")]
    pub(crate) fn shots_in_play(&self, now: i64, ahead: i64, turns: Option<pm_protocol::common::TickRange>) -> Vec<NextShot> {
        let Some((start, last)) = turns
            .map(|r| (r.start.get(), r.end.get() - 1))
            .filter(|&(start, last)| start <= now && now <= last)
        else {
            return self.next_shots(now, ahead);
        };
        let mut shots = self.next_shots(now, ahead.min(last));
        if ahead > last && !self.next_shots(start, last).is_empty() {
            if self.may_draw(start) {
                shots.push(NextShot { nested: None, ticks: start });
            }
            shots.extend(self.next_shots(start, (start + ahead - last - 1).min(now)));
            shots.truncate(8);
        }
        shots
    }

    /// Whether a frame within `seconds` of this one may draw 3D.
    #[cfg(feature = "kernel")]
    pub(crate) fn near(&self, ticks: i64, seconds: f64) -> bool {
        let time = self.seconds(ticks);
        self.dynamic || self.spans.iter().any(|&(from, to)| from <= time + seconds && time - seconds <= to)
    }

    pub(crate) fn may_draw(&self, ticks: i64) -> bool {
        if self.dynamic {
            return true;
        }
        let time = self.seconds(ticks);
        self.spans.iter().any(|&(from, to)| from <= time && time <= to)
    }
}

fn string(node: &Node) -> Option<String> {
    match node.kind() {
        NodeKind::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// Layer types `pm_render`'s plan never draws from a still, video or
/// image-sequence file: their draws are vectors, text, solids, shaders, 3D
/// objects or nothing. (`precomp` is followed into its composition.)
const NO_FILE_MEDIA: [&str; 10] = [
    "shape",
    "solid",
    "text",
    "captions",
    "null",
    "audio",
    "group",
    "adjustment",
    "shader",
    "extension",
];

/// Whether `comp`, or a composition it nests (a precomp layer's, transitively),
/// has a layer drawn from a still, a video or an image sequence: the only
/// sources `pm_render::Renderer::prepare_media` warms ahead of the playhead
/// (its plan's `Source::Image` and `Source::Video` draws, which only `image`
/// and `video` layers make). Without one, that look-ahead builds a whole
/// plan to find nothing.
///
/// Conservative: the composition's layers are looked at whatever their span
/// or visibility, the project's media table is not (an asset no layer draws
/// is never prepared), and a layer of any type not known to draw no file, or
/// a composition that does not resolve, counts as media.
pub fn draws_visual_media(doc: &pm_model::Document, comp: &str) -> bool {
    use pm_eval::node::{array, member};
    let Ok(resolved) = pm_eval::Comp::resolve(doc, comp) else {
        return true;
    };
    let comps = resolved.root().get("comps");
    // A precomp's composition as the plan finds it (`comps[id]`), or, failing
    // that, however the document resolves the id.
    let layers_of = |id: &str| {
        comps
            .and_then(|comps| comps.get(id))
            .and_then(|nested| array(member(Some(nested), "layers")))
            .or_else(|| pm_eval::Comp::resolve(doc, id).ok().map(|c| c.layers()))
    };
    let first = resolved.layers();
    // Layer arrays already queued: a precomp cycle is walked once.
    let mut seen: Vec<*const Node> = vec![first.as_ptr()];
    let mut stack = vec![first];
    while let Some(layers) = stack.pop() {
        for layer in layers {
            let ty = member(Some(layer), "type").and_then(string);
            match ty.as_deref() {
                Some(kind) if NO_FILE_MEDIA.contains(&kind) => {}
                Some("precomp") => {
                    if let Some(nested) = member(member(Some(layer), "d"), "comp")
                        .and_then(string)
                        .and_then(|id| layers_of(id.as_str()))
                        && !seen.contains(&nested.as_ptr())
                    {
                        seen.push(nested.as_ptr());
                        stack.push(nested);
                    }
                }
                // `image` and `video` (an image sequence is either), and
                // any type this does not know.
                _ => return true,
            }
        }
    }
    false
}

/// [`draws_visual_media`] for the scene last asked about: the frame loop asks
/// on every look-ahead (four times a second while playing), the answer
/// changes only with the document, its content identity or the composition.
#[derive(Default)]
pub(crate) struct VisualMediaCache {
    /// The document (held weakly: its allocation, never its tree, so no other
    /// document can take its address while this is kept), its revision, the
    /// scene's content identity, the composition, and the answer.
    known: Option<(
        std::sync::Weak<pm_model::Document>,
        u64,
        u64,
        String,
        bool,
    )>,
    /// Walks made (tests).
    #[cfg(test)]
    pub(crate) walks: u32,
}

impl VisualMediaCache {
    pub(crate) fn get(
        &mut self,
        doc: &std::sync::Arc<pm_model::Document>,
        content: u64,
        comp: &str,
    ) -> bool {
        if let Some((known, revision, known_content, known_comp, media)) = &self.known
            && std::ptr::eq(known.as_ptr(), std::sync::Arc::as_ptr(doc))
            && *revision == doc.revision()
            && *known_content == content
            && known_comp == comp
        {
            return *media;
        }
        let media = draws_visual_media(doc, comp);
        #[cfg(test)]
        {
            self.walks += 1;
        }
        self.known = Some((
            std::sync::Arc::downgrade(doc),
            doc.revision(),
            content,
            comp.to_owned(),
            media,
        ));
        media
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "Proot";
    fn project(layers: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "id": ROOT, "name": "p", "w": 640, "h": 360, "fps": 30, "dur": 4,
            "bg": "#000000", "revision": 1, "work": [0, 4], "markers": [],
            "assets": {"Aimg": {"name": "a.png", "type": "image", "w": 10, "h": 10}},
            "comps": {"Cpre": {"id": "Cpre", "name": "pre", "w": 100, "h": 100, "fps": 30, "dur": 4,
                "layers": [{"id": "Lin", "type": "image", "from": 0, "dur": 4, "d": {"asset": "Aimg"}}]}},
            "layers": layers,
        })
    }
    fn layer(id: &str, from: f64, dur: f64) -> serde_json::Value {
        serde_json::json!({"id": id, "type": "shape", "name": id, "from": from, "dur": dur,
            "p": {"opacity": {"v": 100}}})
    }
    fn studio(project: &serde_json::Value) -> bool {
        let parsed = pm_model::json::parse(&project.to_string()).unwrap();
        draws_studio(&pm_model::Document::new(Some(parsed), 1), ROOT)
    }
    #[test]
    fn a_composition_the_path_tracer_draws_is_found_through_nesting() {
        let flat = project(serde_json::json!([layer("La", 0., 4.)]));
        assert!(!studio(&flat));
        // A light or a camera alone draws nothing; an object does.
        let mut lit = flat.clone();
        lit["layers"][0]["d"] = serde_json::json!({"definition": "powermove.3d.light"});
        assert!(!studio(&lit));
        let mut object = flat.clone();
        object["layers"][0]["d"] = serde_json::json!({"definition": "powermove.3d.object"});
        assert!(studio(&object));
        // Extruded text or a shape, only while it is a 3D layer.
        let mut extruded = flat.clone();
        extruded["layers"][0]["d"] = serde_json::json!({"extrusion": {"enabled": true}});
        assert!(!studio(&extruded));
        extruded["layers"][0]["threeD"] = serde_json::json!(true);
        assert!(studio(&extruded));
        // A nested composition's object makes its parent's frames 3D too.
        let mut nested = project(serde_json::json!([
            {"id": "Lpre", "type": "precomp", "from": 0, "dur": 4, "d": {"comp": "Cpre"}}
        ]));
        assert!(!studio(&nested));
        nested["comps"]["Cpre"]["layers"][0]["d"] =
            serde_json::json!({"definition": "powermove.3d.object"});
        assert!(studio(&nested));
        // A composition nothing names does not.
        let mut apart = flat;
        apart["comps"]["Cpre"]["layers"][0]["d"] =
            serde_json::json!({"definition": "powermove.3d.object"});
        assert!(!studio(&apart));
    }
    #[cfg(feature = "kernel")]
    #[test]
    fn studio_lookahead_maps_nested_models_through_trim_speed_and_clip_limits() {
        let mut p = project(serde_json::json!([
            {"id":"F","type":"precomp","on":true,"from":1,"dur":1,
             "d":{"comp":"Cpre","speed":{"v":2,"kf":[]},"trim":1}},
            {"id":"R","type":"precomp","on":true,"from":3,"dur":1,
             "d":{"comp":"Cpre","speed":-2,"trim":3}}
        ]));
        let model = |id: &str, from: f64, dur: f64| {
            serde_json::json!({"id":id,"type":"shape","from":from,"dur":dur,"on":true,
                "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"assetId":id}}}}})
        };
        p["comps"]["Cpre"]["layers"] = serde_json::json!([
            model("outside",0.,0.25), model("held",0.5,1.),
            model("short",2.,0.25), model("tail",2.75,1.)
        ]);
        let index = |p: &serde_json::Value| {
            let parsed = pm_model::json::parse(&p.to_string()).unwrap();
            StudioActivity::new(&pm_model::Document::new(Some(parsed), 1), ROOT)
        };
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let mut a = index(&p);
        assert_eq!(a.upcoming_models(0, t / 2), None);
        assert_eq!(a.upcoming_models(0, t), Some(vec!["held".into()]));
        assert_eq!(a.upcoming_models(t, 3 * t / 2), Some(vec!["short".into()]));
        assert_eq!(a.upcoming_models(2 * t, 4 * t),
            Some(vec!["tail".into(), "short".into(), "held".into()]));
        assert_eq!(a.upcoming_models(5 * t, 3 * t),
            Some(vec!["held".into(), "short".into(), "tail".into()]));
        p["layers"][0]["d"]["speed"]["expr"] = "t".into();
        p["layers"][1]["d"]["timeRemap"] = true.into();
        let mut dynamic = index(&p);
        assert_eq!(dynamic.upcoming_models(0, 4 * t), None);
        assert!(dynamic.may_draw(t));

        // Freezing a nested composition should only request the visible model.
        p["layers"][0]["d"] = serde_json::json!({"comp":"Cpre","speed":0,"trim":2.125});
        let mut frozen = index(&p);
        assert_eq!(frozen.upcoming_models(0, 2 * t), Some(vec!["short".into()]));
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn nested_lookahead_bounds_cycles_and_never_limits_root_visibility() {
        let reference = serde_json::json!({"id":"L","type":"precomp","on":true,"from":1,
            "dur":2,"d":{"comp":"Cpre"}});
        let mut p = project(serde_json::json!([reference]));
        p["comps"]["Cpre"]["layers"] = serde_json::json!([reference,
            {"id":"M","type":"shape","on":true,"from":0,"dur":2,
             "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"assetId":"model"}}}}}
        ]);
        let parsed = pm_model::json::parse(&p.to_string()).unwrap();
        let doc = pm_model::Document::new(Some(parsed), 1);
        let mut index = StudioActivity::new(&doc, ROOT);
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        assert_eq!(index.models.len(), 1);
        assert_eq!(index.upcoming_models(0, t), Some(vec!["model".into()]));
        let mut limited = StudioActivity::index(&doc, ROOT, &mut Vec::new(), &mut 1);
        assert!(limited.may_draw(t));
        assert_eq!(limited.upcoming_models(0, 4 * t), None);
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn studio_lookahead_includes_paired_models_at_the_fitted_cut_in_both_directions() {
        let mut p = project(serde_json::json!([
            {"id":"A","type":"shape","from":0,"dur":2,"on":true,
             "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"assetId":"out"}}}},
             "transitionOut":{"type":"crossDissolve","paired":"B","dur":1,"offset":-0.5}},
            {"id":"B","type":"shape","from":2,"dur":2,"on":true,
             "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"assetId":"in"}}}},
             "transitionIn":{"type":"crossDissolve","paired":"A","dur":1,"offset":-0.5}}
        ]));
        let index = |p: &serde_json::Value| {
            let parsed = pm_model::json::parse(&p.to_string()).unwrap();
            StudioActivity::new(&pm_model::Document::new(Some(parsed), 1), ROOT)
        };
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let mut activity = index(&p);
        assert!(activity.may_draw(5 * t)); // Paired cuts still defer visibility to the plan.
        assert_eq!(activity.upcoming_models(t, 5 * t / 4), None);
        assert_eq!(activity.upcoming_models(t, 3 * t / 2), Some(vec!["in".into()]));
        assert_eq!(activity.upcoming_models(3 * t, 5 * t / 2), Some(vec!["out".into()]));

        // A short incoming clip limits both sides of a centred dissolve.
        p["layers"][1]["dur"] = 0.25.into();
        let mut short = index(&p);
        assert_eq!(short.upcoming_models(t, 3 * t / 2), None);
        assert_eq!(short.upcoming_models(t, 7 * t / 4), Some(vec!["in".into()]));
        assert_eq!(short.upcoming_models(3 * t, 5 * t / 2), None);
        assert_eq!(short.upcoming_models(3 * t, 9 * t / 4), Some(vec!["out".into(), "in".into()]));

        // A broken pair must neither extend the cut nor suppress its ordinary layer.
        p["layers"][0]["transitionOut"]["paired"] = "missing".into();
        let mut broken = index(&p);
        assert_eq!(broken.upcoming_models(t, 3 * t / 2), None);
        assert_eq!(broken.upcoming_models(t, 2 * t), Some(vec!["in".into()]));
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn studio_lookahead_finds_short_layers_in_playback_order_and_rearms_on_loop() {
        let model = |id: &str, asset: &str, from: f64, dur: f64, on: bool| {
            serde_json::json!({"id":id,"type":"shape","from":from,"dur":dur,"on":on,
                "d":{"definition":"powermove.3d.object",
                     "data":{"object":{"source":{"assetId":asset}}}}})
        };
        let doc = project(serde_json::json!([
            model("La","late",1.5,0.2,true),
            model("Lb","early",1.1,0.1,true),
            model("Lc","early",1.15,0.05,true),
            model("Ld","off",1.2,0.1,false),
            model("Le","present",0.,4.,true),
            model("Lf","beyond",3.,0.25,true)
        ]));
        let parsed = pm_model::json::parse(&doc.to_string()).unwrap();
        let mut activity = StudioActivity::new(&pm_model::Document::new(Some(parsed), 1), ROOT);
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let forward = || Some(vec!["early".to_string(), "late".to_string()]);
        assert_eq!(activity.upcoming_models(t, 2*t), forward());
        assert_eq!(activity.upcoming_models(t + 1, 2*t + 1), None);
        assert_eq!(activity.upcoming_models(2*t, 2*t), None);
        assert_eq!(activity.upcoming_models(t, 2*t), forward());
        assert_eq!(activity.upcoming_models(2*t, t), Some(vec!["late".into(), "early".into()]));
        let lifetime = activity.lifetime();
        assert!(lifetime.upgrade().is_some());
        drop(activity);
        assert!(lifetime.upgrade().is_none());
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn next_shots_are_the_first_frames_with_models_to_load() {
        let object = |id: &str, from: f64, source: serde_json::Value| {
            serde_json::json!({"id":id,"type":"shape","from":from,"dur":1,"on":id != "off",
                "d":{"definition":"powermove.3d.object","data":{"object":{"source":source}}}})
        };
        let doc = project(serde_json::json!([
            object("code", 2., serde_json::json!({"code":"box(1,1,1)"})),
            object("same", 2., serde_json::json!({"assetId":"model"})),
            // Between two frames: it is first seen on the later one.
            object("between", 1.01, serde_json::json!({"assetId":"other"})),
            object("plain", 1.5, serde_json::json!({"type":"box"})),
            object("off", 1.75, serde_json::json!({"assetId":"model"})),
            object("start", 0., serde_json::json!({"assetId":"model"}))
        ]));
        let parsed = pm_model::json::parse(&doc.to_string()).unwrap();
        let activity = StudioActivity::new(&pm_model::Document::new(Some(parsed), 1), ROOT);
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let frame = (t as f64 / activity.fps) as i64;
        let own = |ticks| NextShot { nested: None, ticks };
        assert_eq!(activity.next_shots(0, 3 * t), [own(t + frame), own(2 * t)]);
        assert_eq!(activity.next_shots(0, 2 * t - 1), [own(t + frame)]);
        assert_eq!(activity.next_shots(t + frame, 3 * t), [own(2 * t)]);
        assert!(activity.next_shots(2 * t, 9 * t).is_empty());
        // Around in a loop, those past its end never come.
        let turns = |start, end| Some(pm_protocol::common::TickRange {
            start: pm_protocol::common::Ticks::new(start).unwrap(),
            end: pm_protocol::common::Ticks::new(end).unwrap(),
        });
        assert!(activity.shots_in_play(0, 9 * t, turns(0, t)).is_empty());
        assert_eq!(activity.shots_in_play(0, 9 * t, turns(9 * t, 10 * t)), activity.next_shots(0, 9 * t));
        // And the one it starts with is wanted again after a cut inside it.
        assert_eq!(activity.shots_in_play(t + 2 * frame, 9 * t, turns(t + frame, 2 * t + frame)), [own(2 * t), own(t + frame)]);
        assert_eq!(activity.shots_in_play(2 * t, 2 * t + frame / 2, turns(t + frame, 2 * t + frame)), []);
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn next_shots_follow_nested_compositions_in_their_own_time() {
        let object = |id: &str, from: f64, dur: f64| {
            serde_json::json!({"id":id,"type":"shape","from":from,"dur":dur,"on":true,
                "d":{"definition":"powermove.3d.object","data":{"object":{"source":{"assetId":id}}}}})
        };
        let precomp = |comp: &str, from: f64, dur: f64, trim: f64, speed: f64| {
            serde_json::json!({"id":format!("in-{comp}"),"type":"precomp","from":from,"dur":dur,"on":true,
                "d":{"comp":comp,"trim":trim,"speed":speed}})
        };
        let mut doc = project(serde_json::json!([precomp("child", 2., 4., 1., 2.)]));
        let mut level = doc["comps"][ROOT].clone();
        // Seen from 1 s on: `gone` never is, `there` is at once.
        level["layers"] = serde_json::json!([
            object("gone", 0., 0.5), object("there", 0., 9.), object("later", 3., 1.),
            object("past", 20., 1.), precomp("grandchild", 5., 1., 0.5, 1.)
        ]);
        doc["comps"]["child"] = level.clone();
        level["layers"] = serde_json::json!([object("deep", 0., 9.)]);
        doc["comps"]["grandchild"] = level;
        let parsed = pm_model::json::parse(&doc.to_string()).unwrap();
        let activity = StudioActivity::new(&pm_model::Document::new(Some(parsed), 1), ROOT);
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let inside = |comp: &str, ticks| NextShot { nested: Some(comp.into()), ticks };
        assert_eq!(activity.next_shots(0, 9 * t), [
            inside("child", t), inside("child", 3 * t), inside("grandchild", t / 2),
        ]);
        assert_eq!(activity.next_shots(2 * t, 3 * t), [inside("child", 3 * t)]);
    }

    #[cfg(feature = "kernel")]
    #[test]
    fn lookahead_preserves_simultaneous_cut_order_and_limits_unique_assets() {
        let mut activity = StudioActivity::default();
        // Three placements per asset. Starts tie, but endpoints run in reverse
        // layer order. A backwards seek must pick the latest end first.
        for i in 0..20 {
            for _ in 0..3 {
                activity.models.push((1., 2. + i as f64 / 32., format!("asset{i}")));
            }
        }
        activity.index_model_entries();
        let t = pm_protocol::common::TICKS_PER_SECOND as i64;
        let names = |ids: Vec<usize>| Some(ids.into_iter().map(|i| format!("asset{i}")).collect());
        assert_eq!(activity.upcoming_models(0, t), names((0..16).collect()));
        assert_eq!(activity.upcoming_models(1, t), None);
        assert_eq!(activity.upcoming_models(3*t, 2*t), names((4..20).rev().collect()));
        assert_eq!(activity.upcoming_models(2*t, t), None);
        assert_eq!(activity.upcoming_models(0, t), names((0..16).collect()));
    }

    fn digests(project: &serde_json::Value, whole: bool) -> Vec<[u8; 32]> {
        let parsed = pm_model::json::parse(&project.to_string()).unwrap();
        let doc = pm_model::Document::new(Some(parsed), 1);
        frame_digests(&doc, ROOT, Rate::FPS_30, 120, whole).unwrap()
    }
    /// Frames whose digest differs between two documents.
    fn changed(a: &serde_json::Value, b: &serde_json::Value) -> Vec<i64> {
        changed_with(a, b, false)
    }
    fn changed_with(a: &serde_json::Value, b: &serde_json::Value, whole: bool) -> Vec<i64> {
        let (a, b) = (digests(a, whole), digests(b, whole));
        (0..a.len() as i64)
            .filter(|&n| a[n as usize] != b[n as usize])
            .collect()
    }
    fn frames(range: std::ops::Range<i64>) -> Vec<i64> {
        range.collect()
    }

    /// Editing a layer changes the frames it draws in (and the motion-blur
    /// margin each side), nothing else; bookkeeping changes nothing at all.
    #[test]
    fn an_edit_changes_only_the_frames_its_layer_draws() {
        let a = project(serde_json::json!([
            layer("L1", 0., 1.),
            layer("L2", 2., 1.)
        ]));
        let mut b = a.clone();
        b["layers"][1]["p"]["opacity"]["v"] = 50.into();
        assert_eq!(changed(&a, &b), frames(58..92));
        let mut c = a.clone();
        c["revision"] = 2.into();
        c["work"] = serde_json::json!([1, 2]);
        c["edits"] = serde_json::json!([{"by": "agent"}]);
        assert!(changed(&a, &c).is_empty());
        // Moving a layer changes where it was and where it is now.
        let mut d = a.clone();
        d["layers"][0]["from"] = 3.into();
        let moved = changed(&a, &d);
        assert!(moved.contains(&0) && moved.contains(&100) && !moved.contains(&70));
    }

    /// What a drawn layer names is part of its frames: its parent (drawn
    /// or not), a precomp and its assets.
    #[test]
    fn named_layers_compositions_and_assets_are_inputs() {
        let mut child = layer("L1", 0., 1.);
        child["parent"] = "Lnull".into();
        let mut parent = layer("Lnull", 3., 1.);
        parent["type"] = "null".into();
        let mut pre = layer("Lpre", 2., 1.);
        pre["type"] = "comp".into();
        pre["d"] = serde_json::json!({"comp": "Cpre"});
        let a = project(serde_json::json!([child, parent, pre]));
        let mut b = a.clone();
        b["layers"][1]["p"]["opacity"]["v"] = 20.into();
        // The parent's own span (3-4 s) and its child's (0-1 s).
        let parent = changed(&a, &b);
        assert!(parent.contains(&0) && parent.contains(&100) && !parent.contains(&70));
        let mut c = a.clone();
        c["comps"]["Cpre"]["layers"][0]["from"] = 1.into();
        assert_eq!(changed(&a, &c), frames(58..92));
        let mut d = a.clone();
        d["assets"]["Aimg"]["name"] = "b.png".into();
        assert_eq!(changed(&a, &d), frames(58..92));
    }

    /// Composition fields change every frame; a solo switch or an
    /// expression addressing other layers makes every edit change every
    /// frame.
    #[test]
    fn couplings_beyond_names_change_every_frame() {
        let a = project(serde_json::json!([
            layer("L1", 0., 1.),
            layer("L2", 2., 1.)
        ]));
        let mut b = a.clone();
        b["bg"] = "#ffffff".into();
        assert_eq!(changed(&a, &b).len(), 120);
        let mut expr = a.clone();
        expr["layers"][0]["p"]["opacity"]["expr"] = "comp.layers[1].p.opacity.v".into();
        let mut edited = expr.clone();
        edited["layers"][1]["p"]["opacity"]["v"] = 10.into();
        assert_eq!(changed(&expr, &edited).len(), 120);
        // An expression that does not compile proves nothing.
        let mut broken = a.clone();
        broken["layers"][0]["p"]["opacity"]["expr"] = "value +".into();
        let mut edited = broken.clone();
        edited["layers"][1]["p"]["opacity"]["v"] = 10.into();
        assert_eq!(changed(&broken, &edited).len(), 120);
        // One reading its own layer and the composition's parameters keeps
        // edits local (the layer and the composition's fields are inputs).
        let mut own = a.clone();
        own["layers"][0]["p"]["opacity"]["expr"] = "layer.from + param('speed') * t".into();
        let mut edited = own.clone();
        edited["layers"][1]["p"]["opacity"]["v"] = 10.into();
        assert_eq!(changed(&own, &edited), frames(58..92));
        // A time-only expression keeps edits local.
        let mut wiggle = a.clone();
        wiggle["layers"][0]["p"]["opacity"]["expr"] = "wiggle(2, 10)".into();
        let mut edited = wiggle.clone();
        edited["layers"][1]["p"]["opacity"]["v"] = 10.into();
        assert_eq!(changed(&wiggle, &edited), frames(58..92));
        let mut solo = a.clone();
        solo["layers"][0]["solo"] = true.into();
        let mut edited = solo.clone();
        edited["layers"][1]["p"]["opacity"]["v"] = 10.into();
        assert_eq!(changed(&solo, &edited).len(), 120);
    }

    /// `sample` and `motionPath` read another layer's channels whatever its
    /// span, and name it inside the expression's text: an edit to a layer
    /// that is not drawn at a frame changes the frame that samples it.
    #[test]
    fn a_sampled_layer_changes_the_frames_that_sample_it() {
        for source in [
            "sample('L2', 'opacity', 0)",
            "t > 9 ? 0 : motionPath('L2', 'position.x', 0.5, 0, 1)",
        ] {
            let mut a = project(serde_json::json!([
                layer("L1", 0., 1.),
                layer("L2", 3., 1.)
            ]));
            a["layers"][0]["p"]["opacity"]["expr"] = source.into();
            let mut b = a.clone();
            b["layers"][1]["p"]["opacity"]["v"] = 10.into();
            assert!(changed(&a, &b).contains(&0), "{source}");
        }
    }

    /// `idx` is the layer's position among all layers: one added before it,
    /// drawn at the frame or not, changes the frames it draws in, and only
    /// those of layers that read it.
    #[test]
    fn a_layer_index_is_an_input_where_idx_is_read() {
        let mut a = project(serde_json::json!([
            layer("L1", 0., 1.),
            layer("L2", 2., 1.)
        ]));
        a["layers"][0]["p"]["opacity"]["expr"] = "idx * 100".into();
        let mut b = a.clone();
        b["layers"]
            .as_array_mut()
            .unwrap()
            .insert(0, layer("L0", 3., 1.));
        let moved = changed(&a, &b);
        assert!(moved.contains(&0), "L1's index changed: {moved:?}");
        assert!(!moved.contains(&70), "L2 reads no index: {moved:?}");
    }

    /// A group's transitions time from all its members: moving a member
    /// that isn't drawn at a frame still changes the frames its siblings
    /// draw in.
    #[test]
    fn a_group_member_changes_its_siblings_frames() {
        let mut group = layer("Lgroup", 0., 4.);
        group["type"] = "group".into();
        group["transitionIn"] = serde_json::json!({"type": "fade", "duration": 0.5});
        let mut first = layer("L1", 0., 1.);
        first["group"] = "Lgroup".into();
        let mut second = layer("L2", 2., 1.);
        second["group"] = "Lgroup".into();
        let a = project(serde_json::json!([group, first, second]));
        let mut b = a.clone();
        b["layers"][2]["from"] = 2.5.into();
        assert!(changed(&a, &b).contains(&10), "frame 10 draws L1 only");
    }

    /// With raster overrides, whose reads of the document aren't tracked,
    /// any edit changes every frame.
    #[test]
    fn overrides_key_every_frame_on_the_whole_document() {
        let a = project(serde_json::json!([
            layer("L1", 0., 1.),
            layer("L2", 2., 1.)
        ]));
        let mut b = a.clone();
        b["layers"][1]["p"]["opacity"]["v"] = 50.into();
        assert_eq!(changed_with(&a, &b, true).len(), 120);
        assert_eq!(changed_with(&a, &b, false), frames(58..92));
    }

    /// The margin follows the shutter: a two-frame shutter half reaches
    /// further than one frame each side.
    #[test]
    fn the_motion_margin_follows_the_shutter() {
        let mut a = project(serde_json::json!([
            layer("L1", 0., 1.),
            layer("L2", 2., 1.)
        ]));
        a["shutter"] = 4.into();
        let mut b = a.clone();
        b["layers"][1]["p"]["opacity"]["v"] = 50.into();
        assert_eq!(changed(&a, &b), frames(57..93));
    }
}

#[cfg(test)]
mod visual_media_tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Arc;

    const ROOT: &str = "Proot";

    fn layer(id: &str, ty: &str) -> Value {
        json!({"id": id, "type": ty, "name": id, "from": 0, "dur": 4, "d": {}})
    }
    fn media(id: &str, ty: &str, asset: &str) -> Value {
        json!({"id": id, "type": ty, "name": id, "from": 0, "dur": 4, "d": {"asset": asset}})
    }
    fn precomp(id: &str, comp: &str) -> Value {
        json!({"id": id, "type": "precomp", "name": id, "from": 0, "dur": 4, "d": {"comp": comp}})
    }
    fn comp(id: &str, layers: Value) -> Value {
        json!({"id": id, "name": id, "w": 100, "h": 100, "fps": 30, "dur": 4, "layers": layers})
    }
    /// Every layer type that draws no file, as `launch.pmv`'s `Main` has them.
    fn no_media_layers() -> Value {
        let mut group = layer("Lgroup", "group");
        group["d"] = json!({});
        let mut member = layer("Lmember", "text");
        member["group"] = json!("Lgroup");
        let mut hidden = layer("Lhidden", "shape");
        hidden["on"] = json!(false);
        json!([
            layer("Ltext", "text"),
            layer("Lcaptions", "captions"),
            layer("Lshape", "shape"),
            layer("Lsolid", "solid"),
            layer("Lshader", "shader"),
            media("Laudio", "audio", "Aaudio"),
            group,
            member,
            hidden,
            layer("Ladjust", "adjustment"),
            layer("Lnull", "null"),
            layer("Lext", "extension"),
        ])
    }
    /// A project whose media table holds a still, a video and an audio file,
    /// and whose `comps` hold one composition with a still, one with a video,
    /// and `extra`.
    fn project(layers: Value, extra: &[(&str, Value)]) -> Value {
        let mut comps = serde_json::Map::new();
        comps.insert(
            "Cimg".into(),
            comp("Cimg", json!([media("Limg", "image", "Aimg")])),
        );
        comps.insert(
            "Cvid".into(),
            comp("Cvid", json!([media("Lvid", "video", "Avid")])),
        );
        for (id, c) in extra {
            comps.insert((*id).into(), c.clone());
        }
        json!({
            "id": ROOT, "name": "p", "w": 640, "h": 360, "fps": 30, "dur": 4,
            "bg": "#000000", "revision": 1, "work": [0, 4], "markers": [],
            "assets": {
                "Aimg": {"name": "Pasted Image.png", "type": "image", "w": 10, "h": 10},
                "Avid": {"name": "clip.mov", "type": "video", "w": 10, "h": 10},
                "Aaudio": {"name": "GOOD TIMES.mp3", "type": "audio"},
            },
            "comps": comps,
            "layers": layers,
        })
    }
    fn doc(project: &Value, revision: u64) -> pm_model::Document {
        let parsed = pm_model::json::parse(&project.to_string()).unwrap();
        pm_model::Document::new(Some(parsed), revision)
    }
    fn visual(project: &Value, comp: &str) -> bool {
        draws_visual_media(&doc(project, 1), comp)
    }

    #[test]
    fn a_composition_without_stills_or_videos_has_none_whatever_the_media_table_holds() {
        let p = project(no_media_layers(), &[]);
        // The media table holds a still and a video, and other compositions
        // draw them; this one does not.
        assert!(!visual(&p, ROOT));
        // `launch.pmv`: Main is not the open composition and has no file
        // media layer, while the open one does.
        let main = comp("Cmain", no_media_layers());
        let p = project(json!([media("Limg", "image", "Aimg")]), &[("Cmain", main)]);
        assert!(!visual(&p, "Cmain"));
        assert!(visual(&p, ROOT));
        // Nothing at all.
        assert!(!visual(&project(json!([]), &[]), ROOT));
    }

    #[test]
    fn a_still_video_or_sequence_layer_is_found() {
        for (ty, asset) in [("image", "Aimg"), ("video", "Avid")] {
            let mut layers = no_media_layers();
            layers
                .as_array_mut()
                .unwrap()
                .push(media("Lfile", ty, asset));
            assert!(visual(&project(layers.clone(), &[]), ROOT), "{ty}");
            // Hidden, or outside the composition's time: still found.
            let last = layers.as_array().unwrap().len() - 1;
            layers[last]["on"] = json!(false);
            layers[last]["from"] = json!(100);
            assert!(visual(&project(layers, &[]), ROOT), "{ty} hidden");
        }
        // An image sequence is a video (or image) layer of a sequence asset.
        let mut p = project(json!([media("Lseq", "video", "Aseq")]), &[]);
        p["assets"]["Aseq"] = json!({"name": "seq_0001.png", "type": "video",
            "sequence": {"pattern": "seq_####.png", "first": 1, "last": 10}});
        assert!(visual(&p, ROOT));
        // The other compositions directly.
        let p = project(json!([]), &[]);
        assert!(visual(&p, "Cimg"));
        assert!(visual(&p, "Cvid"));
    }

    #[test]
    fn a_type_it_does_not_know_or_a_composition_that_does_not_resolve_counts_as_media() {
        assert!(visual(&project(json!([layer("Lnew", "hologram")]), &[]), ROOT));
        let mut untyped = layer("Lnone", "text");
        untyped.as_object_mut().unwrap().remove("type");
        assert!(visual(&project(json!([untyped]), &[]), ROOT));
        assert!(visual(&project(json!([]), &[]), "Cmissing"));
    }

    #[test]
    fn nested_compositions_are_followed_and_a_cycle_ends() {
        // Root → A → B → the still.
        let a = comp("Ca", json!([layer("Lshape", "shape"), precomp("Lb", "Cb")]));
        let b = comp("Cb", json!([precomp("Limg", "Cimg")]));
        let p = project(json!([precomp("La", "Ca")]), &[("Ca", a), ("Cb", b)]);
        assert!(visual(&p, ROOT));
        // A ↔ B with nothing drawn from a file: the walk ends, none.
        let a = comp("Ca", json!([layer("Ltext", "text"), precomp("Lb", "Cb")]));
        let b = comp("Cb", json!([precomp("La", "Ca"), precomp("Lself", "Cb")]));
        let p = project(
            json!([precomp("La", "Ca"), precomp("Lroot", ROOT)]),
            &[("Ca", a.clone()), ("Cb", b.clone())],
        );
        assert!(!visual(&p, ROOT));
        assert!(!visual(&p, "Ca"));
        // The same cycle with a video behind it.
        let mut b = b;
        b["layers"]
            .as_array_mut()
            .unwrap()
            .push(precomp("Lvid", "Cvid"));
        let p = project(json!([precomp("La", "Ca")]), &[("Ca", a), ("Cb", b)]);
        assert!(visual(&p, ROOT));
        // A precomp of a composition that does not exist draws nothing.
        assert!(!visual(&project(json!([precomp("Lx", "Cgone")]), &[]), ROOT));
    }

    #[test]
    fn the_answer_is_kept_per_document_revision_content_and_composition() {
        let main = comp("Cmain", no_media_layers());
        let without = project(json!([media("Limg", "image", "Aimg")]), &[("Cmain", main)]);
        let mut cache = VisualMediaCache::default();
        let one = Arc::new(doc(&without, 1));
        assert!(!cache.get(&one, 7, "Cmain"));
        assert!(!cache.get(&one, 7, "Cmain"));
        assert_eq!(cache.walks, 1, "asked again, walked once");
        // Another composition of the same document.
        assert!(cache.get(&one, 7, ROOT));
        assert_eq!(cache.walks, 2);
        assert!(!cache.get(&one, 7, "Cmain"));
        assert_eq!(cache.walks, 3);
        // Another content identity.
        assert!(!cache.get(&one, 8, "Cmain"));
        assert_eq!(cache.walks, 4);
        // An edit: a video added to Main, at the next revision.
        let mut with = without.clone();
        with["comps"]["Cmain"]["layers"]
            .as_array_mut()
            .unwrap()
            .push(media("Lvid", "video", "Avid"));
        let two = Arc::new(doc(&with, 2));
        assert!(cache.get(&two, 8, "Cmain"));
        assert_eq!(cache.walks, 5);
        assert!(cache.get(&two, 8, "Cmain"));
        assert_eq!(cache.walks, 5);
        // Another document of the same revision and content (the old one
        // gone) is looked at again, never taken for the one before.
        drop(one);
        drop(two);
        let three = Arc::new(doc(&without, 2));
        assert!(!cache.get(&three, 8, "Cmain"));
        assert_eq!(cache.walks, 6);
    }
}
