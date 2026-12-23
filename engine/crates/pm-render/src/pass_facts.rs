//! Composition pass facts kept across property edits. These values read
//! group, matteSource, solo and the layer addresses resolved by group
//! reuse. Scalar equality also handles copy-on-write layer lists.

use crate::js;
use pm_eval::comp::IdKey;
use pm_eval::{JsResult, JsValue, Scope, node};
use pm_model::{JsString, Node};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub(crate) struct PassFacts {
    pub(crate) owners: pm_eval::groups::LayerOwners,
    pub(crate) matte_sources: MatteSources,
    pub(crate) solo: bool,
    /// The layers with `solo` on, by position.
    solo_layers: Vec<usize>,
    /// The ids of the groups around them, read on the first question.
    solo_groups: OnceLock<HashSet<IdKey>>,
    pub(crate) has_3d: bool,
    pub(crate) has_paired_transitions: bool,
    pub(crate) density_candidates: Vec<usize>,
    always_3d_count: usize,
    always_studio_3d: bool,
    studio_3d_spans: Vec<Span>,
    three_d_spans: Vec<Span>,
    root_index: RootTimeIndex,
    group_spans: Option<HashMap<JsString, Span>>,
}

struct TimedRoot {
    from: f64,
    end: f64,
    prefix_max_end: f64,
    index: usize,
}

struct RootTimeIndex {
    timed: Vec<TimedRoot>,
    always: Vec<usize>,
}

impl RootTimeIndex {
    fn build(
        all: &[&Node],
        owners: &pm_eval::groups::LayerOwners,
        group_spans: Option<&HashMap<JsString, Span>>,
    ) -> Self {
        let mut timed = Vec::new();
        let mut always = Vec::new();
        for &index in owners.root_indices() {
            let layer = all[index];
            if node::is_str(layer.get("type"), "group") {
                if can_draw_empty(layer) {
                    always.push(index);
                    continue;
                }
                let Some(span) = node::string(layer.get("id"))
                    .and_then(|id| group_spans.and_then(|s| s.get(id)).copied())
                else {
                    always.push(index);
                    continue;
                };
                if span == Span::EMPTY {
                    continue;
                }
                if span.from.is_finite() && span.end.is_finite() {
                    timed.push(TimedRoot {
                        from: span.from,
                        end: span.end,
                        prefix_max_end: span.end,
                        index,
                    });
                } else {
                    always.push(index);
                }
            } else {
                match root_layer_span(layer) {
                    Some(span) => timed.push(TimedRoot {
                        from: span.from,
                        end: span.end,
                        prefix_max_end: span.end,
                        index,
                    }),
                    None => always.push(index),
                }
            }
        }
        timed.sort_by(|a, b| a.from.total_cmp(&b.from));
        let mut max_end = f64::NEG_INFINITY;
        for entry in &mut timed {
            if entry.end > max_end {
                max_end = entry.end;
            }
            entry.prefix_max_end = max_end;
        }
        Self { timed, always }
    }

    fn active_layers<'d>(&self, all: &[&'d Node], time: f64) -> Vec<&'d Node> {
        const EPSILON: f64 = 1e-6;
        let hi = self.timed.partition_point(|e| e.from <= time + EPSILON);
        let mut indices = Vec::with_capacity(self.always.len() + 32);
        let min_end = time - 2.0 * EPSILON;
        for i in (0..hi).rev() {
            let entry = &self.timed[i];
            if entry.prefix_max_end < min_end {
                break;
            }
            if entry.end >= min_end {
                indices.push(entry.index);
            }
        }
        indices.extend_from_slice(&self.always);
        indices.sort_unstable();
        indices.into_iter().map(|i| all[i]).collect()
    }
}

fn is_3d_layer(layer: &Node) -> bool {
    js::flag(layer, "threeD")
        || node::is_nullish(Some(layer))
        || pm_eval::parenting::Role3d::of(layer).is_some()
}

fn has_density_candidate(layer: &Node) -> bool {
    let has_fx = layer.get("fx").is_some_and(|fx| {
        !matches!(fx.kind(), pm_model::NodeKind::Null)
            && node::array(Some(fx)).is_none_or(|items| !items.is_empty())
    });
    has_fx
        || ["transitionIn", "transitionOut"].into_iter().any(|k| {
            layer
                .get(k)
                .is_some_and(|t| !matches!(t.kind(), pm_model::NodeKind::Null))
        })
}

