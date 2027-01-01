//! Viewer controls declared by effects, including local/agent registrations.
use super::*;
use pm_fx_defs::handles::{Handle, Mapping, PointBinding, Stop};
use std::collections::BTreeMap;
#[derive(Clone)]
pub(super) struct Control {
    layer: String,
    prefix: String,
    declaration: Handle,
    world: [f64; 6],
    values: BTreeMap<String, f64>,
    stops: Vec<Stop>,
    visibility: Option<(String, bool)>,
    /// The Gradient effect's own ramp, and how its colours blend.
    ramp: Option<pm_fx_defs::ramp::Blend>,
}
pub(super) struct Drag {
    index: usize,
    part: usize,
    original: Control,
    time: f64,
    pub active: bool,
    pub removed: bool,
    pub(super) color_channel: Option<usize>,
}
impl Control {
    fn stop_key(&self) -> Option<&str> {
        if let Handle::Line { stops: Some(k), .. } = &self.declaration {
            Some(k)
        } else {
            None
        }
    }
    fn stop_point(&self, index: usize) -> Option<[f64; 2]> {
        let p = self.points();
        let t = self.stops.get(index)?.position;
        Some([
            p[0][0] + (p[1][0] - p[0][0]) * t,
            p[0][1] + (p[1][1] - p[0][1]) * t,
        ])
    }
    fn stop_command(&self, time: f64) -> Option<Command> {
        let json = serde_json::to_string(&self.stops).ok()?;
        let mut set = SetProperty::new(
            &self.layer,
            format!("{}{}", self.prefix, self.stop_key()?),
            pm_model::json::parse(&json).ok()?,
            time,
        );
        set.preserve_hand_edits = false;
        set.mark_intent = true;
        Some(Command::Property(PropertyCommand::Set(set)))
    }

    fn point(&self, p: &PointBinding) -> Option<[f64; 2]> {
        Some([*self.values.get(&p.x)?, *self.values.get(&p.y)?])
    }
    fn points(&self) -> Vec<[f64; 2]> {
        let mut p: Vec<_> = self
            .declaration
            .points()
            .into_iter()
            .filter_map(|p| self.point(p))
            .collect();
        if let Some(c) = p.first().copied() {
            match &self.declaration {
                Handle::Angle { angle, .. } => {
                    let a = self.values.get(angle).copied().unwrap_or(0.).to_radians();
                    p.push([c[0] + 60. * a.cos(), c[1] + 60. * a.sin()]);
                }
                Handle::Radius { radius, .. } => {
                    p.push([c[0] + self.values.get(radius).copied().unwrap_or(0.), c[1]])
                }
                _ => (),
            }
        }
        p.into_iter().map(|p| transform(&self.world, p)).collect()
    }
}
fn stop_rgba(color: [f64; 4]) -> Rgba {
    rgba(color.into_iter().fold(0u32, |v, c| {
        (v << 8) | ((c.clamp(0., 1.) * 255.).round() as u32)
    }))
}

type IndexKey = (u64, Option<String>, Option<u64>);

pub(super) struct EffectIndex {
    key: IndexKey,
    layers: std::collections::HashMap<String, usize>,
}

fn effect_layers(p: &pm_kernel::Published) -> (IndexKey, Option<&pm_model::Node>) {
    let comp = p.snapshot.open_comp();
    let layers = p
        .snapshot
        .root()
        .and_then(|root| pm_kernel::model::comp_node(root, comp.as_deref()))
        .and_then(|comp| comp.get("layers"));
    ((p.snapshot.doc_id, comp, layers.map(pm_model::Node::rev)), layers)
}

impl EffectIndex {
    fn new(p: &pm_kernel::Published) -> Self {
        let (key, layers) = effect_layers(p);
        let mut candidates = std::collections::HashMap::new();
        if let Some(pm_model::NodeKind::Array(layers)) = layers.map(pm_model::Node::kind) {
            for (i, layer) in layers.iter().enumerate() {
                let kind = layer.get("type").and_then(crate::node_string);
                let has_effect = matches!(layer.get("fx").map(pm_model::Node::kind),
                    Some(pm_model::NodeKind::Array(fx)) if fx.iter().any(|effect| {
                        !matches!(effect.get("on").map(pm_model::Node::kind),
                            Some(pm_model::NodeKind::Bool(false)))
                    }));
                if (has_effect || kind == Some("extension")
                    || (kind == Some("shader")
                        && layer.get("d").and_then(|d| d.get("viewerHandles")).is_some()))
                    && let Some(id) = layer.get("id").and_then(crate::node_string)
                {
                    candidates.insert(id.to_owned(), i);
                }
            }
        }
        Self { key, layers: candidates }
    }

    fn may_have_controls(&self, selected: &[String]) -> bool {
        !self.layers.is_empty() && selected.iter().any(|id| self.layers.contains_key(id))
    }

