//! The planning context every command runs in.
//!
//! A [`Cx`] holds the transaction's scratch tree. Writes apply to it at
//! once, so a command that edits in several steps (insert a group, then move
//! layers into it) reads its own earlier writes, exactly as the old code
//! read what it wrote a line earlier. [`Cx::finish`] returns the operations
//! in order; the store applies them to its own scratch tree again and
//! captures their inverses.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use pm_model::ops::diff_node_ops;
use pm_model::patch::{Patch, PathPart};
use pm_model::{Document, JsString, Node, NodeKind, Op, Value};

use super::Origin;
use super::hierarchy::Hierarchy;
use crate::error::CommandError;
use crate::model::{self, LayerLoc, str_of};

/// A fresh id: a prefix (`L` layers, `k` keyframes, `K` masks, `C`
/// compositions, `fx` effects) and twelve base-36 characters, so two people
/// editing one project apart don't make the same one. Older files have seven.
pub fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    static SEED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let seed = *SEED.get_or_init(|| {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default(),
        );
        h.finish()
    });
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    // splitmix64 of seed + n: distinct per call, unpredictable across runs.
    let mut z = seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = String::with_capacity(prefix.len() + 12);
    out.push_str(prefix);
    for _ in 0..12 {
        out.push(DIGITS[(z % 36) as usize] as char);
        z /= 36;
    }
    out
}

/// The scratch state of one command.
pub struct Cx<'a> {
    base: &'a Node,
    pub(super) selection: Option<&'a crate::selection::Selection>,
    pub(super) project: Option<&'a str>,
    pub(super) state: Option<&'a crate::state::StateSnapshot>,
    pub(super) text: Option<&'a crate::text_host::SharedTextHost>,
    origin: Origin,
    pub(super) layer_index: Option<&'a model::LayerIndex>,
    /// The group tree of each composition asked about, as written so far.
    hierarchies: RefCell<Vec<(Option<String>, Rc<Hierarchy>)>>,
    doc: Document,
    ops: Vec<Op>,
    revision: u64,
}

