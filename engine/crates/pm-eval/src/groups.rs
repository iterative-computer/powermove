//! Layer groups (`legacy/core/layer-groups.ts`) and the group compositing
//! rules of the compositor (`legacy/gl/compositor.ts`).
//!
//! Membership (`layer.group`) supplies a transform space without changing
//! parent links or layer time. A group is a pure transform and organization
//! node until one of its visual properties needs the combined image of its
//! members; on those frames it is a compositing boundary
//! ([`Scope::group_creates_compositing_boundary`]) and its members render
//! into one offscreen stack.
//!
//! The legacy `groupSpan` and `expandGroups` read `PM.proj.layers` (the open
//! composition) even while a nested composition is evaluated; the port keeps
//! that (`Scope::project`).

use std::collections::HashMap;

use pm_model::{JsString, Node};
use pm_perf::Counter;

use crate::comp::{Comp, IdKey};
use crate::js_sem::{self, JsResult, JsThrow, JsValue};
use crate::node;
use crate::parenting::Role3d;
use crate::scope::{Scope, address, clamp, flag, is_type, js_max, js_min, or0, same};

/// A group's time span (`PM.groupSpan`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub from: f64,
    pub dur: f64,
}

/// `layer.id`'s Set/Map key.
fn id_key(layer: &Node) -> Option<IdKey> {
    IdKey::of(&node::get(layer, b"id"))
}

/// `ids.includes(id)` (`SameValueZero`).
fn includes(ids: &[JsValue], id: &JsValue) -> bool {
    ids.iter().any(|candidate| match (candidate, id) {
        (JsValue::Number(a), JsValue::Number(b)) => a == b || (a.is_nan() && b.is_nan()),
        _ => js_sem::strict_eq(candidate, id),
    })
}