    fn read_controls(
        &self,
        p: &pm_kernel::Published,
        kernel: &KernelHandle,
        time: f64,
    ) -> Vec<Control> {
        let Some(root) = p.snapshot.root() else {
            return vec![];
        };
        if !self.may_have_controls(p.selection.layers()) {
            return vec![];
        }
        let state = kernel.state();
        let mut mirror = None;
        let comp_id = p.snapshot.open_comp();
        let mut controls = Vec::new();
        for id in p.selection.layers() {
            let loc = self.layers.get(id).map(|&index| pm_kernel::model::LayerLoc {
                comp_id: comp_id.clone(),
                index,
            });
            let Some(loc) = loc else { continue };
            let Some(layer) = pm_kernel::model::layer_at(root, &loc) else {
                continue;
            };
            let string = |key| layer.get(key).and_then(crate::node_string);
            let mut declarations = Vec::new();
            if let Some(pm_model::NodeKind::Array(fx)) = layer.get("fx").map(pm_model::Node::kind) {
                for effect in fx.iter() {
                    let enabled = effect.get("on").map(pm_model::Node::kind);
                    if matches!(enabled, Some(pm_model::NodeKind::Bool(false))) {
                        continue;
                    }
                    let Some(eid) = effect.get("id").and_then(crate::node_string) else {
                        continue;
                    };
                    let open = !matches!(
                        effect.get("open").map(pm_model::Node::kind),
                        Some(pm_model::NodeKind::Bool(false))
                    );
                    let Some(kind) = effect.get("type").and_then(crate::node_string) else {
                        continue;
                    };
                    let Some(registration) = state.provider("effects", kind) else {
                        continue;
                    };
                    let Ok(definition) = serde_json::from_str::<pm_fx_defs::Definition>(
                        &pm_model::json::to_canonical_string(&registration.definition),
                    ) else {
                        continue;
                    };
                    // Resolve the saved revision, never bind today's keys to an old implementation.
                    let catalog = pm_fx_defs::catalog::EffectCatalog::new(vec![definition]);
                    let Ok(catalog) = catalog else { continue };
                    let version = effect.get("version").and_then(|node| {
                        serde_json::from_str(&pm_model::json::to_canonical_string(&node.to_value()))
                            .ok()
                    });
                    let Ok(definition) = catalog.instance(kind, version.as_ref()) else {
                        continue;
                    };
                    if let Ok(handles) = pm_fx_defs::handles::parse(
                        definition.metadata.get("viewerHandles"),
                        &definition.params,
                    ) {
                        if !handles.is_empty() {
                            let animated = matches!(enabled, Some(pm_model::NodeKind::Object(_)));
                            declarations.push((
                                format!("{eid}."),
                                handles,
                                Some((eid, open, animated, kind == pm_fx_defs::ramp::GRADIENT)),
                            ));
                        }
                    }
                }
            }
            if string("type") == Some("extension") {
                if let Some(registration) = layer
                    .get("d")
                    .and_then(|d| d.get("definition"))
                    .and_then(crate::node_string)
                    .and_then(|id| state.provider("layerTypes", id))
                {
                    if let Ok(raw) = serde_json::from_str::<serde_json::Value>(
                        &pm_model::json::to_canonical_string(&registration.definition),
                    ) {
                        if let Ok(params) = serde_json::from_value::<Vec<pm_fx_defs::Parameter>>(
                            raw["params"].clone(),
                        ) {
                            if let Ok(handles) =
                                pm_fx_defs::handles::parse(raw.get("viewerHandles"), &params)
                            {
                                declarations.push(("x.".into(), handles, None));
                            }
                        }
                    }
                }
            }
            // Shader-layer declarations live beside uniforms. They use exactly
            // the same bindings and gesture path as registered effects.
            if string("type") == Some("shader") {
                if let Some(raw) = layer.get("d").and_then(|d| d.get("viewerHandles")) {
                    if let Ok(handles) = serde_json::from_str::<Vec<Handle>>(
                        &pm_model::json::to_canonical_string(&raw.to_value()),
                    ) {
                        declarations.push(("u.".into(), handles, None));
                    }
                }
            }
            if declarations
                .iter()
                .all(|(_, handles, _)| handles.is_empty())
                || pm_kernel::model::is_locked(root, &loc)
            {
                continue;
            }
            let mirror = mirror.get_or_insert_with(|| QueryMirror::new(p));
            declarations.retain(|(_, handles, effect)| {
                !handles.is_empty()
                    && !effect.is_some_and(|(eid, _, animated, _)| {
                        animated
                            && mirror
                                .queries()
                                .evaluate_property(None, id, &format!("{eid}.$enabled"), time)
                                .ok()
                                .and_then(|value| value.as_bool())
                                == Some(false)
                    })
            });
            if declarations.is_empty() || !mirror.queries().active(None, id, time).unwrap_or(false)
            {
                continue;
            }
            let Ok(world) = mirror.queries().world_matrix(None, id, time) else {
                continue;
            };
            let Some(origin) = geometry_query(p, mirror, |q| q.bounds(None, id, time))
                .ok()
                .flatten()
                .map(|b| [b.x0, b.y0])
            else {
                continue;
            };
            let world = pm_fx_defs::handles::source_mapping(world, origin).0;
            for (prefix, declarations, effect) in declarations {
                for declaration in declarations {
                    let mut keys: Vec<String> = declaration
                        .points()
                        .into_iter()
                        .flat_map(|p| [p.x.clone(), p.y.clone()])
                        .collect();
                    match &declaration {
                        Handle::Angle { angle, .. } => keys.push(angle.clone()),
                        Handle::Radius { radius, .. } => keys.push(radius.clone()),
                        Handle::Line {
                            radial: Some(k), ..
                        } => keys.push(k.clone()),
                        _ => (),
                    }
                    let values: BTreeMap<String, f64> = keys
                        .into_iter()
                        .filter_map(|k| {
                            mirror
                                .queries()
                                .evaluate_property(None, id, &format!("{prefix}{k}"), time)
                                .ok()
                                .and_then(|v| v.as_f64())
                                .map(|v| (k, v))
                        })
                        .collect();
                    let stops = if let Handle::Line { stops: Some(k), .. } = &declaration {
                        mirror
                            .queries()
                            .evaluate_property(None, id, &format!("{prefix}{k}"), time)
                            .ok()
                            .and_then(|v| {
                                serde_json::from_str::<serde_json::Value>(
                                    &pm_model::json::to_canonical_string(&v),
                                )
                                .ok()
                            })
                            .and_then(|v| pm_fx_defs::handles::validate_stops(&v).ok())
                            .unwrap_or_default()
                    } else {
                        vec![]
                    };
                    // While the layer's brightness picks the colours, the
                    // ramp has no line in the frame.
                    let ramp = effect.is_some_and(|(.., ramp)| ramp);
                    if ramp
                        && let Handle::Line { radial: Some(k), .. } = &declaration
                        && values.get(k) == Some(&pm_fx_defs::ramp::SHAPE_BRIGHTNESS)
                    {
                        continue;
                    }
                    // Revisions before `blend` mixed in RGB.
                    let ramp = ramp.then(|| {
                        mirror
                            .queries()
                            .evaluate_property(None, id, &format!("{prefix}blend"), time)
                            .ok()
                            .and_then(|v| v.as_f64())
                            .map_or(
                                pm_fx_defs::ramp::Blend::Rgb,
                                pm_fx_defs::ramp::Blend::from_value,
                            )
                    });
                    let control = Control {
                        layer: id.clone(),
                        prefix: prefix.clone(),
                        declaration,
                        world,
                        values,
                        stops,
                        visibility: effect.map(|(id, open, ..)| (id.to_owned(), open)),
                        ramp,
                    };
                    if control.points().len() >= control.declaration.points().len() {
                        controls.push(control);
                    }
                }
            }
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn plain_layer_uses_the_same_effect_index_as_selection_changes() {
        let layers: Vec<_> = (0..1655)
            .map(|i| serde_json::json!({"id": format!("layer-{i}"), "type": "shape", "fx": []}))
            .collect();
        let p = pm_kernel::detached_publication(
            "effect-index",
            pm_model::json::parse(&serde_json::json!({"layers": layers}).to_string()).unwrap(),
        );
        let index = EffectIndex::new(&p);
        assert!(index.layers.is_empty());
        let mut selection = p.clone();
        selection.selection = pm_kernel::selection::Selection::from_parts(
            vec!["layer-1654".into()], vec![], None,
        );
        assert_eq!(index.key, effect_layers(&selection).0);
        assert!(!index.may_have_controls(selection.selection.layers()));
    }
}

impl GizmoSurface {
    pub(super) fn effects_reread(&mut self, cx: &mut Context<Self>) {
        if self.effect_drag.is_some() {
            return;
        }
        self.effect_read.bump();
        let published = self.kernel.published(&self.project);
        let Some(p) = published.filter(|p| !p.selection.layers().is_empty() && !self.host.playing(cx)) else {
            self.clear_effect_controls(cx);
            return;
        };
        if self.effect_controls.iter().any(|c| !p.selection.layers().contains(&c.layer)) {
            self.clear_effect_controls(cx);
        }
        let (key, _) = effect_layers(&p);
        let cached = self.effect_index.as_ref().filter(|index| index.key == key);
        if cached.is_some_and(|index| !index.may_have_controls(p.selection.layers())) {
            self.clear_effect_controls(cx);
            return;
        }
        let Some(ticket) = self.effect_read.start(()) else {
            return;
        };
        let index = cached.cloned();
        let time = self.host.time(cx);
        let kernel = self.kernel.clone();
        let read = cx.background_spawn(async move {
            let index = index.unwrap_or_else(|| Arc::new(EffectIndex::new(&p)));
            let controls = index.read_controls(&p, &kernel, time);
            (index, controls)
        });
        cx.spawn(async move |this, cx| {
            let (index, controls) = read.await;
            let _ = this.update(cx, |s, cx| {
                s.effect_read.end();
                s.effect_index = Some(index);
                if s.effect_read.is_current(ticket) && s.effect_drag.is_none() {
                    s.adopt_effect_controls(controls, cx);
                }
                if s.effect_read.take_pending().is_some() {
                    s.effects_reread(cx);
                }
            });
        })
        .detach();
    }

    fn clear_effect_controls(&mut self, cx: &mut Context<Self>) {
        if !self.effect_controls.is_empty() || self.effect_picker.is_some() {
            self.adopt_effect_controls(vec![], cx);
        }
    }

    fn adopt_effect_controls(&mut self, mut controls: Vec<Control>, cx: &mut Context<Self>) {
        let selection = self.effect_stop.and_then(|(i, j)| {
            self.effect_controls
                .get(i)
                .map(|c| (c.layer.clone(), c.prefix.clone(), c.declaration.clone(), j))
        });
        controls.retain(|c| {
            c.visibility.as_ref().is_none_or(|(effect, open)| {
                self.host.effect_visible(&c.layer, effect, cx).unwrap_or(*open)
            })
        });
        self.effect_controls = controls;
        self.effect_stop = selection.and_then(|(layer, prefix, declaration, j)| {
            self.effect_controls
                .iter()
                .position(|c| {
                    c.layer == layer
                        && c.prefix == prefix
                        && c.declaration == declaration
                        && j < c.stops.len()
                })
                .map(|i| (i, j))
        });
        if self.effect_picker.is_some() {
            self.effect_picker = self.effect_stop;
            if self.effect_picker.is_none() {
                if let Some((picker, _, _)) = self.effect_colour.take() {
                    picker.update(cx, |p, _| p.cancel_pending());
                }
            }
        }
        self.draw(cx);
        cx.notify();
    }
    #[cfg(test)]
    pub fn effect_points(&self) -> Vec<[f64; 2]> {
        self.effect_controls
            .iter()
            .flat_map(Control::points)
            .collect()
    }
    fn effects_stop_hit(&self, at: [f64; 2], scale: f64) -> Option<(usize, usize)> {
        self.effect_controls
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, c)| {
                c.stops.iter().enumerate().find_map(|(j, _)| {
                    let p = c.stop_point(j)?;
                    ((p[0] - at[0]).abs() * scale <= 8. && (p[1] - at[1]).abs() * scale <= 8.)
                        .then_some((i, j))
                })
            })
    }
    pub(super) fn effects_hit(&self, at: [f64; 2], scale: f64) -> Option<(usize, usize)> {
        // The small white endpoint centres move the line. The coloured square
        // surrounding a coincident stop still selects and moves that stop.
        let endpoint = self
            .effect_controls
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, c)| {
                c.points()
                    .iter()
                    .enumerate()
                    .find(|(_, p)| (p[0] - at[0]).hypot(p[1] - at[1]) * scale <= 4.)
                    .map(|(j, _)| (i, j))
            });
        endpoint
            .or_else(|| self.effects_stop_hit(at, scale).map(|(i, j)| (i, j + 2)))
            .or_else(|| {
                self.effect_controls
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(i, c)| {
                        c.points()
                            .iter()
                            .enumerate()
                            .find(|(_, p)| (p[0] - at[0]).hypot(p[1] - at[1]) * scale <= 9.)
                            .map(|(j, _)| (i, j))
                    })
            })
    }
    fn effects_line_hit(&self, at: [f64; 2], scale: f64) -> Option<(usize, f64)> {
        self.effect_controls
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, c)| {
                if c.stop_key().is_none() || c.stops.len() < 2 {
                    return None;
                }
                let p = c.points();
                let (t, _) = pm_fx_defs::handles::project(at, p[0], p[1]);
                let q = [
                    p[0][0] + t * (p[1][0] - p[0][0]),
                    p[0][1] + t * (p[1][1] - p[0][1]),
                ];
                ((q[0] - at[0]).hypot(q[1] - at[1]) * scale <= 5.).then_some((i, t))
            })
    }
    pub(super) fn effects_down(
        &mut self,
        event: &MouseDownEvent,
        frame: ViewFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.controls || self.host.playing(cx) {
            return false;
        }
        let at = self.to_comp(event.position, frame);
        if self.effect_colour.is_some() {
            if self
                .effects_picker_bounds(frame)
                .is_some_and(|b| b.contains(&event.position))
            {
                return true;
            }
            self.effects_finish_colour(true, cx);
        }
        let double = event.click_count >= 2;
        let hit = if double {
            self.effects_stop_hit(at, frame.scale)
                .map(|(i, j)| (i, j + 2))
                .or_else(|| self.effects_hit(at, frame.scale))
        } else {
            self.effects_hit(at, frame.scale)
        };
        if let Some((index, part)) = hit {
            if let Some(focus) = &self.focus {
                window.focus(focus, cx);
            }
            if part >= 2 {
                self.effect_stop = Some((index, part - 2));
                if double {
                    self.effects_open_colour(index, part - 2, window, cx);
                    cx.notify();
                    return true;
                }
            } else {
                self.effect_stop = None;
                self.effect_picker = None;
            }
            self.effect_drag = Some(Drag {
                index,
                part,
                original: self.effect_controls[index].clone(),
                time: self.host.time(cx),
                active: false,
                removed: false,
                color_channel: None,
            });
            self.set_cursor(CursorStyle::Crosshair, cx);
            cx.notify();
            return true;
        }
        if let Some((index, t)) = self.effects_line_hit(at, frame.scale) {
            let c = &mut self.effect_controls[index];
            let blend = c.ramp.unwrap_or(pm_fx_defs::ramp::Blend::Rgb);
            let Some(j) = pm_fx_defs::ramp::add(&mut c.stops, t, blend) else {
                return true;
            };
            if let Some(command) = c.stop_command(self.host.time(cx)) {
                self.queue
                    .push_back(Job::Transact("Add gradient stop", vec![command], None));
            }
            self.effect_stop = Some((index, j));
            if let Some(focus) = &self.focus {
                window.focus(focus, cx);
            }
            self.pump(cx);
            cx.notify();
            return true;
        }
        self.effect_stop = None;
        false
    }
    pub(super) fn effects_delete(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.controls || self.host.playing(cx) || self.text_session().is_some() {
            return false;
        }
        let Some((i, j)) = self.effect_stop else {
            return false;
        };
        if self.effect_colour.is_some() {
            return false;
        }
        if self.effect_drag.is_some() {
            return true;
        }
        let Some(c) = self.effect_controls.get_mut(i) else {
            return false;
        };
        if pm_fx_defs::handles::delete_stop(&mut c.stops, j) {
            if let Some(command) = c.stop_command(self.host.time(cx)) {
                self.queue
                    .push_back(Job::Transact("Delete gradient stop", vec![command], None));
                self.pump(cx);
            }
            self.effect_stop = None;
            self.effect_picker = None;
            cx.notify();
        }
        true
    }
    /// End the edit while retaining the starting handles until the kernel
    /// publishes the cancellation. The picker can stay open for another edit.
    pub(super) fn effects_release_drag(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.effect_drag.take() else {
            return;
        };
        if commit {
            if drag.removed {
                self.effect_stop = None;
                self.effect_picker = None;
            }
        } else {
            self.effect_controls[drag.index] = drag.original;
        }
        if drag.active {
            self.queue.push_back(Job::Finish(commit));
            self.pump(cx);
        }
        if commit {
            self.effects_reread(cx);
        }
        cx.notify();
    }

    pub(super) fn effects_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        if self.effect_drag.is_some() && self.host.playing(cx) {
            if self.effect_colour.is_some() {
                self.effects_finish_colour(false, cx);
            } else {
                self.on_up(false, None, cx);
            }
            return true;
        }
        if self
            .effect_drag
            .as_ref()
            .is_some_and(|d| d.color_channel.is_some())
        {
            return true;
        }
        let Some(mut drag) = self.effect_drag.take() else {
            return false;
        };
        let Some(frame) = self.host.frame(self.bounds, cx) else {
            self.effect_drag = Some(drag);
            return true;
        };
        if drag.part >= 2 {
            let points = drag.original.points();
            let at = self.to_comp(event.position, frame);
            let screen = |p: [f64; 2]| p.map(|v| v * frame.scale);
            let (stops, removed) = pm_fx_defs::handles::drag_stop(
                &drag.original.stops,
                drag.part - 2,
                screen(at),
                screen(points[0]),
                screen(points[1]),
            );
            drag.removed = removed;
            self.effect_controls[drag.index].stops = stops;
            if !drag.active {
                drag.active = true;
                self.queue.push_back(Job::Begin("Move gradient stop"));
            }
            if let Some(command) = self.effect_controls[drag.index].stop_command(drag.time) {
                self.queue.push_back(Job::Step(vec![command], true));
            }
            self.effect_drag = Some(drag);
            self.pump(cx);
            cx.notify();
            return true;
        }
        let original = &drag.original;
        let bindings = original.declaration.points();
        let mut comp = self.to_comp(event.position, frame);
        if event.modifiers.shift && matches!(original.declaration, Handle::Line { .. }) {
            comp = pm_fx_defs::handles::constrain(comp, original.points()[1 - drag.part]);
        }
        let Some(mut at) = Mapping(original.world).local(comp) else {
            self.effect_drag = Some(drag);
            return true;
        };
        if event.modifiers.shift && matches!(original.declaration, Handle::Rect { .. }) {
            if let Some(other) = original.point(bindings[1 - drag.part]) {
                at = pm_fx_defs::handles::constrain(at, other);
            }
        }
        let mut updates = vec![];
        match &original.declaration {
            Handle::Angle { center, angle } if drag.part == 1 => {
                let c = original.point(center).unwrap();
                let mut a = (at[1] - c[1]).atan2(at[0] - c[0]).to_degrees();
                if event.modifiers.shift {
                    a = (a / 45.).round() * 45.;
                }
                updates.push((angle.clone(), a));
            }
            Handle::Radius { center, radius } if drag.part == 1 => {
                let c = original.point(center).unwrap();
                updates.push((radius.clone(), (at[0] - c[0]).hypot(at[1] - c[1])));
            }
            _ => {
                if let Some(b) = bindings.get(drag.part) {
                    updates.push((b.x.clone(), at[0]));
                    updates.push((b.y.clone(), at[1]));
                }
            }
        }
        if !drag.active {
            drag.active = true;
            self.queue.push_back(Job::Begin("Edit effect handle"));
        }
        let commands = updates
            .iter()
            .map(|(k, v)| {
                let mut set = SetProperty::new(
                    &original.layer,
                    format!("{}{k}", original.prefix),
                    Value::Number(*v),
                    drag.time,
                );
                set.preserve_hand_edits = false;
                set.mark_intent = true;
                Command::Property(PropertyCommand::Set(set))
            })
            .collect();
        for (k, v) in updates {
            self.effect_controls[drag.index].values.insert(k, v);
        }
        self.effect_drag = Some(drag);
        self.queue.push_back(Job::Step(commands, true));
        self.pump(cx);
        self.draw(cx);
        cx.notify();
        true
    }
    pub(super) fn effects_lines(&self, frame: ViewFrame) -> Vec<OverlayLine> {
        let mut lines = vec![];
        let mut push = |a: [f64; 2], b: [f64; 2], color| {
            lines.push(OverlayLine {
                ends: [
                    a[0] / frame.size[0],
                    a[1] / frame.size[1],
                    b[0] / frame.size[0],
                    b[1] / frame.size[1],
                ]
                .map(|n| n as f32),
                color,
            })
        };
        for c in &self.effect_controls {
            let p = c.points();
            if p.len() < 2 {
                continue;
            }
            if matches!(c.declaration, Handle::Rect { .. }) {
                let local: Vec<_> = c
                    .declaration
                    .points()
                    .iter()
                    .filter_map(|p| c.point(p))
                    .collect();
                let a = local[0];
                let b = local[1];
                let corners = [a, [b[0], a[1]], b, [a[0], b[1]]].map(|p| transform(&c.world, p));
                for i in 0..4 {
                    push(corners[i], corners[(i + 1) % 4], [1.; 4]);
                }
            } else {
                push(p[0], p[1], [1.; 4]);
            }
            if let Handle::Line {
                radial: Some(k), ..
            } = &c.declaration
            {
                let shape = c.values.get(k).copied().unwrap_or(0.);
                // The Gradient's other shapes have no radius to show.
                if shape > 0.5 && (c.ramp.is_none() || shape < 1.5) {
                    let a = c.point(c.declaration.points()[0]).unwrap();
                    let b = c.point(c.declaration.points()[1]).unwrap();
                    let r = (a[0] - b[0]).hypot(a[1] - b[1]);
                    let circle: Vec<_> = (0..=64)
                        .map(|i| {
                            let t = i as f64 * std::f64::consts::TAU / 64.;
                            transform(&c.world, [a[0] + r * t.cos(), a[1] + r * t.sin()])
                        })
                        .collect();
                    for pair in circle.windows(2) {
                        push(pair[0], pair[1], [1., 1., 1., 0.6]);
                    }
                }
            }
        }
        lines
    }
    pub(super) fn effects_paint(&self, frame: ViewFrame, window: &mut Window, cx: &mut App) {
        if !self.controls || self.host.playing(cx) || self.text_session().is_some() {
            return;
        }
        for line in self.effects_lines(frame) {
            let [x0, y0, x1, y1] = line.ends;
            let at = |x: f32, y: f32| {
                point(
                    frame.origin.x + px(x * frame.size[0] as f32 * frame.scale as f32),
                    frame.origin.y + px(y * frame.size[1] as f32 * frame.scale as f32),
                )
            };
            for (width, color) in [(3., rgb(0x252525)), (1., rgb(0xffffff))] {
                let mut path = PathBuilder::stroke(px(width));
                path.move_to(at(x0, y0));
                path.line_to(at(x1, y1));
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        }
        for (i, c) in self.effect_controls.iter().enumerate() {
            for (j, stop) in c.stops.iter().enumerate() {
                let Some(p) = c.stop_point(j) else { continue };
                let at = point(
                    frame.origin.x + px((p[0] * frame.scale) as f32),
                    frame.origin.y + px((p[1] * frame.scale) as f32),
                );
                if self.effect_stop == Some((i, j)) {
                    window.paint_quad(
                        PaintQuad::new(Bounds::new(
                            at - point(px(8.), px(8.)),
                            size(px(16.), px(16.)),
                        ))
                        .corner_radii(px(4.))
                        .background(rgb(self.tokens.colors.accent)),
                    );
                }
                let b = Bounds::new(at - point(px(6.), px(6.)), size(px(12.), px(12.)));
                window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px(3.))
                        .background(rgb(0x888888)),
                );
                window.paint_quad(
                    PaintQuad::new(b)
                        .corner_radii(px(3.))
                        .background(stop_rgba(stop.color))
                        .border_widths(1f32)
                        .border_color(rgb(0xffffff)),
                );
            }
        }
        for c in &self.effect_controls {
            for p in c.points() {
                let at = point(
                    frame.origin.x + px((p[0] * frame.scale) as f32),
                    frame.origin.y + px((p[1] * frame.scale) as f32),
                );
                let bounds = Bounds::new(at - point(px(5.), px(5.)), size(px(10.), px(10.)));
                window.paint_quad(
                    PaintQuad::new(bounds)
                        .corner_radii(px(5.))
                        .background(rgb(0xffffff))
                        .border_widths(1f32)
                        .border_color(rgb(0x252525)),
                );
            }
        }
    }
}