impl<'a> Cx<'a> {
    pub(crate) fn new(root: &'a Node, origin: Origin) -> Cx<'a> {
        Self::new_at(root, origin, 0)
    }

    pub(super) fn new_at(root: &'a Node, origin: Origin, revision: u64) -> Cx<'a> {
        Cx {
            base: root,
            selection: None,
            project: None,
            state: None,
            text: None,
            origin,
            layer_index: None,
            hierarchies: RefCell::default(),
            doc: Document::from_root(Some(root.clone()), revision),
            ops: Vec::new(),
            revision,
        }
    }

    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// The tree the command started from.
    pub fn base(&self) -> &'a Node {
        self.base
    }

    /// The scratch tree as written so far.
    pub fn root(&self) -> &Node {
        self.doc.root().unwrap_or(self.base)
    }

    pub fn lookup(&self, path: &[PathPart]) -> Option<&Node> {
        self.root().lookup(path)
    }

    /// The value at `path` (cloned), `None` when absent.
    pub fn value_at(&self, path: &[PathPart]) -> Option<Value> {
        self.lookup(path).map(Node::to_value)
    }

    /// The operations written, in order.
    pub(crate) fn finish(self) -> Vec<Op> {
        self.ops
    }

    pub(super) fn into_document(self) -> Document {
        self.doc
    }

    // ── writes ─────────────────────────────────────────────────────────────

    /// Applies one operation to the scratch tree and records it.
    pub fn write(&mut self, op: Op) -> Result<(), CommandError> {
        // The index and the group trees read ids, types, groups, locks and
        // which layers a composition holds.
        if (self.layer_index.is_some() || !self.hierarchies.get_mut().is_empty())
            && model::changes_layer_index(std::slice::from_ref(&op), true)
        {
            self.layer_index = None;
            self.hierarchies.get_mut().clear();
        }
        self.revision += 1;
        self.doc
            .apply_ops_at(std::slice::from_ref(&op), self.revision)
            .map_err(|e| CommandError::Malformed(e.to_string()))?;
        self.ops.push(op);
        Ok(())
    }

    /// Sets the member at `path` (written only when it differs).
    pub fn set(&mut self, path: Vec<PathPart>, value: Value) -> Result<(), CommandError> {
        if self
            .lookup(&path)
            .is_some_and(|n| super::values::same(n, &value))
        {
            return Ok(());
        }
        self.write(Op::Leaf(Patch::set(path, value)))
    }

    /// Removes the member at `path` (when present).
    pub fn remove(&mut self, path: Vec<PathPart>) -> Result<(), CommandError> {
        if self.lookup(&path).is_none() {
            return Ok(());
        }
        self.write(Op::Leaf(Patch::delete(path)))
    }

    /// Replaces the subtree at `path` with `after`, writing only the
    /// difference (leaf sets, and id-keyed inserts/deletes/orders inside
    /// arrays of records).
    pub fn replace(&mut self, path: Vec<PathPart>, after: Value) -> Result<(), CommandError> {
        let next = Node::from_value(after, self.revision + 1);
        let ops = diff_node_ops(self.lookup(&path), Some(&next));
        for op in ops {
            self.write(prefixed(op, &path))?;
        }
        Ok(())
    }

    // ── layers ─────────────────────────────────────────────────────────────

    /// Finds a layer (open composition first, then the others).
    pub fn find(&self, layer_id: &str) -> Result<LayerLoc, CommandError> {
        let loc = match self.layer_index {
            Some(index) => index.find(layer_id).map(|(loc, _)| loc),
            None => model::find_layer(self.root(), layer_id),
        };
        loc.ok_or_else(|| CommandError::LayerNotFound(layer_id.to_owned()))
    }

    pub fn layer_node(&self, loc: &LayerLoc) -> Result<&Node, CommandError> {
        model::layer_at(self.root(), loc)
            .ok_or_else(|| CommandError::Malformed("a layer moved during the edit".into()))
    }

    /// The layer as a value, with its location.
    pub fn layer(&self, layer_id: &str) -> Result<(LayerLoc, Value), CommandError> {
        let loc = self.find(layer_id)?;
        let value = self.layer_node(&loc)?.to_value();
        Ok((loc, value))
    }

    /// [`Cx::layer`] refusing a locked layer (or one inside a locked group).
    pub fn layer_mut_checked(&self, layer_id: &str) -> Result<(LayerLoc, Value), CommandError> {
        let loc = self.find(layer_id)?;
        self.check_lock(&loc, layer_id)?;
        let value = self.layer_node(&loc)?.to_value();
        Ok((loc, value))
    }

    /// The old lock rule (`lockedMessage`).
    pub fn check_lock(&self, loc: &LayerLoc, layer_id: &str) -> Result<(), CommandError> {
        let layer = self.layer_node(loc)?;
        match self.layer_index.and_then(|index| index.find(layer_id)) {
            Some((indexed, locked)) if indexed == *loc => {
                super::spine::check_layer_lock(layer, layer_id, locked)
            }
            _ => super::spine::check_layer_lock(layer, layer_id, self.locked(loc, layer)),
        }
    }

    /// Whether `layer` (at `loc`) or a group above it is locked.
    fn locked(&self, loc: &LayerLoc, layer: &Node) -> bool {
        layer.get("lock").and_then(model::bool_of) == Some(true)
            || (layer
                .get("group")
                .and_then(str_of)
                .is_some_and(|g| !g.is_empty())
                && self.hierarchy(loc.comp_id.as_deref()).locked(loc.index))
    }

    /// The group tree of a composition (`None`: the open one): built on first
    /// use, and again after a write that can change it.
    pub(crate) fn hierarchy(&self, comp: Option<&str>) -> Rc<Hierarchy> {
        let id = self.comp_id(comp);
        if let Some((_, tree)) = self.hierarchies.borrow().iter().find(|(c, _)| *c == id) {
            return tree.clone();
        }
        let tree = Rc::new(match self.comp_node(comp) {
            Ok(comp) => Hierarchy::of_nodes(model::layers_of(comp)),
            Err(_) => Hierarchy::default(),
        });
        self.hierarchies.borrow_mut().push((id, tree.clone()));
        tree
    }

    /// Every layer of every composition: the open one first.
    pub fn all_layers(&self) -> Vec<LayerLoc> {
        let root = self.root();
        let open = model::open_comp_id(root);
        let mut comps = vec![open.clone()];
        if open.is_some()
            && let Some(NodeKind::Object(map)) = root.get("comps").map(Node::kind)
        {
            for (k, _) in map.iter() {
                if let Some(k) = k.as_str()
                    && Some(k) != open.as_deref()
                {
                    comps.push(Some(k.to_owned()));
                }
            }
        }
        let mut out = Vec::new();
        for comp_id in comps {
            if let Some(comp) = model::comp_node(root, comp_id.as_deref()) {
                for index in 0..model::layers_of(comp).count() {
                    out.push(LayerLoc {
                        comp_id: comp_id.clone(),
                        index,
                    });
                }
            }
        }
        out
    }

    /// A measure for an edit kernel. Text that needs real fonts is refused
    /// without a host; layers without text never touch the measure.
    pub fn measure(
        &self,
        needs_fonts: bool,
    ) -> Result<Box<dyn pm_eval::text_geom::TextMeasure>, CommandError> {
        match self.text {
            Some(host) => Ok(host.0.measure()),
            None if needs_fonts => Err(CommandError::Invalid(
                crate::queries::QueryError::NeedsFonts.to_string(),
            )),
            None => Ok(Box::new(crate::text_host::NoFonts)),
        }
    }

    /// The geometry host for bounds that can meet 3D objects. Commands hold no
    /// model assets, so imported models stand in as their recorded boxes.
    pub fn group_host(&self) -> super::groups::GroupHost {
        let mut host = super::groups::GroupHost(Default::default());
        let Some(assets) = self.root().get("assets") else {
            return host;
        };
        for (id, _) in pm_eval::node::entries(assets) {
            let id = id.to_string_lossy();
            if let Some(corners) = crate::queries::model_box(self.root(), &id) {
                host.0.boxes.insert(id, corners);
            }
        }
        host
    }

    /// What measures `layer` in its own space: a 3D object's bounds are where
    /// it shows in the frame, so only a group can enclose one.
    pub fn bounds_host(&self, layer: &Node) -> Box<dyn pm_eval::bounds::LayerHost> {
        if layer.get("type").and_then(model::str_of) == Some("group") {
            Box::new(self.group_host())
        } else {
            Box::new(pm_eval::bounds::NoHost)
        }
    }

    /// Refuses a plan whose measurements met a failed font registry.
    pub fn check_fonts(&self) -> Result<(), CommandError> {
        match self.text.and_then(|host| host.0.take_failure()) {
            Some(why) => Err(CommandError::Invalid(format!("Fonts unavailable: {why}"))),
            None => Ok(()),
        }
    }

    /// Runs an engine edit kernel (`pm_edit`) over the scratch tree for
    /// composition `comp` and writes the operations it returns. A kernel's
    /// legacy throw becomes [`CommandError::Invalid`] with its message.
    pub fn kernel<R>(
        &mut self,
        comp: Option<&str>,
        f: impl FnOnce(&mut pm_edit::Edit<'_>) -> pm_eval::JsResult<R>,
    ) -> Result<R, CommandError> {
        let comp_id = self
            .comp_id(comp)
            .ok_or_else(|| CommandError::Malformed("the project has no compositions".into()))?;
        let open = model::open_comp_id(self.root()).unwrap_or_else(|| comp_id.clone());
        let doc = Document::from_root(Some(self.root().clone()), self.revision);
        let ids = pm_edit::IdSource::new(new_id(""), 1);
        let engine: std::sync::Arc<dyn pm_eval::ExpressionEngine> =
            std::sync::Arc::new(pm_wasm::expr::PmExpressions);
        let (result, ops) = {
            let mut edit = pm_edit::Edit::new(&doc, &comp_id, &open, Some(engine), ids)
                .map_err(|e| CommandError::Invalid(e.message))?;
            let result = f(&mut edit).map_err(|e| CommandError::Invalid(e.message))?;
            (result, edit.finish())
        };
        for op in ops {
            self.write(op)?;
        }
        Ok(result)
    }

    /// Writes an edited copy of a layer back (only what changed).
    pub fn put_layer(&mut self, loc: &LayerLoc, layer: Value) -> Result<(), CommandError> {
        self.replace(loc.path(), layer)
    }

    // ── compositions ───────────────────────────────────────────────────────

    /// `None` resolves to the open composition.
    pub fn comp_id(&self, comp: Option<&str>) -> Option<String> {
        comp.map(str::to_owned)
            .or_else(|| model::open_comp_id(self.root()))
    }

    pub fn comp_node(&self, comp: Option<&str>) -> Result<&Node, CommandError> {
        let id = self.comp_id(comp);
        model::comp_node(self.root(), id.as_deref())
            .filter(|c| matches!(c.kind(), NodeKind::Object(_)))
            .ok_or_else(|| CommandError::CompNotFound(id.unwrap_or_default()))
    }

    /// `['comps', id]` (or `[]` for a project without compositions).
    pub fn comp_path(&self, comp: Option<&str>) -> Vec<PathPart> {
        model::comp_path(self.comp_id(comp).as_deref())
    }

    /// The composition's frame rate (`PM.proj.fps`, 30 when unusable).
    pub fn fps(&self, comp: Option<&str>) -> f64 {
        self.comp_node(comp)
            .ok()
            .and_then(|c| c.get("fps"))
            .and_then(model::number_of)
            .filter(|f| f.is_finite() && *f > 0.0)
            .unwrap_or(30.0)
    }

    /// The composition's duration (`PM.proj.dur`).
    pub fn duration(&self, comp: Option<&str>) -> f64 {
        self.comp_node(comp)
            .ok()
            .and_then(|c| c.get("dur"))
            .and_then(model::number_of)
            .unwrap_or(0.0)
    }

    /// The layer ids of a composition, in stack order.
    pub fn layer_ids(&self, comp: Option<&str>) -> Vec<String> {
        self.comp_node(comp)
            .map(|c| {
                model::layers_of(c)
                    .filter_map(|l| l.get("id").and_then(str_of).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The layers of a composition as values.
    pub fn layers(&self, comp: Option<&str>) -> Vec<Value> {
        self.comp_node(comp)
            .map(|c| model::layers_of(c).map(Node::to_value).collect())
            .unwrap_or_default()
    }

    /// The layer nodes of a composition, in stack order.
    pub(crate) fn layer_nodes(&self, comp: Option<&str>) -> &[Node] {
        let layers = self.comp_node(comp).ok().and_then(|c| c.get("layers"));
        match layers.map(Node::kind) {
            Some(NodeKind::Array(items)) => items.as_slice(),
            _ => &[],
        }
    }

    /// The layers of a composition with only what stacking, grouping and
    /// lock rules read: id, type, name, group, parent, lock, solo and matte
    /// source.
    pub fn layer_stack(&self, comp: Option<&str>) -> Vec<Value> {
        self.layer_fields(
            comp,
            &[
                "id",
                "type",
                "name",
                "group",
                "parent",
                "lock",
                "solo",
                "matteSource",
            ],
        )
    }

    /// The layers of a composition as values holding only `fields`.
    pub(crate) fn layer_fields(&self, comp: Option<&str>, fields: &[&str]) -> Vec<Value> {
        let head = |layer: &Node| {
            Value::Object(
                fields
                    .iter()
                    .filter_map(|&k| Some((k.into(), layer.get(k)?.to_value())))
                    .collect(),
            )
        };
        self.layer_nodes(comp).iter().map(head).collect()
    }

    /// `['comps', id, 'layers']`.
    pub fn layers_path(&self, comp: Option<&str>) -> Vec<PathPart> {
        let mut p = self.comp_path(comp);
        p.push("layers".into());
        p
    }

    /// Inserts a layer record at `index` of a composition.
    pub fn insert_layer(
        &mut self,
        comp: Option<&str>,
        index: usize,
        layer: Value,
    ) -> Result<(), CommandError> {
        let path = self.layers_path(comp);
        self.write(Op::Insert {
            path,
            index: index as u32,
            value: layer,
        })
    }

    /// Removes a layer record by id.
    pub fn delete_layer(&mut self, comp: Option<&str>, id: &str) -> Result<(), CommandError> {
        let path = self.layers_path(comp);
        self.write(Op::Delete {
            path,
            id: JsString::from(id),
        })
    }

    /// Reorders a composition's layers into `ids` (a permutation).
    pub fn order_layers(&mut self, comp: Option<&str>, ids: &[String]) -> Result<(), CommandError> {
        if self.layer_ids(comp) == ids {
            return Ok(());
        }
        let path = self.layers_path(comp);
        self.write(Op::Order {
            path,
            ids: ids.iter().map(|s| JsString::from(s.as_str())).collect(),
        })
    }
}

fn prefixed(op: Op, prefix: &[PathPart]) -> Op {
    let join = |path: Vec<PathPart>| {
        let mut full = prefix.to_vec();
        full.extend(path);
        full
    };
    match op {
        Op::Leaf(mut patch) => {
            patch.path = join(std::mem::take(&mut patch.path));
            Op::Leaf(patch)
        }
        Op::Order { path, ids } => Op::Order {
            path: join(path),
            ids,
        },
        Op::Insert { path, index, value } => Op::Insert {
            path: join(path),
            index,
            value,
        },
        Op::Delete { path, id } => Op::Delete {
            path: join(path),
            id,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_twelve_characters_after_the_prefix_and_do_not_repeat() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            let id = new_id("k");
            assert_eq!(id.len(), 13);
            assert!(id.starts_with('k'));
            assert!(seen.insert(id));
        }
    }
}
