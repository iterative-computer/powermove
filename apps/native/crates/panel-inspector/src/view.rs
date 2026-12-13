use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use pm_kernel::model;
use pm_kernel::{
    Ack, Caller, KernelFailure, KernelHandle, Pending, Published, QueryError, QueryMirror, Request,
};
use pm_model::{JsString, Map, Node, NodeKind, Value};

use crate::{Binding, EffectClipboard, EffectSelection};

#[derive(Clone, Debug, PartialEq)]
pub enum InspectorError {
    MissingLayer(String),
    MissingProperty(PropertyId),
    MissingEffect(String),
    MissingDefinition(String),
    InvalidInput,
    EmptyEdit,
    Query(QueryError),
}
impl From<QueryError> for InspectorError {
    fn from(error: QueryError) -> Self {
        Self::Query(error)
    }
}
impl std::fmt::Display for InspectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for InspectorError {}

/// Stable structural address; opaque strings are never split on delimiters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PropertyId {
    pub layer: String,
    pub path: String,
}
impl PropertyId {
    pub fn new(layer: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            layer: layer.into(),
            path: path.into(),
        }
    }
    /// Lossless agent-facing address, including punctuation and Unicode in ids.
    pub fn value(&self) -> Value {
        object([
            ("layer", self.layer.clone().into()),
            ("path", self.path.clone().into()),
        ])
    }
    pub fn from_value(value: &Value) -> Result<Self, InspectorError> {
        Ok(Self::new(
            value
                .get("layer")
                .and_then(Value::as_str)
                .ok_or(InspectorError::InvalidInput)?,
            value
                .get("path")
                .and_then(Value::as_str)
                .ok_or(InspectorError::InvalidInput)?,
        ))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldState {
    pub value: Value,
    pub mixed: bool,
    pub editable_targets: Vec<PropertyId>,
    pub animated: bool,
    pub key_at_playhead: bool,
    pub expression: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRow {
    pub id: PropertyId,
    pub state: FieldState,
}
#[derive(Clone, Debug, PartialEq)]
pub struct RowWindow {
    pub total: usize,
    pub range: Range<usize>,
    pub rows: Vec<PropertyRow>,
}

/// The structural mirror is independent of playback's readout clock.
pub struct Inspector {
    pub(crate) published: Arc<Published>,
    pub(crate) mirror: QueryMirror,
    pub(crate) selected: Vec<String>,
    /// Selected text layers with an editable font weight axis.
    pub(crate) weight_axes: HashMap<String, crate::content::FontAxis>,
    layer_locations: RefCell<HashMap<String, model::LayerLoc>>,
    layer_locks: RefCell<HashMap<String, bool>>,
    pub(crate) definitions: HashMap<String, crate::EffectDefinition>,
    pub(crate) effect_catalog: Option<pm_fx_defs::catalog::EffectCatalog>,
    pub(crate) definition_generation: u64,
    /// Contributed layer types' parameters by definition id.
    pub(crate) layer_types: HashMap<String, Vec<crate::LayerParam>>,
    pub(crate) disclosure: HashMap<(String, String), bool>,
    pub(crate) property_ids: HashMap<String, Vec<PropertyId>>,
    pub effects: EffectSelection,
    pub clipboard: EffectClipboard,
    pub scroll: ScrollMemory,
    pub clock: ReadoutClock,
    reads_time: bool,
}
impl Inspector {
    pub fn new(published: Arc<Published>, clipboard: EffectClipboard) -> Self {
        let mirror = QueryMirror::new(&published);
        let mut this = Self {
            published,
            mirror,
            selected: Vec::new(),
            weight_axes: HashMap::new(),
            layer_locations: Default::default(),
            layer_locks: Default::default(),
            definitions: HashMap::new(),
            effect_catalog: None,
            definition_generation: 0,
            layer_types: HashMap::new(),
            disclosure: HashMap::new(),
            property_ids: HashMap::new(),
            effects: EffectSelection::default(),
            clipboard,
            scroll: ScrollMemory::default(),
            clock: ReadoutClock::default(),
            reads_time: false,
        };
        this.refresh_selection();
        this
    }
    /// Call after an acknowledgement or a kernel event. Same-revision selection
    /// changes are adopted too; document replacement clears transient addresses.
    pub fn sync(&mut self, published: Arc<Published>) {
        if Arc::ptr_eq(&self.published, &published) {
            return;
        }
        let replaced = self.published.snapshot.doc_id != published.snapshot.doc_id;
        let changed = replaced || self.published.revision() != published.revision();
        let selection_changed = self.published.selection.layers() != published.selection.layers();
        let structure_changed =
            changed && !published.only_transform_values_since(self.document_id(), self.revision());
        self.mirror.sync(&published);
        self.published = published;
        if changed {
            self.property_ids.clear();
        }
        if structure_changed {
            self.layer_locations.get_mut().clear();
            self.layer_locks.get_mut().clear();
        }
        if replaced || selection_changed {
            self.weight_axes.clear();
        }
        if replaced {
            self.disclosure.clear();
            self.effects = EffectSelection::default();
            self.scroll = ScrollMemory::default();
        }
        if structure_changed || selection_changed {
            self.refresh_selection();
        }
        if structure_changed && let Some(layer) = self.effects.layer.clone() {
            let ids = self.effect_ids(&layer).unwrap_or_default();
            self.effects.retain(&ids);
        }
    }
    /// Immutable native-host identity; no document mirror crosses the v4 boundary.
    pub fn document_id(&self) -> u64 {
        self.published.snapshot.doc_id
    }
    pub fn effect_definitions(
        &self,
    ) -> &std::collections::HashMap<String, crate::EffectDefinition> {
        &self.definitions
    }
    pub fn revision(&self) -> u64 {
        self.published.revision()
    }
    /// The publication the model projects.
    pub fn published(&self) -> &Arc<Published> {
        &self.published
    }
    pub fn project_id(&self) -> &str {
        &self.published.project
    }
    pub fn selected_layers(&self) -> &[String] {
        &self.selected
    }
    pub fn primary(&self) -> Option<&str> {
        self.selected.first().map(String::as_str)
    }
    pub fn composition_mode(&self) -> bool {
        self.selected.is_empty()
    }
    /// The registered layer types' parameters (replaces the previous set).
    pub fn set_layer_types(&mut self, types: HashMap<String, Vec<crate::LayerParam>>) {
        self.layer_types = types;
    }
    /// A contributed layer type's parameter, for its row's label and options.
    pub fn layer_param(&self, definition: &str, key: &str) -> Option<&crate::LayerParam> {
        self.layer_types
            .get(definition)?
            .iter()
            .find(|p| p.key == key)
    }
    pub fn register_effect(&mut self, definition: crate::EffectDefinition) {
        self.definitions
            .insert(definition.effect_type.clone(), definition);
    }
    pub fn remove_definition(&mut self, effect_type: &str) {
        self.definitions.remove(effect_type);
    }
    /// Host/agent chooses the caller. MCP never acquires Interface privileges.
    pub fn submit(
        &self,
        handle: &KernelHandle,
        request: Request,
    ) -> Pending<Result<Ack, KernelFailure>> {
        handle.call(self.project_id(), request)
    }
    pub fn binding_state(
        &mut self,
        binding: &Binding,
        time: f64,
    ) -> Result<FieldState, InspectorError> {
        if !time.is_finite() {
            return Err(InspectorError::InvalidInput);
        }
        let targets = self.binding_targets(binding)?;
        let value = self.read_binding(binding, time)?;
        let mut values = Vec::new();
        for target in &targets {
            values.push(if target == binding {
                value.clone()
            } else {
                self.read_binding(target, time)?
            });
        }
        let ids = targets
            .iter()
            .filter_map(Binding::property_id)
            .collect::<Vec<_>>();
        let primary = self.bound_property(binding);
        let prop = primary
            .as_ref()
            .map(|id| self.property(id))
            .transpose()?
            .flatten();
        let animated = prop
            .as_ref()
            .is_some_and(|p| !array(p.get("kf")).is_empty());
        let expression = prop
            .as_ref()
            .and_then(|p| p.get("expr"))
            .and_then(Value::as_str)
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
        let at = animated
            && self
                .key_at(primary.as_ref().expect("animated property"), time)?
                .is_some();
        Ok(FieldState {
            value,
            mixed: values
                .first()
                .is_some_and(|first| values.iter().any(|v| !same_mixed_value(v, first))),
            editable_targets: ids,
            animated,
            key_at_playhead: at,
            expression,
        })
    }
    /// Structural enumeration once per revision. Values are evaluated only for
    /// the requested ordinal window, even for 60,000+ structured properties.
    pub fn property_window(
        &mut self,
        layer: &str,
        range: Range<usize>,
        time: f64,
    ) -> Result<RowWindow, InspectorError> {
        if !self.property_ids.contains_key(layer) {
            self.layer_node(layer)?;
            let records = pm_eval::address::all_props(
                self.layer_node(layer)?,
                &pm_eval::address::NoDefinitions,
            )
            .map_err(eval_error)?;
            let ids = records
                .into_iter()
                .map(|r| PropertyId::new(layer, r.key.to_string_lossy()))
                .collect();
            self.property_ids.insert(layer.to_owned(), ids);
        }
        let ids = &self.property_ids[layer];
        let total = ids.len();
        let start = range.start.min(total);
        let end = range.end.max(start).min(total);
        let visible = ids[start..end].to_vec();
        let rows = visible
            .into_iter()
            .map(|id| {
                let state = self.binding_state(&Binding::Property(id.clone()), time)?;
                Ok(PropertyRow { id, state })
            })
            .collect::<Result<_, InspectorError>>()?;
        Ok(RowWindow {
            total,
            range: start..end,
            rows,
        })
    }
    fn layer_location(&self, root: &Node, id: &str) -> Option<model::LayerLoc> {
        if let Some(loc) = self.layer_locations.borrow().get(id) {
            return Some(loc.clone());
        }
        let loc = model::find_layer(root, id)?;
        self.layer_locations
            .borrow_mut()
            .insert(id.into(), loc.clone());
        Some(loc)
    }
    /// Borrow the layer tree to read individual fields without copying geometry.
    pub fn layer_node(&self, id: &str) -> Result<&Node, InspectorError> {
        self.published
            .snapshot
            .root()
            .and_then(|root| model::layer_at(root, &self.layer_location(root, id)?))
            .ok_or_else(|| InspectorError::MissingLayer(id.into()))
    }
    pub fn layer(&self, id: &str) -> Result<Value, InspectorError> {
        Ok(self.layer_node(id)?.to_value())
    }
    pub fn editable(&self, id: &str) -> bool {
        if let Some(locked) = self.layer_locks.borrow().get(id) {
            return !locked;
        }
        let Some(root) = self.published.snapshot.root() else {
            return false;
        };
        let Some(loc) = self.layer_location(root, id) else {
            return false;
        };
        let locked = model::is_locked(root, &loc);
        self.layer_locks.borrow_mut().insert(id.into(), locked);
        !locked
    }
    pub(crate) fn refresh_selection(&mut self) {
        let Some(root) = self.published.snapshot.root() else {
            self.selected.clear();
            return;
        };
        let ids: HashSet<&str> = self
            .published
            .selection
            .layers()
            .iter()
            .map(String::as_str)
            .collect();
        self.selected = self
            .published
            .selection
            .layers()
            .iter()
            .filter(|id| {
                let Some(loc) = self.layer_location(root, id) else {
                    return false;
                };
                let Some(layer) = model::layer_at(root, &loc) else {
                    return false;
                };
                let Some(comp) = model::comp_node(root, loc.comp_id.as_deref()) else {
                    return false;
                };
                !model::group_ancestors(comp, layer)
                    .iter()
                    .any(|g| ids.contains(node_text(g, "id")))
            })
            .cloned()
            .collect();
    }
    pub(crate) fn query(
        &mut self,
        op: &str,
        layer: &str,
        key: Option<&str>,
        prop: Option<Value>,
        time: f64,
    ) -> Result<Value, InspectorError> {
        let root = self
            .published
            .snapshot
            .root()
            .ok_or_else(|| InspectorError::MissingLayer(layer.into()))?;
        let loc = self
            .layer_location(root, layer)
            .ok_or_else(|| InspectorError::MissingLayer(layer.into()))?;
        let mut request = object([
            ("op", op.into()),
            ("layer", (loc.index as f64).into()),
            ("t", time.into()),
            ("comp", loc.comp_id.unwrap_or_default().into()),
        ]);
        let map = request.as_object_mut().expect("object");
        if let Some(key) = key {
            map.insert("key", key.into());
        }
        if let Some(prop) = prop {
            map.insert("prop", prop);
        }
        Ok(self.mirror.queries().query(&request)?)
    }
    pub(crate) fn property(&mut self, id: &PropertyId) -> Result<Option<Value>, InspectorError> {
        let got = pm_eval::address::find_prop(
            self.layer_node(&id.layer)?,
            &JsString::from(id.path.as_str()),
        )
        .map_err(eval_error)?;
        Ok(got.node().map(Node::to_value))
    }
    /// Evaluate at this playhead time and return the evaluator's own diagnostic.
    pub fn expression_error(
        &mut self,
        id: &PropertyId,
        time: f64,
    ) -> Result<Option<String>, InspectorError> {
        let Some(prop) = self.property(id)? else {
            return Ok(None);
        };
        let result = self.query(
            "expressionRuntimeDiagnostic",
            &id.layer,
            Some(&id.path),
            Some(prop),
            time,
        )?;
        Ok(result.as_str().map(str::to_owned))
    }
    /// Begin tracking whether a projection reads any playhead-dependent value.
    pub fn begin_readout(&mut self) {
        self.reads_time = false;
    }
    pub fn reads_time(&self) -> bool {
        self.reads_time
    }
    pub(crate) fn evaluate(&mut self, id: &PropertyId, time: f64) -> Result<Value, InspectorError> {
        let channel = pm_eval::address::find_prop(
            self.layer_node(&id.layer)?,
            &JsString::from(id.path.as_str()),
        )
        .map_err(eval_error)?;
        if let Some(prop) = channel.node() {
            // An animator, paint, stroke or Follow parameter may be stored
            // as a scalar until its first key. evP expects a channel object.
            if pm_eval::address::is_structured_key(id.path.as_bytes())
                && matches!(prop.kind(), NodeKind::Number(_) | NodeKind::Bool(_) | NodeKind::String(_))
            {
                return Ok(prop.to_value());
            }
            let animated = !matches!(prop.get("kf").map(Node::kind), None | Some(NodeKind::Null))
                && !matches!(prop.get("kf").map(Node::kind), Some(NodeKind::Array(keys)) if keys.is_empty());
            let expressed = pm_eval::node::truthy(prop.get("expr"));
            let legacy_path = pm_eval::node::truthy(prop.get("legacyVertices"))
                || pm_eval::node::truthy(prop.get("legacyShape"));
            // The evaluator returns the stored value for ordinary static channels.
            if !animated && !expressed && !legacy_path && matches!(prop.kind(), NodeKind::Object(_)) {
                return Ok(prop.get("v").map(Node::to_value).unwrap_or(Value::Null));
            }
            let prop = prop.to_value();
            self.reads_time |= animated || expressed || legacy_path;
            return self.query("evP", &id.layer, Some(&id.path), Some(prop), time);
        }
        let layer = self.layer_node(&id.layer)?;
        let value = if let Some(k) = id.path.strip_prefix("c.") {
            layer.get("d").and_then(|d| d.get(k))
        } else if let Some(k) = id.path.strip_prefix("l.") {
            layer.get(k)
        } else if let Some(fx) = id.path.strip_suffix(".$enabled") {
            node_array(layer.get("fx"))
                .iter()
                .chain(node_array(layer.get("audioFx")).iter())
                .find(|f| node_text(f, "id") == fx)
                .and_then(|f| f.get("on"))
        } else if let Some(m) = id.path.strip_prefix("m.") {
            m.split_once('.').and_then(|(mid, k)| {
                node_array(layer.get("masks"))
                    .iter()
                    .find(|m| node_text(m, "id") == mid)
                    .and_then(|m| m.get(k))
            })
        } else {
            None
        };
        if value.is_none()
            && id.path == "c.fontAxis.wght"
            && let Some(axis) = self.weight_axis(&id.layer).cloned()
        {
            return self.initial_weight(&id.layer, &axis, time);
        }
        value
            .map(Node::to_value)
            .ok_or_else(|| InspectorError::MissingProperty(id.clone()))
    }
    pub(crate) fn key_at(
        &mut self,
        id: &PropertyId,
        time: f64,
    ) -> Result<Option<Value>, InspectorError> {
        let Some(prop) = self.property(id)? else {
            return Ok(None);
        };
        let local = time
            - self
                .layer_node(&id.layer)?
                .get("from")
                .map(Node::to_value)
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
        Ok(array(prop.get("kf"))
            .iter()
            .find(|k| (number(k, "t", 0.0) - local).abs() < 0.5 / self.fps())
            .cloned())
    }
    pub(crate) fn fps(&self) -> f64 {
        self.published
            .snapshot
            .root()
            .and_then(|r| r.get("fps"))
            .map(Node::to_value)
            .and_then(|v| v.as_f64())
            .filter(|n| *n > 0.0)
            .unwrap_or(30.0)
    }
    /// One field of the open composition. Only that field is converted: a pro
    /// composition holds millions of keyframes, and fields are read per binding.
    pub(crate) fn composition_field(&self, key: &str) -> Value {
        self.published
            .snapshot
            .root()
            .and_then(|root| model::comp_node(root, model::open_comp_id(root).as_deref()))
            .and_then(|comp| comp.get(key))
            .map(Node::to_value)
            .unwrap_or(Value::Null)
    }
    pub fn select_channel(&self, caller: Caller, path: Option<String>) -> Request {
        Request::new(caller, pm_kernel::SelectionCall::Channel(path))
    }
}
pub(crate) fn node_array(node: Option<&Node>) -> &[Node] {
    match node.map(Node::kind) {
        Some(NodeKind::Array(items)) => items,
        _ => &[],
    }
}
pub(crate) fn node_text<'a>(node: &'a Node, key: &str) -> &'a str {
    match node.get(key).map(Node::kind) {
        Some(NodeKind::String(s)) => s.as_str().unwrap_or_default(),
        _ => "",
    }
}
pub(crate) fn array(v: Option<&Value>) -> &[Value] {
    v.and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}