impl GizmoSurface {
    #[cfg(test)]
    pub fn effect_gesture_open(&self) -> bool {
        self.effect_drag.as_ref().is_some_and(|d| d.active) && self.gesture.is_some()
    }
    #[cfg(test)]
    pub fn effect_stop_values(&self) -> Vec<Stop> {
        self.effect_controls
            .first()
            .map(|c| c.stops.clone())
            .unwrap_or_default()
    }
    #[cfg(test)]
    pub fn effect_picker_rect(&self, cx: &App) -> Option<Bounds<Pixels>> {
        self.effects_picker_bounds(self.host.frame(self.bounds, cx)?)
    }
    pub(super) fn effects_hover(&self, at: [f64; 2], frame: ViewFrame) -> bool {
        self.effects_hit(at, frame.scale).is_some()
            || self.effects_line_hit(at, frame.scale).is_some()
            || self.effects_picker_bounds(frame).is_some_and(|b| {
                b.contains(&point(
                    frame.origin.x + px((at[0] * frame.scale) as f32),
                    frame.origin.y + px((at[1] * frame.scale) as f32),
                ))
            })
    }
    fn effects_picker_bounds(&self, frame: ViewFrame) -> Option<Bounds<Pixels>> {
        let (i, j) = self.effect_picker?;
        let p = self.effect_controls.get(i)?.stop_point(j)?;
        let anchor = [
            f64::from(f32::from(frame.origin.x)) + p[0] * frame.scale,
            f64::from(f32::from(frame.origin.y)) + p[1] * frame.scale,
        ];
        // Give the shared anchored element the stop itself as its anchor;
        // GPUI snaps its measured size to the window, including status rows.
        Some(Bounds::new(
            point(px(anchor[0] as f32), px((anchor[1] + 18.) as f32)),
            size(px(self.tokens.metrics.color_picker_width), px(320.)),
        ))
    }