/// Exact non-group culling span matching `pm_eval::evaluator::outside_layer_span`.
/// Returns `None` when the layer cannot be time-culled.
fn root_layer_span(layer: &Node) -> Option<Span> {
    if paired(layer) {
        return None;
    }
    let (Some(from), Some(dur)) = (
        node::number(layer.get("from")),
        node::number(layer.get("dur")),
    ) else {
        return None;
    };
    if !from.is_finite() || !dur.is_finite() || dur < 0.0 {
        return None;
    }
    let end = from + dur;
    if !end.is_finite() {
        return None;
    }
    Some(Span { from, end })
}

impl PassFacts {
    pub(crate) fn of(all: &[&Node]) -> Self {
        let owners = pm_eval::groups::LayerOwners::of(all);
        let group_spans = group_spans(all);
        let mut density_candidates = Vec::new();
        let mut has_paired_transitions = false;
        let mut has_3d = false;
        let mut always_3d_count = 0usize;
        let mut always_studio_3d = false;
        let mut studio_3d_spans = Vec::new();
        let mut three_d_spans = Vec::new();
        for (idx, &l) in all.iter().enumerate() {
            if has_density_candidate(l) {
                density_candidates.push(idx);
            }
            if paired(l) {
                has_paired_transitions = true;
            }
            let is_studio = pm_eval::parenting::Role3d::of(l).is_some();
            if is_studio || is_3d_layer(l) {
                has_3d = true;
                let span = if node::is_str(l.get("type"), "group") {
                    if can_draw_empty(l) {
                        None
                    } else if let Some(s) = node::string(l.get("id"))
                        .and_then(|id| group_spans.as_ref().and_then(|g| g.get(id)).copied())
                    {
                        if s == Span::EMPTY {
                            continue;
                        }
                        (s.from.is_finite() && s.end.is_finite()).then_some(s)
                    } else {
                        None
                    }
                } else {
                    root_layer_span(l)
                };
                match span {
                    Some(s) => {
                        if is_studio {
                            studio_3d_spans.push(s);
                        } else {
                            three_d_spans.push(s);
                        }
                    }
                    None => {
                        if is_studio {
                            always_studio_3d = true;
                        } else {
                            always_3d_count += 1;
                        }
                    }
                }
            }
        }
        let root_index = RootTimeIndex::build(all, &owners, group_spans.as_ref());
        let solo_layers: Vec<usize> = (0..all.len())
            .filter(|&i| js::flag(all[i], "solo"))
            .collect();
        Self {
            owners,
            group_spans,
            matte_sources: MatteSources::of(all),
            solo: !solo_layers.is_empty(),
            solo_layers,
            solo_groups: OnceLock::new(),
            has_3d,
            has_paired_transitions,
            density_candidates,
            always_3d_count,
            always_studio_3d,
            studio_3d_spans,
            three_d_spans,
            root_index,
        }
    }

    pub(crate) fn needs_3d_order_at(&self, time: f64) -> bool {
        if !self.has_3d {
            return false;
        }
        if self.always_studio_3d || self.always_3d_count > 1 || !time.is_finite() {
            return true;
        }
        if self
            .studio_3d_spans
            .iter()
            .any(|s| time >= s.from - 1e-6 && time <= s.end + 2e-6)
        {
            return true;
        }
        let mut active = self.always_3d_count;
        for s in &self.three_d_spans {
            if time >= s.from - 1e-6 && time <= s.end + 2e-6 {
                active += 1;
                if active > 1 {
                    return true;
                }
            }
        }
        false
    }

    /// `groupContainsSolo(group, layers)` for the group with this id: whether
    /// a solo layer of `all`, the layers these facts were read from, has it
    /// among its group ancestors. The ancestors of the solo layers are walked
    /// once and kept, so a pass of many groups does not search the whole
    /// stack for each of them. An ancestor is found through the layer index,
    /// so its id is a non-empty string, a nonzero number or `true`, and
    /// `IdKey` equality is `===` for those.
    pub(crate) fn group_holds_solo<'d>(
        &self,
        scope: &mut Scope<'_, 'd>,
        all: &[&'d Node],
        id: &node::Got<'_>,
    ) -> JsResult<bool> {
        let groups = match self.solo_groups.get() {
            Some(groups) => groups,
            None => {
                let mut groups = HashSet::new();
                for &i in &self.solo_layers {
                    for group in scope.group_ancestors(all[i])? {
                        groups.extend(IdKey::of(&node::get(group, b"id")));
                    }
                }
                self.solo_groups.get_or_init(|| groups)
            }
        };
        Ok(IdKey::of(id).is_some_and(|key| groups.contains(&key)))
    }