impl<'d> Scope<'_, 'd> {
    /// `groupAncestors(layer, PM.proj.layers)`.
    fn project_ancestors(&mut self, layer: &'d Node) -> JsResult<Vec<&'d Node>> {
        let project: &Comp<'d> = self.project;
        self.ev.group_ancestors(project, layer)
    }

    /// `PM.expandGroups(ids)`: the ids of the open composition's layers that
    /// are in `ids` or inside a group in `ids`, in stack order.
    pub fn expand_groups(&mut self, ids: &[JsValue]) -> JsResult<Vec<&'d Node>> {
        let mut out = Vec::new();
        for layer in self.project.layers() {
            let id = node::get(layer, b"id").to_js();
            let inside = includes(ids, &id)
                || self
                    .project_ancestors(layer)?
                    .iter()
                    .any(|g| includes(ids, &node::get(g, b"id").to_js()));
            if inside {
                out.push(layer);
            }
        }
        Ok(out)
    }

    /// `PM.groupSpan(group)`: from the earliest member start to the latest
    /// member end (nested groups excluded), or `0` to the open composition's
    /// duration for an empty group.
    pub fn group_span(&mut self, group: &'d Node) -> JsResult<Span> {
        let id = node::get(group, b"id").to_js();
        // The members' extent reads only the open composition's layers and
        // the id, so it is kept per id while those layers are unchanged.
        let extent = match &id {
            JsValue::String(key) => {
                let kept = self.ev.group_spans(self.project).extents.get(key).cloned();
                match kept {
                    Some(extent) => extent,
                    None => {
                        let extent = self.member_extent(&id);
                        self.ev
                            .group_spans(self.project)
                            .extents
                            .insert(key.clone(), extent.clone());
                        extent
                    }
                }
            }
            _ => self.member_extent(&id),
        }?;
        Ok(match extent {
            Some((from, end)) => Span {
                from,
                dur: end - from,
            },
            None => Span {
                from: 0.0,
                dur: node::to_number(self.project.member("dur")),
            },
        })
    }

    /// The earliest start and latest end of the layers `groupSpan` measures,
    /// or `None` when there are none.
    fn member_extent(&mut self, id: &JsValue) -> JsResult<Option<(f64, f64)>> {
        let children = self.span_members(id)?;
        if children.is_empty() {
            return Ok(None);
        }
        let mut from = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        for l in &children {
            let start = node::js_value_opt(node::member(Some(l), "from"));
            let dur = node::js_value_opt(node::member(Some(l), "dur"));
            from = js_min(from, start.to_number());
            end = js_max(end, js_sem::add(&start, &dur).to_number());
        }
        Ok(Some((from, end)))
    }

    /// The layers `groupSpan` measures, in stack order: every layer of the
    /// open composition with the id of a layer in `expandGroups([id])`, the
    /// groups left out.
    fn span_members(&mut self, id: &JsValue) -> JsResult<Vec<&'d Node>> {
        if let JsValue::String(key) = id
            && let Some(members) = self.indexed_span_members(key)?
        {
            return Ok(members);
        }
        let layers = self.project.layers();
        pm_perf::add(Counter::GroupSpanLayers, 2 * layers.len() as u64);
        let members = self.expand_groups(std::slice::from_ref(id))?;
        let ids: Vec<JsValue> = members
            .iter()
            .map(|l| node::get(l, b"id").to_js())
            .collect();
        Ok(layers
            .iter()
            .filter(|l| includes(&ids, &node::get(l, b"id").to_js()) && !is_type(l, "group"))
            .collect())
    }

    /// [`Self::span_members`] of a string id from the group index, reading
    /// only the layers inside the group. `None` when the layers' ids do not
    /// let the index answer as the scan of every layer does: a null layer
    /// (ancestry throws), a cycle or a nested group without a string id, or
    /// a member whose id is no map key or is shared with another layer (the
    /// scan matches members by id).
    fn indexed_span_members(&mut self, key: &JsString) -> JsResult<Option<Vec<&'d Node>>> {
        let project: &Comp<'d> = self.project;
        let layers = project.layers();
        let index = self.ev.layer_index(project);
        let named = match index.strings.get(key) {
            Some(&(_, true)) => return Ok(None),
            Some(&(at, false)) => Some(&layers[at]),
            None => None,
        };
        if index.has_nullish {
            return Ok(None);
        }
        let Some(inside) = self.ev.group_spans(project).owners.descendants(layers, key) else {
            return Ok(None);
        };
        pm_perf::add(Counter::GroupSpanLayers, inside.len() as u64);
        let id = JsValue::String(key.clone());
        // The layer with the id is a member whatever it is inside.
        let mut members: Vec<&'d Node> = named.into_iter().collect();
        for layer in inside {
            if named.is_some_and(|n| same(layer, n)) {
                continue;
            }
            // `descendants` follows every `group` value; ancestry also ends
            // at a layer that is not a group or not the last with its id.
            let within = self
                .project_ancestors(layer)?
                .iter()
                .any(|g| includes(std::slice::from_ref(&id), &node::get(g, b"id").to_js()));
            if within {
                members.push(layer);
            }
        }
        if !members
            .iter()
            .all(|l| id_key(l).is_some_and(|k| !index.duplicated.contains(&k)))
        {
            return Ok(None);
        }
        members.retain(|l| !is_type(l, "group"));
        members.sort_unstable_by_key(|l| address(l));
        Ok(Some(members))
    }

    /// `PM.transformRoots(ids)`: the selected layers that move on their own
    /// (not audio, not locked or inside a locked group, and not under a
    /// selected parent or group).
    pub fn transform_roots(&mut self, ids: &[JsValue]) -> JsResult<Vec<&'d Node>> {
        let layers = self.layers();
        let mut selected = Vec::new();
        for layer in layers {
            if !includes(ids, &node::get(layer, b"id").to_js())
                || is_type(layer, "audio")
                || flag(layer, "lock")
            {
                continue;
            }
            if self.group_ancestors(layer)?.iter().any(|g| flag(g, "lock")) {
                continue;
            }
            selected.push(layer);
        }
        let selected_ids: Vec<JsValue> = selected
            .iter()
            .map(|l| node::get(l, b"id").to_js())
            .collect();
        let mut out = Vec::new();
        'layers: for &layer in &selected {
            let mut seen: Vec<JsValue> = Vec::new();
            let mut current = Some(layer);
            while let Some(c) = current {
                let id = node::get(c, b"id").to_js();
                if includes(&seen, &id) {
                    break;
                }
                seen.push(id.clone());
                if (!same(c, layer) && includes(&selected_ids, &id))
                    || self
                        .group_ancestors(c)?
                        .iter()
                        .any(|g| includes(&selected_ids, &node::get(g, b"id").to_js()))
                {
                    continue 'layers;
                }
                let parent = node::get(c, b"parent").to_js();
                current = layers
                    .iter()
                    .find(|item| js_sem::strict_eq(&node::get(item, b"id").to_js(), &parent));
            }
            out.push(layer);
        }
        Ok(out)
    }

    /// `isModelGroup(PM, layer)`: a group whose members (other than groups
    /// and audio) are all 3D layers, and at least one.
    pub fn is_model_group(&mut self, layer: &'d Node) -> JsResult<bool> {
        if !is_type(layer, "group") {
            return Ok(false);
        }
        let id = id_key(layer);
        let mut count = 0;
        for child in self.layers() {
            if is_type(child, "group") || is_type(child, "audio") {
                continue;
            }
            let inside = self
                .group_ancestors(child)?
                .iter()
                .any(|g| id.is_some() && id_key(g) == id);
            if !inside {
                continue;
            }
            if Role3d::of(child).is_none() {
                return Ok(false);
            }
            count += 1;
        }
        Ok(count > 0)
    }

    /// `hasRenderableEffects(L.fx, PM, L, T)`: some effect is enabled
    /// (`evaluatedValue` of `on`, truthy) and not marked `missing`.
    pub fn has_renderable_effects(&mut self, layer: &'d Node, time: f64) -> JsResult<bool> {
        let fx = node::member(Some(layer), "fx");
        let Some(effects) = node::array(fx) else {
            return Ok(false);
        };
        for effect in effects {
            let id = node::to_js_string(node::member(Some(effect), "id"));
            let key = format!("{}.$enabled", id.to_string_lossy());
            let on = node::member_checked(Some(effect), "on")?;
            let enabled = self.evaluated(layer, on, time, &key)?.truthy();
            let missing = node::member(Some(effect), "missing");
            if enabled
                && !matches!(
                    missing.map(Node::kind),
                    Some(pm_model::NodeKind::Bool(true))
                )
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `activeTransition(L, T)`: the transition edge in effect at `time`, if
    /// any. `known` answers `PM.transitionDef(type)`'s existence.
    pub fn active_transition(
        &mut self,
        layer: &'d Node,
        time: f64,
        known: &dyn Fn(&JsString) -> bool,
    ) -> JsResult<Option<ActiveTransition<'d>>> {
        let tin = node::member(Some(layer), "transitionIn");
        let tout = node::member(Some(layer), "transitionOut");
        if !node::truthy(tin) && !node::truthy(tout) {
            return Ok(None);
        }
        let span = if is_type(layer, "group") {
            Some(self.group_span(layer)?)
        } else {
            None
        };
        let start = or0(match span {
            Some(s) => s.from,
            None => node::to_number(node::member(Some(layer), "from")),
        });
        let length = js_max(
            0.0,
            or0(match span {
                Some(s) => s.dur,
                None => node::to_number(node::member(Some(layer), "dur")),
            }),
        );
        let end = start + length;
        let at = |transition: Option<&'d Node>, edge_in: bool| -> Option<ActiveTransition<'d>> {
            let t = transition.filter(|t| node::truthy(Some(t)))?;
            if node::truthy(node::member(Some(t), "missing")) {
                return None;
            }
            let ty = node::string(node::member(Some(t), "type"))?;
            if !known(ty) {
                return None;
            }
            if node::truthy(t.get("paired")) {
                let overlap =
                    crate::cut_transition::overlap(self.comp.root(), layer, self.layers(), time)?;
                return (edge_in && overlap.incoming).then_some(ActiveTransition {
                    transition: t,
                    edge_in: true,
                    progress: clamp(
                        (time - overlap.start) / (overlap.end - overlap.start),
                        0.,
                        1.,
                    ),
                });
            }
            let raw = or0(node::to_number(node::member(Some(t), "dur")));
            let dur = js_min(length, js_max(0.02, if raw == 0.0 { 0.5 } else { raw }));
            if dur <= 0.0 {
                return None;
            }
            if edge_in && time >= start && time <= start + dur {
                return Some(ActiveTransition {
                    transition: t,
                    edge_in: true,
                    progress: clamp((time - start) / dur, 0.0, 1.0),
                });
            }
            if !edge_in && time >= end - dur && time <= end {
                return Some(ActiveTransition {
                    transition: t,
                    edge_in: false,
                    progress: clamp((time - (end - dur)) / dur, 0.0, 1.0),
                });
            }
            None
        };
        Ok(at(tin, true).or_else(|| at(tout, false)))
    }

    /// `groupCreatesCompositingBoundary(L, T, opt)`: whether a group renders
    /// its members into one offscreen stack at `time` (opacity below 1,
    /// enabled effects or masks, a matte, a blend mode, motion blur when the
    /// render uses it, or an active transition).
    pub fn group_creates_compositing_boundary(
        &mut self,
        layer: &'d Node,
        time: f64,
        motion_blur_pass: bool,
        transitions: &dyn Fn(&JsString) -> bool,
    ) -> JsResult<bool> {
        if !is_type(layer, "group") {
            return Ok(false);
        }
        let opacity = clamp(self.num(layer, "opacity", time)? / 100.0, 0.0, 1.0);
        let blend_node = node::member(Some(layer), "blend");
        let blend_non_normal = if node::is_property(blend_node) {
            let blend = self.evaluated(layer, blend_node, time, "l.blend")?;
            blend.truthy() && blend != JsValue::from("normal")
        } else {
            match blend_node.map(Node::kind) {
                None | Some(pm_model::NodeKind::Null) => false,
                Some(pm_model::NodeKind::String(s)) => {
                    let b = s.as_bytes();
                    !b.is_empty() && b != b"normal"
                }
                _ => node::truthy(blend_node),
            }
        };
        let mblur_node = node::member(Some(layer), "mblur");
        let mblur_on = if node::is_property(mblur_node) {
            self.evaluated(layer, mblur_node, time, "l.mblur")?.truthy()
        } else {
            node::truthy(mblur_node)
        };
        if opacity < 1.0 - 1e-6 || self.has_renderable_effects(layer, time)? {
            return Ok(true);
        }
        if let Some(masks) = node::array(node::member(Some(layer), "masks")) {
            for mask in masks {
                let id = node::to_js_string(node::member(Some(mask), "id"));
                let key = format!("m.{}.on", id.to_string_lossy());
                let on = node::member_checked(Some(mask), "on")?;
                if self.evaluated(layer, on, time, &key)? != JsValue::Bool(false) {
                    return Ok(true);
                }
            }
        }
        if flag(layer, "matteSource") || blend_non_normal || (mblur_on && motion_blur_pass) {
            return Ok(true);
        }
        Ok(self.active_transition(layer, time, transitions)?.is_some())
    }

    /// `compositingLayers(layers, parentGroup, boundary)`: the members of one
    /// compositing pass, in stack order, with the layers' groups read beforehand
    /// ([`LayerOwners::of`] over the same `layers`).
    pub fn compositing_layers_with(
        &mut self,
        layers: &[&'d Node],
        owners: &LayerOwners,
        parent_group: Option<&JsValue>,
        boundary: &mut dyn FnMut(&mut Self, &'d Node) -> JsResult<bool>,
    ) -> JsResult<Vec<&'d Node>> {
        debug_assert_eq!(owners.owners.len(), layers.len());
        let initial = owners.members(layers, parent_group);
        self.compositing_layers_from(layers, owners, initial, boundary)
    }

    /// [`Self::compositing_layers_with`] starting from a pre-filtered slice of
    /// top-level layers (e.g. time-indexed active roots), expanding non-boundary
    /// groups identically.
    pub fn compositing_layers_from(
        &mut self,
        layers: &[&'d Node],
        owners: &LayerOwners,
        initial: Vec<&'d Node>,
        boundary: &mut dyn FnMut(&mut Self, &'d Node) -> JsResult<bool>,
    ) -> JsResult<Vec<&'d Node>> {
        debug_assert_eq!(owners.owners.len(), layers.len());
        let members = |parent: Option<&JsValue>| owners.members(layers, parent);
        let mut result = Vec::new();
        let mut stack: Vec<std::vec::IntoIter<&'d Node>> = vec![initial.into_iter()];
        while let Some(level) = stack.last_mut() {
            let Some(layer) = level.next() else {
                stack.pop();
                continue;
            };
            if is_type(layer, "group") && !boundary(self, layer)? {
                // Group membership forming a cycle recurses until the
                // JavaScript stack overflows; a nesting deeper than the
                // layer count is such a cycle.
                if stack.len() > layers.len() {
                    return Err(JsThrow {
                        kind: "RangeError",
                        message: "Maximum call stack size exceeded".to_owned(),
                    });
                }
                let id = node::get(layer, b"id").to_js();
                stack.push(members(Some(&id)).into_iter());
            } else {
                result.push(layer);
            }
        }
        Ok(result)
    }

    /// `validMatteSource(layers, layer, id)` over the composition's layers.
    pub fn valid_matte_source(&mut self, layer: &Node, id: &JsValue) -> bool {
        let index = self.index();
        crate::matte::valid_matte_source(self.layers(), &index, layer, id)
    }
}

/// What [`Scope::group_span`] keeps for one composition's layers
/// (`Evaluator::group_spans`).
pub(crate) struct GroupSpans {
    /// Keeps the `layers` array alive, so its address names its content: an
    /// edit copies the array it changes (as `crate::track_cache` keeps a
    /// track's keys).
    layers: Option<Node>,
    /// Each layer's group, read once.
    owners: LayerOwners,
    /// By group id: the earliest member start and latest member end
    /// (`None` without members), or what finding the members throws.
    extents: HashMap<JsString, JsResult<Option<(f64, f64)>>>,
}

impl GroupSpans {
    pub(crate) fn of(layers: Option<&Node>) -> GroupSpans {
        let items = node::array(layers).unwrap_or(&[]);
        pm_perf::add(Counter::GroupSpanLayers, items.len() as u64);
        GroupSpans {
            layers: layers.cloned(),
            owners: LayerOwners::of(&items.iter().collect::<Vec<_>>()),
            extents: HashMap::new(),
        }
    }

    /// Whether `layers` is the array this was read from (or, like it, no
    /// array).
    pub(crate) fn read_from(&self, layers: Option<&Node>) -> bool {
        match (node::array(self.layers.as_ref()), node::array(layers)) {
            (Some(kept), Some(now)) => std::ptr::eq(kept, now),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Each layer's group (`L.group` when truthy), read once per layer list: a
/// scan of every layer's `group` member per group was 9% of a viewer frame
/// (docs/engine/perf.md).
#[derive(Debug, Clone)]
pub struct LayerOwners {
    owners: Vec<Option<JsValue>>,
    roots: Vec<usize>,
    groups: HashMap<JsString, Vec<usize>>,
}

impl LayerOwners {
    pub fn root_indices(&self) -> &[usize] {
        &self.roots
    }

    pub fn of(layers: &[&Node]) -> LayerOwners {
        let mut out = Self {
            owners: Vec::with_capacity(layers.len()),
            roots: Vec::new(),
            groups: Default::default(),
        };
        for (index, layer) in layers.iter().enumerate() {
            let value = node::get(layer, b"group");
            let owner = value.truthy().then(|| value.to_js());
            match &owner {
                None => out.roots.push(index),
                Some(JsValue::String(id)) => out.groups.entry(id.clone()).or_default().push(index),
                _ => {}
            }
            out.owners.push(owner);
        }
        out
    }

    fn members<'d>(&self, layers: &[&'d Node], parent: Option<&JsValue>) -> Vec<&'d Node> {
        match parent {
            None => self.roots.iter().map(|&i| layers[i]).collect(),
            Some(JsValue::String(id)) => self
                .groups
                .get(id)
                .into_iter()
                .flatten()
                .map(|&i| layers[i])
                .collect(),
            Some(id) => self
                .owners
                .iter()
                .zip(layers)
                .filter_map(|(owner, &layer)| {
                    owner
                        .as_ref()
                        .is_some_and(|o| js_sem::strict_eq(o, id))
                        .then_some(layer)
                })
                .collect(),
        }
    }

    /// The members of a string-id group, in the flat layer list. A cycle
    /// or malformed subgroup cannot be kept across plans.
    pub fn descendants<'d>(&self, layers: &'d [Node], id: &JsString) -> Option<Vec<&'d Node>> {
        let mut stack = vec![id.clone()];
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        while let Some(group) = stack.pop() {
            if !seen.insert(group.clone()) {
                return None;
            }
            for &i in self.groups.get(&group).into_iter().flatten() {
                let layer = layers.get(i)?;
                out.push(layer);
                if is_type(layer, "group") {
                    stack.push(node::string(node::member(Some(layer), "id"))?.clone());
                }
            }
        }
        Some(out)
    }
}

/// An active transition edge (`activeTransition`'s answer, without the
/// definition).
#[derive(Clone, Copy, Debug)]
pub struct ActiveTransition<'d> {
    pub transition: &'d Node,
    /// `edge === 'in'`.
    pub edge_in: bool,
    /// 0…1.
    pub progress: f64,
}