    pub(super) fn effects_open_colour(
        &mut self,
        i: usize,
        j: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::{
            colour_model::Color,
            colour_picker::{Edit, Picker},
        };
        self.effect_picker = Some((i, j));
        let color = Color(self.effect_controls[i].stops[j].color.map(|v| v as f32));
        let tokens = self.tokens.clone();
        let source = self.host.sample_color(cx);
        let picker = cx.new(|cx| Picker::new(color, tokens, window, source, cx));
        let subscription = cx.subscribe(&picker, |g, entity, event, cx| match event {
            Edit::Begin => {
                if let Some((i, j)) = g.effect_picker {
                    g.effect_drag = Some(Drag {
                        index: i,
                        part: j + 2,
                        original: g.effect_controls[i].clone(),
                        time: g.host.time(cx),
                        active: true,
                        removed: false,
                        color_channel: Some(0),
                    });
                    g.queue.push_back(Job::Begin("Change gradient stop colour"));
                    g.pump(cx);
                }
            }
            Edit::Value(_) => {
                if let Some((i, j)) = g.effect_picker {
                    let Some(time) = g.effect_drag.as_ref().map(|d| d.time) else {
                        return;
                    };
                    g.effect_controls[i].stops[j].color = entity.read(cx).color.0.map(f64::from);
                    if let Some(command) = g.effect_controls[i].stop_command(time) {
                        g.queue.push_back(Job::Step(vec![command], true));
                        g.pump(cx);
                    }
                    cx.notify();
                }
            }
            Edit::CancelDrag => g.effects_release_drag(false, cx),
            Edit::Finish(commit) => g.effects_finish_colour(*commit, cx),
            Edit::Sample => (),
        });
        self.effect_colour = Some((picker, subscription, window.window_handle()));
        cx.notify();
    }
    pub(super) fn effects_finish_colour(&mut self, commit: bool, cx: &mut Context<Self>) {
        if let Some((picker, _, handle)) = self.effect_colour.take() {
            picker.update(cx, |p, _| p.cancel_pending());
            if let Some(focus) = self.focus.clone() {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| focus.focus(window, cx));
                });
            }
        }
        self.effect_picker = None;
        self.effects_release_drag(commit, cx);
        cx.notify();
    }
    pub(super) fn effects_picker_element(&self, cx: &App) -> Option<AnyElement> {
        let (picker, _, _) = self.effect_colour.as_ref()?;
        let b = self.effects_picker_bounds(self.host.frame(self.bounds, cx)?)?;
        Some(
            deferred(
                anchored().position(b.origin).snap_to_window().child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(picker.clone()),
                ),
            )
            .priority(3)
            .into_any_element(),
        )
    }
    #[cfg(test)]
    pub fn effect_colour_entity(&self) -> Option<Entity<crate::colour_picker::Picker>> {
        self.effect_colour.as_ref().map(|(p, _, _)| p.clone())
    }
}