    pub(crate) fn active_root_layers<'d>(&self, all: &[&'d Node], time: f64) -> Vec<&'d Node> {
        self.root_index.active_layers(all, time)
    }

    pub(crate) fn has_group_span(&self, layer: &Node) -> bool {
        node::string(layer.get("id")).is_some_and(|id| {
            self.group_spans
                .as_ref()
                .is_some_and(|spans| spans.contains_key(id))
        })
    }

    pub(crate) fn group_outside(&self, layer: &Node, time: f64) -> bool {
        !can_draw_empty(layer) && self.children_outside(layer, time)
    }

    pub(crate) fn children_outside(&self, layer: &Node, time: f64) -> bool {
        let Some(id) = node::string(layer.get("id")) else {
            return false;
        };
        self.group_spans
            .as_ref()
            .and_then(|spans| spans.get(id))
            .is_some_and(|s| time < s.from - 1e-6 || time > s.end + 2e-6)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Span {
    from: f64,
    end: f64,
}

impl Span {
    const EMPTY: Self = Self {
        from: f64::INFINITY,
        end: f64::NEG_INFINITY,
    };
    const ANY: Self = Self {
        from: f64::NEG_INFINITY,
        end: f64::INFINITY,
    };

    fn union(self, other: Self) -> Self {
        Self {
            from: self.from.min(other.from),
            end: self.end.max(other.end),
        }
    }
}

fn can_draw_empty(layer: &Node) -> bool {
    let has_stages = ["fx", "masks"].into_iter().any(|key| {
        layer.get(key).is_some_and(|stages| {
            !matches!(stages.kind(), pm_model::NodeKind::Null)
                && node::array(Some(stages)).is_none_or(|stages| !stages.is_empty())
        })
    });
    let non_normal_blend = layer.get("blend").is_some_and(|blend| {
        !matches!(blend.kind(), pm_model::NodeKind::Null)
            && !node::is_str(Some(blend), "normal")
    });
    has_stages
        || non_normal_blend
        || ["transitionIn", "transitionOut", "matteSource"]
            .into_iter()
            .any(|k| node::truthy(layer.get(k)))
}

fn paired(layer: &Node) -> bool {
    ["transitionIn", "transitionOut"]
        .into_iter()
        .any(|k| layer.get(k).and_then(|t| t.get("paired")).is_some())
}

fn span(layer: &Node) -> Span {
    if node::is_str(layer.get("type"), "group") {
        return if can_draw_empty(layer) {
            Span::ANY
        } else {
            Span::EMPTY
        };
    }
    match (
        node::number(layer.get("from")),
        node::number(layer.get("dur")),
    ) {
        (Some(from), Some(dur)) if from.is_finite() && dur.is_finite() && !paired(layer) => {
            if dur > 0.0 {
                Span {
                    from,
                    end: from + dur,
                }
            } else {
                Span::EMPTY
            }
        }
        _ => Span::ANY,
    }
}

/// A group's saved timing does not constrain its children. A cheap bound
/// over their timing can reject an empty pass, including nested groups.
fn group_spans(layers: &[&Node]) -> Option<HashMap<JsString, Span>> {
    let mut groups = HashMap::new();
    let mut spans = HashMap::new();
    let mut ids = std::collections::HashSet::new();
    for layer in layers {
        let id = node::string(layer.get("id"))?;
        if !ids.insert(id) {
            return None;
        }
        if node::is_str(layer.get("type"), "group") {
            groups.insert(id, node::string(layer.get("group")));
            spans.insert(id.clone(), Span::EMPTY);
        }
    }
    for layer in layers {
        let extent = span(layer);
        if extent == Span::EMPTY {
            continue;
        }
        // A group's own stages can create pixels for its enclosing groups
        // even if its own children are empty.
        let mut owner = node::string(layer.get("group"));
        while let Some(id) = owner {
            let Some(current) = spans.get_mut(id) else {
                break;
            };
            let widened = current.union(extent);
            // The ancestors have already received any unchanged extent.
            // This also terminates a malformed group cycle.
            if *current == widened {
                break;
            }
            *current = widened;
            owner = groups[id];
        }
    }
    Some(spans)
}

// A group cache also depends on stack order, stable ids and parent
// resolution, including a missing parent that could become available.
const FIELDS: [&str; 7] = [
    "group",
    "matteSource",
    "solo",
    "id",
    "parent",
    "type",
    "threeD",
];

fn inputs(layer: &Node) -> impl Iterator<Item = Option<&Node>> {
    FIELDS.into_iter().map(move |key| layer.get(key)).chain([
        layer.get("d").and_then(|d| d.get("definition")),
        node::is_nullish(Some(layer)).then_some(layer),
    ])
}

fn same_input(a: Option<&Node>, b: Option<&Node>) -> bool {
    match (a.map(Node::kind), b.map(Node::kind)) {
        (Some(pm_model::NodeKind::Object(a)), Some(pm_model::NodeKind::Object(b))) => {
            Arc::ptr_eq(a, b)
        }
        (Some(pm_model::NodeKind::Array(a)), Some(pm_model::NodeKind::Array(b))) => {
            Arc::ptr_eq(a, b)
        }
        (a, b) => a == b,
    }
}
const MAX_ENTRIES: usize = 128;

struct Entry {
    comp: (JsString, bool),
    revision: u64,
    layers: Option<Node>,
    facts: Arc<PassFacts>,
}

#[derive(Default)]
pub(crate) struct FactsCache(Vec<Entry>);

impl FactsCache {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn get(
        &mut self,
        comp: &pm_eval::Comp<'_>,
        all: &[&Node],
        revision: u64,
    ) -> Arc<PassFacts> {
        let key = (comp.id().clone(), comp.at_root());
        let layers = comp.layers_node();
        let at = self.0.iter().position(|e| e.comp == key);
        if let Some(at) = at {
            let mut entry = self.0.remove(at);
            let same_layers = matches!(
                (layers.map(Node::kind), entry.layers.as_ref().map(Node::kind)),
                (Some(pm_model::NodeKind::Array(a)), Some(pm_model::NodeKind::Array(b)))
                    if Arc::ptr_eq(a, b)
            );
            let valid = entry.revision <= revision
                && (same_layers
                    || node::array(entry.layers.as_ref()).is_some_and(|previous| {
                        previous.len() == all.len()
                            && all.iter().zip(previous).all(|(&layer, old)| {
                                span(layer) == span(old)
                                    && root_layer_span(layer) == root_layer_span(old)
                                    && paired(layer) == paired(old)
                                    && has_density_candidate(layer) == has_density_candidate(old)
                                    && inputs(layer)
                                        .zip(inputs(old))
                                        .all(|(a, b)| same_input(a, b))
                            })
                    }));
            if valid {
                entry.revision = revision;
                entry.layers = layers.cloned();
                let facts = entry.facts.clone();
                self.0.push(entry);
                return facts;
            }
        }
        let facts = Arc::new(PassFacts::of(all));
        if self.0.len() == MAX_ENTRIES {
            self.0.remove(0);
        }
        self.0.push(Entry {
            comp: key,
            revision,
            layers: layers.cloned(),
            facts: facts.clone(),
        });
        facts
    }
}

pub(crate) struct MatteSources {
    undefined: bool,
    null: bool,
    strings: std::collections::BTreeSet<JsString>,
    /// Numbers, booleans, and objects: rare, compared one by one.
    others: Vec<JsValue>,
}

impl MatteSources {
    pub(crate) fn of(layers: &[&Node]) -> MatteSources {
        let mut set = MatteSources {
            undefined: false,
            null: false,
            strings: std::collections::BTreeSet::new(),
            others: Vec::new(),
        };
        for l in layers {
            match node::get(l, b"matteSource") {
                node::Got::Undefined => set.undefined = true,
                node::Got::Node(n) => match n.kind() {
                    pm_model::NodeKind::Null => set.null = true,
                    pm_model::NodeKind::String(s) => {
                        set.strings.insert(s.clone());
                    }
                    _ => set.others.push(node::Got::Node(n).to_js()),
                },
                node::Got::Value(JsValue::Undefined) => set.undefined = true,
                node::Got::Value(JsValue::Null) => set.null = true,
                node::Got::Value(JsValue::String(s)) => {
                    set.strings.insert(s);
                }
                node::Got::Value(other) => set.others.push(other),
            }
        }
        set
    }

    pub(crate) fn contains_got(&self, id: &node::Got<'_>) -> bool {
        match id {
            node::Got::Undefined => self.undefined,
            node::Got::Node(n) => match n.kind() {
                pm_model::NodeKind::Null => self.null,
                pm_model::NodeKind::String(s) => self.strings.contains(s),
                _ => {
                    let v = id.to_js();
                    self.others.iter().any(|m| same_value_zero(m, &v))
                }
            },
            node::Got::Value(v) => self.contains(v),
        }
    }

    pub(crate) fn contains(&self, id: &JsValue) -> bool {
        match id {
            JsValue::Undefined => self.undefined,
            JsValue::Null => self.null,
            JsValue::String(s) => self.strings.contains(s),
            _ => self.others.iter().any(|m| same_value_zero(m, id)),
        }
    }
}

fn same_value_zero(a: &JsValue, b: &JsValue) -> bool {
    match (a, b) {
        (JsValue::Number(x), JsValue::Number(y)) => x == y || (x.is_nan() && y.is_nan()),
        _ => pm_eval::js_sem::strict_eq(a, b),
    }
}