pub(crate) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}
pub(crate) fn number(v: &Value, key: &str, fallback: f64) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}
pub(crate) fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    let mut m = Map::new();
    for (k, v) in entries {
        m.insert(k, v);
    }
    Value::Object(m)
}

/// Semantic scroll anchors leave pixels, row heights and layout to the host.
#[derive(Clone, Debug, Default)]
pub struct ScrollMemory {
    positions: HashMap<Vec<String>, (String, f64)>,
}
impl ScrollMemory {
    pub fn remember(
        &mut self,
        selection: Vec<String>,
        row: String,
        fraction: f64,
    ) -> Result<(), InspectorError> {
        if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
            return Err(InspectorError::InvalidInput);
        }
        self.positions.insert(selection, (row, fraction));
        Ok(())
    }
    pub fn restore(&self, selection: &[String]) -> Option<&(String, f64)> {
        self.positions.get(selection)
    }
}
/// Shipped 15 Hz cadence, exact pause and input refresh (context.ts:101–118).
#[derive(Clone, Debug, Default)]
pub struct ReadoutClock {
    last: Option<f64>,
    pub time: f64,
}
impl ReadoutClock {
    pub fn update(&mut self, now_ms: f64, time: f64, playing: bool, force: bool) -> bool {
        if !now_ms.is_finite() || !time.is_finite() {
            return false;
        }
        if force
            || !playing
            || self
                .last
                .is_none_or(|last| now_ms < last || now_ms - last >= 1000.0 / 15.0)
        {
            self.last = Some(now_ms);
            self.time = time;
            true
        } else {
            false
        }
    }
}

fn eval_error(error: pm_eval::js_sem::JsThrow) -> InspectorError {
    InspectorError::Query(QueryError::Thrown {
        kind: error.kind.to_string(),
        message: error.message,
    })
}

// Object.is semantics of the shipped mixed-value check. Structured values from
// distinct targets are distinct objects; do not conflate signed zero or NaN.
fn same_mixed_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => {
            a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
        }
        (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => false,
        _ => a == b,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_value_identity_matches_tag_numbers_and_objects() {
        assert!(same_mixed_value(
            &Value::Number(f64::NAN),
            &Value::Number(f64::NAN)
        ));
        assert!(!same_mixed_value(&Value::Number(-0.0), &Value::Number(0.0)));
        assert!(same_mixed_value(&Value::from("x"), &Value::from("x")));
        assert!(!same_mixed_value(
            &Value::Array(vec![]),
            &Value::Array(vec![])
        ));
    }
}