#[cfg(test)]
mod captures {
    use super::*;
    struct CaptureHost;
    impl Host for CaptureHost {
        fn time(&self, _: &App) -> f64 {
            0.
        }
        fn playing(&self, _: &App) -> bool {
            false
        }
        fn frame(&self, _: Bounds<Pixels>, _: &App) -> Option<ViewFrame> {
            Some(ViewFrame {
                origin: point(px(0.), px(0.)),
                scale: 1.,
                size: [640., 360.],
            })
        }
        fn tool(&self, _: &App) -> Tool {
            Tool::Select
        }
        fn overlay(
            &self,
            _: Vec<OverlayLine>,
            _: Option<crate::gizmo_layer::Placement>,
            _: &mut App,
        ) {
        }
        fn navigate(&self, _: Navigate, _: &mut App) {}
        fn layer_menu(&self, _: Option<String>, _: &mut Window, _: &mut App) {}
        fn report(&self, _: String, _: &mut App) {}
    }
    struct Scene {
        gizmo: Entity<GizmoSurface>,
        image: Arc<RenderImage>,
    }
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let gizmo = self.gizmo.clone();

            // Match the green picker fixture's explicit window backdrop.
            div()
                .size_full()
                .bg(rgb(self.gizmo.read(cx).tokens.colors.window))
                .relative()
                .child(
                    img(ImageSource::Render(self.image.clone()))
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size_full(),
                )
                .children(self.gizmo.read(cx).effects_picker_element(cx))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, cx| {
                            gizmo.update(cx, |g, cx| {
                                g.effects_paint(
                                    ViewFrame {
                                        origin: point(px(0.), px(0.)),
                                        scale: 1.,
                                        size: [640., 360.],
                                    },
                                    window,
                                    cx,
                                )
                            });
                        },
                    )
                    .size_full(),
                )
        }
    }
    #[cfg(target_os = "macos")]
    #[::core::prelude::v1::test]
    #[ignore = "writes headless viewer-control review captures"]
    fn capture_gradient_handles() {
        let dir = std::env::var("PM_GRADIENT_CAPTURE").expect("PM_GRADIENT_CAPTURE");
        std::fs::create_dir_all(&dir).unwrap();
        for (radial, picker) in [(false, false), (true, false), (true, true)] {
            let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
            let ch = |v: serde_json::Value| serde_json::json!({"v":v,"kf":[]});
            let source = serde_json::json!({"id":"capture-project","compId":"capture-comp","w":640,"h":360,"fps":30,"dur":2,"bg":"#000000","assets":{},"comps":{},"layers":[{
            "id":"demo","type":"solid","name":"Gradient Ramp","from":0,"dur":2,"on":true,"p":{"position.x":ch(0.into()),"position.y":ch(0.into()),"scale.x":ch(100.into()),"scale.y":ch(100.into()),"rotation":ch(0.into()),"opacity":ch(100.into())},"d":{"w":640,"h":360,"color":"#FFFFFF"},"fx":[{"id":"ramp","type":"gradient","version":4,"on":true,"open":true,"p":{
                "startX":ch(160.into()),"startY":ch(100.into()),"endX":ch(460.into()),"endY":ch(100.into()),"rampShape":ch((if radial{1}else{0}).into()),"stops":ch(serde_json::json!([{"position":0,"color":[0,0,0,1]},{"position":0.5,"color":[0.5,0.5,0.5,1]},{"position":1,"color":[1,1,1,1]}]))
            }}]}]});
            let kernel = actor.handle();
            kernel
                .open(
                    "capture",
                    pm_kernel::OpenSource::Untitled(
                        pm_model::json::parse(&source.to_string()).unwrap(),
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            kernel
                .call(
                    "capture",
                    Request::new(
                        Caller::native(),
                        SelectionCall::Layers {
                            ids: vec!["demo".into()],
                            add: false,
                        },
                    ),
                )
                .wait()
                .unwrap()
                .unwrap();
            let p = kernel.published("capture").unwrap();
            let mut renderer = pm_render::Renderer::headless().unwrap();
            renderer
                .set_main_effects_for_document(&p.snapshot.document)
                .unwrap();
            let rendered = renderer
                .render(
                    &p.snapshot.document,
                    &p.snapshot.render_comp(),
                    pm_protocol::common::Ticks::ZERO,
                    &pm_render::RenderRequest::sized(
                        pm_protocol::common::Size::new(640, 360),
                        pm_protocol::color::Precision::Float16,
                    ),
                    &pm_render::MapResolver::default(),
                )
                .unwrap();
            assert!(rendered.failures.is_empty(), "{:?}", rendered.failures);
            let pixels: Vec<u8> = renderer
                .read_rgba(&rendered)
                .unwrap()
                .into_iter()
                .map(|v| (v.clamp(0., 1.) * 255.).round() as u8)
                .collect();
            let red_at = |x: usize, y: usize| pixels[(y * 640 + x) * 4];
            assert!(
                red_at(600, 300) > 200,
                "rendered layer must contain the light end of the ramp"
            );
            assert!(
                red_at(160, 140) < 150,
                "rendered layer must contain the dark end of the ramp"
            );
            let mut bytes = vec![];
            {
                let mut png = png::Encoder::new(&mut bytes, 640, 360);
                png.set_color(png::ColorType::Rgba);
                png.set_depth(png::BitDepth::Eight);
                png.write_header()
                    .unwrap()
                    .write_image_data(&pixels)
                    .unwrap();
            }
            std::fs::write(
                format!(
                    "{dir}/layer-{}.png",
                    if radial { "radial" } else { "linear" }
                ),
                &bytes,
            )
            .unwrap();
            // GPUI RenderImage uses BGRA. Upload the real engine pixels directly;
            // an asynchronous PNG asset must not leave the capture background blank.
            let mut bgra = pixels;
            for pixel in bgra.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let image = Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::from_raw(640, 360, bgra).unwrap(),
            )]));

            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(
                    gpui_parley::ParleyTextSystem::new(gpui_parley::SystemFonts::Load)
                        .with_automatic_optical_sizing(),
                ),
                Arc::new(()),
                || {
                    Some(Box::new(
                        gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
                    ))
                },
            );
            let kernel = actor.handle();
            let window = cx
                .open_window(size(px(640.), px(360.)), |window, cx| {
                    let gizmo = cx.new(|cx| {
                        let mut g = GizmoSurface::new(
                            kernel,
                            "capture".into(),
                            pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()),
                            Rc::new(CaptureHost),
                        );
                        // Capture controls resolved from the real selected layer and
                        // its evaluated parameters, through the production reader.
                        let p = g.kernel.published(&g.project).unwrap();
                        let controls = EffectIndex::new(&p).read_controls(&p, &g.kernel, 0.);
                        g.adopt_effect_controls(controls, cx);
                        assert_eq!(g.effect_points(), vec![[160., 100.], [460., 100.]]);
                        assert_eq!(g.effect_stop_values().len(), 3);
                        g.effect_stop = Some((0, 1));
                        if picker {
                            g.effects_open_colour(0, 1, window, cx);
                        }
                        g
                    });
                    cx.new(|_| Scene { gizmo, image })
                })
                .unwrap();
            cx.run_until_parked();
            let screenshot = cx.capture_screenshot(window.into()).unwrap();
            let red_at = |x: u32, y: u32| {
                screenshot
                    .get_pixel(x * screenshot.width() / 640, y * screenshot.height() / 360)
                    .0[0]
            };
            let light = if picker {
                red_at(50, 340)
            } else {
                red_at(600, 300)
            };
            assert!(
                light > 200,
                "capture must show the actual rendered layer, not a black backdrop"
            );
            if !picker {
                assert!(
                    red_at(160, 140) < 150,
                    "capture must retain the ramp's dark end"
                );
            }
            screenshot
                .save(format!(
                    "{dir}/{}.png",
                    if picker {
                        "picker"
                    } else if radial {
                        "radial"
                    } else {
                        "linear"
                    }
                ))
                .unwrap();
        }
    }
}
