//! Immutable source graphs, per-receiver clocks and bounded compositor captures.
use super::*;
use pm_eval::{Comp, Evaluator, Scope};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};

/// The side of a live map; a playing one is drawn at half of it.
const FULL_MAP: u32 = 1024;

#[derive(Clone)]
struct Child {
    receiver: String,
    local: bool,
    material: bool,
    clock: Clock,
}
#[derive(Clone)]
struct Clock {
    composition: String,
    duration: f64,
    fixed: bool,
    /// Composition-time intervals `[start, end]` where keyframed channels vary.
    /// Outside these intervals (when `fixed` is true) the frame is piecewise constant.
    dynamic_ranges: Vec<(f64, f64)>,
    edges: Vec<f64>,
    children: Vec<Child>,
}
impl Clock {
    fn key(&self, document: &pm_model::Document, time: f64) -> Result<String, String> {
        let in_dynamic = self
            .dynamic_ranges
            .iter()
            .any(|&(start, end)| time >= start && time <= end);
        let mut key = if !self.fixed || in_dynamic || (time - self.duration).abs() <= 1e-6 {
            format!("frame:{:x}", time.to_bits())
        } else {
            format!(
                "still:{}",
                self.edges.iter().filter(|e| **e <= time).count()
            )
        };
        if self.children.is_empty() {
            return Ok(key);
        }
        let comp = Comp::resolve(document, &self.composition).map_err(|e| e.to_string())?;
        let open = pm_eval::node::string(document.root().and_then(|r| r.get("compId")))
            .map(|s| s.to_string_lossy());
        let project = open
            .and_then(|id| Comp::resolve(document, &id).ok())
            .unwrap_or_else(|| comp.clone());
        let mut evaluator =
            Evaluator::new().with_expressions(Arc::new(pm_render::expr::PmExprEngine));
        let mut scope = Scope::new(&mut evaluator, &comp, &project);
        for child in &self.children {
            let layer = comp
                .layers()
                .iter()
                .find(|l| pm_eval::node::is_str(l.get("id"), &child.receiver))
                .ok_or("Material clock receiver disappeared")?;
            let mut at = if child.local {
                time
            } else {
                scope
                    .source_time_with(
                        layer,
                        time,
                        if child.material {
                            pm_eval::retime::Retiming::Legacy
                        } else {
                            pm_eval::retime::Retiming::Engine
                        },
                        None,
                    )
                    .map_err(|e| e.message)?
            };
            if child.material && !child.local {
                let source =
                    Comp::resolve(document, &child.clock.composition).map_err(|e| e.to_string())?;
                let fps = pm_eval::node::number(source.member("fps"))
                    .unwrap_or(30.)
                    .max(1.);
                at = ((at * fps + 1e-6)
                    .floor()
                    .max(0.)
                    .min((source.duration() * fps).ceil().max(1.) - 1.))
                    / fps;
            }
            key.push(':');
            key.push_str(&child.clock.key(document, at)?);
        }
        Ok(key)
    }
}
pub(super) struct Plan {
    composition: String,
    layer: Option<String>,
    key: String,
    clock: Clock,
    files: Vec<String>,
    expressions: bool,
}
#[derive(Clone)]
struct Frame {
    key: String,
    pixels: Arc<Vec<u8>>,
}
pub(super) struct Bindings {
    request: SceneRequest,
    tier: Tier,
    frames: HashMap<(String, String), Result<Option<Frame>, String>>,
    playback: bool,
}
fn map_key(source: &Value) -> String {
    source.to_string()
}
fn references(layer: &Value) -> Vec<Value> {
    let object = &layer["d"]["data"]["object"];
    let mut refs = vec![];
    if let Some(id) = object["material"]["screen"].as_str() {
        refs.push(json!({"compositionId":id}));
    }
    let maps = std::iter::once(&object["material"]["maps"])
        .chain(
            object["sourceMaterials"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values()),
        )
        .chain(
            pm_scene3d::extrusion::SURFACES
                .iter()
                .map(|name| &layer["d"]["extrusion"]["surfaces"][name]["maps"]),
        );
    for maps in maps {
        for source in maps.as_object().into_iter().flat_map(|m| m.values()) {
            if source.is_object()
                && (source["compositionId"].is_string() || source["layerId"].is_string())
            {
                refs.push(source.clone());
            }
        }
    }
    refs.sort_by_key(map_key);
    refs.dedup();
    refs
}
fn subtree(layers: &[Value], root: &str) -> Result<HashSet<String>, String> {
    let owner = layers
        .iter()
        .find(|l| l["id"] == root)
        .ok_or_else(|| format!("Material source layer is missing: {root}"))?;
    let mut ids = HashSet::from([root.to_string()]);
    if owner["type"] == "group" {
        loop {
            let mut changed = false;
            for layer in layers {
                if layer["group"].as_str().is_some_and(|g| ids.contains(g)) {
                    if let Some(id) = layer["id"].as_str() {
                        changed |= ids.insert(id.into());
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
    Ok(ids)
}
/// Collect composition-time intervals where keyframed channels vary, returning
/// `false` if any expression or malformed keyframe requires per-frame capture.
fn collect_dynamic_spans(
    value: &Value,
    layer_from: f64,
    ranges: &mut Vec<(f64, f64)>,
    edges: &mut Vec<f64>,
) -> bool {
    match value {
        Value::Object(m) => {
            if m.get("expr")
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            {
                return false;
            }
            if let Some(kf) = m.get("kf").and_then(Value::as_array)
                && kf.len() > 1
            {
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                for frame in kf {
                    let Some(t) = frame.get("t").and_then(Value::as_f64).filter(|t| t.is_finite())
                    else {
                        return false;
                    };
                    lo = lo.min(t);
                    hi = hi.max(t);
                }
                let start = layer_from + lo - 1e-6;
                let end = layer_from + hi + 1e-6;
                ranges.push((start, end));
                edges.extend([start, end]);
            }
            m.values()
                .all(|v| collect_dynamic_spans(v, layer_from, ranges, edges))
        }
        Value::Array(a) => a
            .iter()
            .all(|v| collect_dynamic_spans(v, layer_from, ranges, edges)),
        _ => true,
    }
}
fn has_expression(value: &Value) -> bool {
    match value {
        Value::Object(m) => {
            m.get("expr")
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                || m.values().any(has_expression)
        }
        Value::Array(a) => a.iter().any(has_expression),
        _ => false,
    }
}

/// Built-in effects whose fragment shaders do not read `u_time`, `u_frame`,
/// or temporal history, so a layer with only these effects (and no external
/// layer inputs) changes only where [`collect_dynamic_spans`] says so.
/// An extension's own version of one ([`replaced_effects`]) may read them.
fn is_time_independent_builtin_fx(ty: &str) -> bool {
    matches!(
        ty,
        "applyColorLut"
            | "arithmetic"
            | "blackWhite"
            | "blend"
            | "blur"
            | "brightnessContrast"
            | "calculations"
            | "channelCombiner"
            | "channelMixer"
            | "chroma"
            | "color"
            | "colorBalanceHLS"
            | "colorProfileConverter"
            | "compoundBlur"
            | "displacementMap"
            | "duotone"
            | "exposure"
            | "findEdges"
            | "glow"
            | "gradient"
            | "hdrCompander"
            | "invert"
            | "levels"
            | "levelsIndividual"
            | "motionblurDir"
            | "pixelate"
            | "posterize"
            | "setChannels"
            | "setMatte"
            | "shadow"
            | "sharpen"
            | "shiftChannels"
            | "solidComposite"
            | "stroke"
            | "texturize"
            | "threshold"
            | "tint"
            | "tritone"
            | "unsharpMask"
            | "vignette"
    )
}

/// Effects an extension defines, also under a built-in one's id.
fn replaced_effects(definitions: &pm_protocol::definitions::DefinitionSetSnapshot) -> HashSet<String> {
    use pm_protocol::definitions::{DefinitionKind, DefinitionOrigin};
    definitions
        .definitions
        .iter()
        .filter(|d| d.kind == DefinitionKind::Effect && d.origin != DefinitionOrigin::BuiltIn)
        .map(|d| d.id.as_str().to_string())
        .collect()
}

fn static_fx_list(fx: Option<&Vec<Value>>, replaced: &HashSet<String>) -> bool {
    let Some(list) = fx else {
        return true;
    };
    list.iter().all(|effect| {
        if effect["on"] == false {
            return true;
        }
        let no_inputs = effect["inputs"].as_object().is_none_or(serde_json::Map::is_empty);
        let known_static = effect["type"]
            .as_str()
            .is_some_and(|ty| is_time_independent_builtin_fx(ty) && !replaced.contains(ty));
        no_inputs && known_static
    })
}

struct Planner<'a> {
    document: &'a pm_model::Document,
    receiver_comp: &'a str,
    receiver: &'a str,
    visiting: HashSet<(String, Option<String>)>,
    two_dimensional: bool,
    replaced_effects: HashSet<String>,
}
impl Planner<'_> {
    fn build(&mut self, composition: &str, root: Option<&str>) -> Result<Plan, String> {
        let identity = (composition.to_string(), root.map(str::to_string));
        if self.visiting.len() >= 8 || !self.visiting.insert(identity.clone()) {
            return Err("Material source dependency cycle or excessive nesting".into());
        }
        let previous = self.two_dimensional;
        self.two_dimensional |= root.is_some();
        let result = self.build_inner(composition, root);
        self.two_dimensional = previous;
        self.visiting.remove(&identity);
        result
    }
    fn build_inner(&mut self, composition: &str, root: Option<&str>) -> Result<Plan, String> {
        let resolved = Comp::resolve(self.document, composition).map_err(|e| e.to_string())?;
        let comp =
            pm_scene3d::from_model(&resolved.node().to_value()).map_err(|e| e.to_string())?;
        let layers = comp["layers"]
            .as_array()
            .ok_or("Material composition has no layers")?;
        let mut drawn = match root {
            Some(root) => subtree(layers, root)?,
            None => layers
                .iter()
                .filter_map(|l| l["id"].as_str().map(str::to_string))
                .collect(),
        };
        if composition == self.receiver_comp && (root.is_none() || drawn.contains(self.receiver)) {
            return Err("Material source creates a receiver/composition cycle".into());
        }
        if let Some(root) = root {
            let layer = layers.iter().find(|l| l["id"] == root).unwrap();
            if !matches!(
                layer["type"].as_str(),
                Some("solid" | "shape" | "text" | "image" | "video" | "precomp" | "group")
            ) {
                return Err("Choose an eligible raster artwork or group source".into());
            }
        }
        if self.two_dimensional {
            if layers
                .iter()
                .filter(|l| l["id"].as_str().is_some_and(|id| drawn.contains(id)))
                .any(|l| l["threeD"] == true || pm_scene3d::schema::role(l).is_some())
            {
                return Err("Layer/group material sources cannot contain 3D descendants".into());
            }
        }
        // Draw dependencies may live outside the selected group. Parent/group
        // dependencies enter the signature, without drawing their material.
        loop {
            let mut add: Vec<String> = vec![];
            for layer in layers
                .iter()
                .filter(|l| l["id"].as_str().is_some_and(|id| drawn.contains(id)))
            {
                if let Some(id) = layer["matteSource"].as_str() {
                    add.push(id.to_string());
                }
                for matte in layer["matteSources"].as_array().into_iter().flatten() {
                    if let Some(id) = matte["source"].as_str() {
                        add.push(id.into());
                    }
                }
                for effect in layer["fx"].as_array().into_iter().flatten() {
                    for input in effect["inputs"]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.values())
                    {
                        if let Some(id) = input["layerId"].as_str() {
                            add.push(id.into());
                        }
                    }
                }
            }
            let old = drawn.len();
            for id in add {
                drawn.extend(subtree(layers, &id)?);
            }
            if old == drawn.len() {
                break;
            }
        }
        if composition == self.receiver_comp && (root.is_none() || drawn.contains(self.receiver)) {
            return Err("Material source creates a receiver/composition cycle".into());
        }
        let mut included = drawn.clone();
        loop {
            let mut add: Vec<String> = vec![];
            for layer in layers
                .iter()
                .filter(|l| l["id"].as_str().is_some_and(|id| included.contains(id)))
            {
                for field in ["parent", "group"] {
                    if let Some(id) = layer[field].as_str() {
                        add.push(id.into());
                    }
                }
            }
            let old = included.len();
            included.extend(add);
            if included.len() == old {
                break;
            }
        }
        let selected: Vec<_> = layers
            .iter()
            .filter(|l| l["id"].as_str().is_some_and(|id| included.contains(id)))
            .collect();
        let mut fixed = true;
        let mut dynamic_ranges = vec![];
        let mut edges = vec![];
        let mut children = vec![];
        let mut child_keys = vec![];
        let mut files = BTreeSet::new();
        let mut expressions = false;
        for layer in &selected {
            expressions |= has_expression(layer);
            let mut candidate = (*layer).clone();
            if candidate["type"] == "precomp" {
                if let Some(data) = candidate["d"].as_object_mut() {
                    for key in ["trim", "speed", "timeRemap", "sourceTime"] {
                        data.remove(key);
                    }
                }
            }
            let from = layer["from"].as_f64().unwrap_or(0.);
            let duration = layer["dur"].as_f64().unwrap_or(0.);
            fixed &= collect_dynamic_spans(&candidate, from, &mut dynamic_ranges, &mut edges)
                && matches!(
                    layer["type"].as_str(),
                    Some("solid" | "shape" | "text" | "null" | "group" | "image" | "precomp")
                )
                && layer["transitionIn"].is_null()
                && layer["transitionOut"].is_null()
                && static_fx_list(layer["fx"].as_array(), &self.replaced_effects)
                && layer["d"]["animators"].as_array().is_none_or(Vec::is_empty);
            edges.extend([from - 1e-6, from + duration - 1e-6]);
            if let Some(asset) = layer["d"]["asset"].as_str() {
                files.insert(asset.to_string());
                let record = self
                    .document
                    .root()
                    .and_then(|r| r.get("assets"))
                    .and_then(|a| a.get(asset));
                if record.is_some_and(|a| {
                    pm_eval::node::truthy(a.get("imageSequence"))
                        || pm_eval::node::is_str(a.get("format"), "svg")
                }) {
                    fixed = false;
                }
            }
            if !layer["id"].as_str().is_some_and(|id| drawn.contains(id)) {
                continue;
            }
            if let Some(child) = layer["d"]["comp"]
                .as_str()
                .filter(|_| layer["type"] == "precomp")
            {
                let child = self.build(child, None)?;
                files.extend(child.files.iter().cloned());
                expressions |= child.expressions;
                child_keys.push(child.key.clone());
                children.push(Child {
                    receiver: layer["id"].as_str().unwrap().into(),
                    local: false,
                    material: false,
                    clock: child.clock,
                });
            }
            for source in references(layer) {
                let local = source["layerId"].is_string();
                let comp = source["compositionId"].as_str().unwrap_or(composition);
                let child = self.build(comp, source["layerId"].as_str())?;
                files.extend(child.files.iter().cloned());
                expressions |= child.expressions;
                child_keys.push(child.key.clone());
                children.push(Child {
                    receiver: layer["id"].as_str().unwrap().into(),
                    local,
                    material: true,
                    clock: child.clock,
                });
            }
        }
        let mut digest = blake3::Hasher::new();
        digest.update(
            json!([
                composition,
                root,
                comp["w"],
                comp["h"],
                comp["fps"],
                comp["dur"],
                selected,
                child_keys
            ])
            .to_string()
            .as_bytes(),
        );
        for asset in &files {
            if let Some(record) = self
                .document
                .root()
                .and_then(|r| r.get("assets"))
                .and_then(|a| a.get(asset))
            {
                digest.update(pm_model::json::to_canonical_string(&record.to_value()).as_bytes());
            }
        }
        edges.sort_by(f64::total_cmp);
        edges.dedup_by(|a, b| a.to_bits() == b.to_bits());
        Ok(Plan {
            composition: composition.into(),
            layer: root.map(str::to_string),
            key: digest.finalize().to_hex().to_string(),
            files: files.into_iter().collect(),
            expressions,
            clock: Clock {
                composition: composition.into(),
                duration: resolved.duration(),
                fixed,
                dynamic_ranges,
                edges,
                children,
            },
        })
    }
}
impl DocumentSource {
    pub(super) fn material_references(
        &self,
        request: &SceneRequest,
    ) -> Result<Vec<(String, Value)>, String> {
        // Selectors belong to this immutable document; file/font/time changes
        // affect captured pixels, not which receivers reference which sources.
        let mut cached = self
            .material_references
            .lock()
            .map_err(|_| "Material reference cache poisoned")?;
        if let Some(references) = cached.get(&request.composition) {
            return Ok(references.as_ref().clone());
        }
        let comp = Comp::resolve(&self.snapshot.document, &request.composition)
            .map_err(|e| e.to_string())?;
        let mut out = vec![];
        for layer in comp.layers() {
            let role = pm_eval::parenting::Role3d::of(layer);
            let extrusion = layer.get("d").and_then(|d| d.get("extrusion"));
            if role != Some(pm_eval::parenting::Role3d::Object)
                && !pm_eval::node::truthy(extrusion.and_then(|d| d.get("enabled")))
            {
                continue;
            }
            let layer = pm_scene3d::from_model(&layer.to_value()).map_err(|e| e.to_string())?;
            let id = layer["id"].as_str().ok_or("Material receiver has no ID")?;
            out.extend(
                references(&layer)
                    .into_iter()
                    .map(|source| (id.into(), source)),
            );
        }
        cached.insert(request.composition.clone(), Arc::new(out.clone()));
        Ok(out)
    }
    pub(super) fn captured_material(
        &self,
        request: &SceneRequest,
        owner: &str,
        source: &Value,
    ) -> Result<Option<(String, Arc<Vec<u8>>)>, String> {
        let bindings = self
            .capture_bindings
            .lock()
            .map_err(|_| "Material capture bindings poisoned")?;
        let Some(bindings) = bindings.as_ref().filter(|b| b.request == *request) else {
            return Err("Live layer/group material capture is not ready".into());
        };
        let Some(frame) = bindings.frames.get(&(owner.into(), map_key(source))) else {
            return Ok(None);
        };
        Ok(frame
            .as_ref()
            .map_err(Clone::clone)?
            .as_ref()
            .map(|frame| (format!("capture:{}", frame.key), frame.pixels.clone())))
    }

    fn previous_material(&self, binding_key: &(String, String)) -> Option<Frame> {
        self.capture_bindings
            .lock()
            .ok()?
            .as_ref()?
            .frames
            .get(binding_key)?
            .as_ref()
            .ok()?
            .clone()
    }

    /// Whether the frame before this one asked for it, whatever came of that.
    fn was_material_bound(&self, binding_key: &(String, String)) -> bool {
        self.capture_bindings
            .lock()
            .is_ok_and(|bound| bound.as_ref().is_some_and(|b| b.frames.contains_key(binding_key)))
    }

    /// Whatever draws the captures of `other` goes on with those of this
    /// source: they are of one document, with the same fonts and effects.
    pub(in crate::studio) fn share_captures(&mut self, other: &Self) {
        let fonts = match (&self.capture_fonts, &other.capture_fonts) {
            (Some((own, at)), Some((others, then))) => own.broker.is(&others.broker) && at == then,
            (None, None) => true,
            _ => false,
        };
        if fonts
            && Arc::ptr_eq(&self.snapshot.document, &other.snapshot.document)
            && self.capture_definitions == other.capture_definitions
        {
            self.capture_id = other.capture_id;
        }
    }

    pub(super) fn bind_capture_renderer(
        &self,
        renderer: &mut pm_render::Renderer,
    ) -> Result<(), String> {
        if renderer.material_capture_binding() != Some(self.capture_id) {
            if let Some((fonts, _)) = &self.capture_fonts {
                renderer.set_text_fonts(Some(Box::new(pm_render::text::host::EngineFonts::new(
                    &fonts.broker,
                    &fonts.health,
                ))));
            } else {
                renderer.set_text_fonts(None);
            }
            renderer.set_document_effects(
                &self.snapshot.document,
                &self.capture_definitions.definitions,
            )?;
            renderer.set_material_capture_binding(self.capture_id);
        }
        Ok(())
    }

    pub(super) fn capture_materials(
        &self,
        renderer: &mut pm_render::Renderer,
        request: &SceneRequest,
        tier: Tier,
    ) -> Result<bool, String> {
        let refs = self.material_references(request)?;
        let interrupt = crate::MATERIAL_PLAYBACK.with(|value| value.borrow().clone());
        let playback = interrupt.is_some() && !matches!(tier, Tier::Final { .. });
        let interrupted = || {
            interrupt.as_ref().is_some_and(|(now, armed)| {
                now.load(std::sync::atomic::Ordering::Acquire) != *armed
            })
        };
        if refs.is_empty() {
            return Ok(false);
        }
        self.bind_capture_renderer(renderer)?;
        let receiver = Comp::resolve(&self.snapshot.document, &request.composition)
            .map_err(|e| e.to_string())?;
        let mut evaluator =
            Evaluator::new().with_expressions(Arc::new(pm_render::expr::PmExprEngine));
        let project = self
            .snapshot
            .open_comp()
            .and_then(|id| Comp::resolve(&self.snapshot.document, &id).ok())
            .unwrap_or_else(|| receiver.clone());
        let mut scope = Scope::new(&mut evaluator, &receiver, &project);
        let has_scatter = receiver.layers().iter().any(|layer| {
            layer
                .get("d")
                .and_then(|d| d.get("data"))
                .and_then(|d| d.get("object"))
                .and_then(|o| o.get("scatter"))
                .is_some()
        });
        let mut frames = HashMap::new();
        let mut frame_dedup: HashMap<
            (String, Option<String>, i64, u32, String, String),
            Option<Frame>,
        > = HashMap::new();
        for (owner, source) in refs {
            let time = super::pose_time(request, &owner);
            let receiver_layer = receiver
                .layers()
                .iter()
                .find(|layer| pm_eval::node::is_str(layer.get("id"), &owner));
            let mut early = false;
            // Start decoding the first map just before its receiver's cut.
            // When the composition has a scatter layer, a hidden/out-of-range
            // Studio object can still supply geometry and materials to it.
            let time = if !has_scatter
                && let Some(receiver) = receiver_layer
                && let Some(start) = pm_eval::node::number(receiver.get("from"))
            {
                let end =
                    pm_eval::node::number(receiver.get("dur")).map(|duration| start + duration);
                let lookahead = if playback && !renderer.next_shot_captured() { 0.25 } else { 1e-6 };
                if time < start - lookahead || end.is_some_and(|end| time > end + 1e-6) {
                    continue;
                }
                early = time < start - 1e-6;
                time.max(start)
            } else {
                time
            };
            let binding_key = (owner.clone(), map_key(&source));
            let result = (|| -> Result<Option<Frame>, String> {
                let plan = {
                    let mut plans = self
                        .capture_plans
                        .lock()
                        .map_err(|_| "Material source plans poisoned")?;
                    if let Some(plan) = plans.get(&binding_key) {
                        plan.clone()
                    } else {
                        let mut planner = Planner {
                            document: &self.snapshot.document,
                            receiver_comp: &request.composition,
                            receiver: &owner,
                            visiting: HashSet::new(),
                            two_dimensional: false,
                            replaced_effects: replaced_effects(&self.capture_definitions),
                        };
                        let composition = source["compositionId"]
                            .as_str()
                            .unwrap_or(&request.composition);
                        let plan =
                            Arc::new(planner.build(composition, source["layerId"].as_str())?);
                        plans.insert(binding_key.clone(), plan.clone());
                        plan
                    }
                };
                let target = Comp::resolve(&self.snapshot.document, &plan.composition)
                    .map_err(|e| e.to_string())?;
                let fps = pm_eval::node::number(target.member("fps"))
                    .unwrap_or(30.)
                    .max(1.);
                // A 60 fps scene does not need to convert 60 full-resolution
                // source planes for a screen that is only a part of the preview.
                let capture_rate = if playback { fps.min(30.) } else { fps };
                let at = if plan.layer.is_some() {
                    let origin = if playback {
                        receiver_layer
                            .and_then(|layer| pm_eval::node::number(layer.get("from")))
                            .unwrap_or(0.)
                    } else {
                        0.
                    };
                    let time =
                        origin + ((time - origin) * capture_rate + 1e-6).floor() / capture_rate;
                    (time * fps + 1e-6).floor() / fps
                } else {
                    let layer = receiver_layer.ok_or("Material receiver disappeared")?;
                    let mapped = scope
                        .source_time_with(layer, time, pm_eval::retime::Retiming::Legacy, None)
                        .map_err(|e| e.message)?;
                    let at = (mapped * capture_rate + 1e-6).floor() / capture_rate;
                    ((at * fps + 1e-6)
                        .floor()
                        .max(0.)
                        .min((target.duration() * fps).ceil().max(1.) - 1.))
                        / fps
                };
                let mut base_key = plan.key.clone();
                if plan.expressions {
                    base_key.push_str(&format!(":revision:{}", self.snapshot.revision));
                }
                for asset in &plan.files {
                    base_key.push_str(asset);
                    if let Some(path) = self.media.paths.get(asset) {
                        base_key.push_str(&path.to_string_lossy());
                        if let Ok(metadata) = std::fs::metadata(path) {
                            base_key.push_str(&format!(
                                ":{}:{:?}",
                                metadata.len(),
                                metadata.modified().ok()
                            ));
                        }
                    }
                }
                if plan
                    .files
                    .iter()
                    .any(|asset| self.media.resolving.contains(asset))
                {
                    return Ok(None);
                }
                let size = if playback { FULL_MAP / 2 } else { FULL_MAP };
                let at_ticks = (at * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i64;
                let frame_key = plan.clock.key(&self.snapshot.document, at)?;
                let dedup_key = (
                    plan.composition.clone(),
                    plan.layer.clone(),
                    at_ticks,
                    size,
                    base_key.clone(),
                    frame_key.clone(),
                );
                if let Some(cached) = frame_dedup.get(&dedup_key) {
                    return Ok(cached.clone());
                }
                let mut key = base_key.clone();
                if playback {
                    // Retimed receivers can use different frames of one
                    // source. A queued preview belongs to its own receiver.
                    key.push_str(&format!(":receiver:{owner}"));
                }
                let capture = pm_render::MaterialCaptureRequest {
                    composition: plan.composition.clone(),
                    layer: plan.layer.clone(),
                    time: pm_protocol::common::Ticks::new(at_ticks)
                        .map_err(|e| format!("{e:?}"))?,
                    width: size,
                    height: size,
                    source_key: key,
                    frame_key,
                    cache_bytes: 64 * 1024 * 1024,
                    final_output: matches!(tier, Tier::Final { .. }),
                };
                let result = if playback {
                    renderer.set_interrupt(interrupt.clone());
                    let result = renderer.try_capture_material(
                        &self.snapshot.document,
                        &capture,
                        &self.media,
                    );
                    renderer.set_interrupt(None);
                    result
                } else {
                    renderer
                        .capture_material(&self.snapshot.document, &capture, &self.media)
                        .map(Some)
                };
                // The first picture of a shot: the model would show without its
                // screen until the one asked for now is read back. One that was
                // taken ahead of the shot does, or it is waited for, once.
                let first = playback && !early && !self.was_material_bound(&binding_key);
                let result = match result {
                    Ok(None) | Err(pm_render::RenderError::MediaPending)
                        if first && !interrupted() =>
                    {
                        let ahead = pm_render::MaterialCaptureRequest {
                            source_key: base_key,
                            width: FULL_MAP,
                            height: FULL_MAP,
                            ..capture.clone()
                        };
                        match renderer.retained_material(&self.snapshot.document, &ahead) {
                            Some(frame) => Ok(Some(frame)),
                            None => renderer
                                .capture_material(&self.snapshot.document, &capture, &self.media)
                                .map(Some),
                        }
                    }
                    result => result,
                };
                let previous = self.previous_material(&binding_key);
                match result {
                    Ok(Some(frame)) => {
                        let key = frame.key.clone();
                        let resolved =
                            if let Some(frame) = previous.filter(|frame| frame.key == key) {
                                frame
                            } else {
                                let pixels = if frame.width < FULL_MAP {
                                    Arc::new(expand_playback_map(&frame.pixels, size as usize))
                                } else {
                                    frame.pixels.clone()
                                };
                                Frame { key, pixels }
                            };
                        frame_dedup.insert(dedup_key, Some(resolved.clone()));
                        Ok(Some(resolved))
                    }
                    Ok(None) | Err(pm_render::RenderError::MediaPending) => {
                        Ok(previous.filter(|_| playback))
                    }
                    Err(error) if !capture.final_output => {
                        if std::env::var_os("STUDIO_TIMINGS").is_some() {
                            eprintln!("Studio material capture {owner}: {error}");
                        }
                        Ok(previous.filter(|_| playback))
                    }
                    Err(error) => Err(error.to_string()),
                }
            })();
            // Not there yet is not an answer for the frame that shows it.
            if early && !matches!(result, Ok(Some(_))) {
                continue;
            }
            frames.insert(binding_key, result);
        }
        let mut bindings = self
            .capture_bindings
            .lock()
            .map_err(|_| "Material capture bindings poisoned")?;
        let changed = bindings.as_ref().is_none_or(|old| {
            old.request != *request
                || old.tier != tier
                || old.playback != playback
                || old.frames.len() != frames.len()
                || frames
                    .iter()
                    .any(|(key, frame)| match (old.frames.get(key), frame) {
                        (Some(Ok(Some(a))), Ok(Some(b))) => a.key != b.key,
                        (Some(Ok(None)), Ok(None)) => false,
                        (Some(Err(a)), Err(b)) => a != b,
                        _ => true,
                    })
        });
        *bindings = Some(Bindings {
            request: request.clone(),
            tier,
            playback,
            frames,
        });
        Ok(changed)
    }
}

// The Studio array has one grid for imported images and live maps. Expand
// the playback map to that grid after the smaller render/readback.
fn expand_playback_map(pixels: &[u8], size: usize) -> Vec<u8> {
    let stride = size * 8;
    let mut expanded = vec![0u8; stride * size * 2];
    let src_row_bytes = size * 4;
    let dst_pair_bytes = stride * 2;
    for (source, rows) in pixels
        .chunks_exact(src_row_bytes)
        .zip(expanded.chunks_exact_mut(dst_pair_bytes))
    {
        let (first, second) = rows.split_at_mut(stride);
        for (pixel, pair) in source.chunks_exact(4).zip(first.chunks_exact_mut(8)) {
            let p = u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
            let doubled = (u64::from(p) << 32) | u64::from(p);
            pair.copy_from_slice(&doubled.to_ne_bytes());
        }
        second.copy_from_slice(first);
    }
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_caches_still_segments_around_keyframed_fade() {
        let mut ranges = vec![];
        let mut edges = vec![];
        let solid = json!({
            "from": 0.0,
            "dur": 2.733,
            "p": {
                "opacity": {
                    "expr": null,
                    "v": 100.0,
                    "kf": [
                        {"t": 2.483, "v": 100.0},
                        {"t": 2.733, "v": 0.0}
                    ]
                }
            }
        });
        assert!(collect_dynamic_spans(&solid, 0.0, &mut ranges, &mut edges));
        edges.extend([0.0 - 1e-6, 2.733 - 1e-6]);
        edges.sort_by(f64::total_cmp);
        let clock = Clock {
            composition: "c".into(),
            duration: 10.0,
            fixed: true,
            dynamic_ranges: ranges,
            edges,
            children: vec![],
        };
        let doc = pm_kernel::DocumentStore::new_untitled(
            pm_model::json::parse(&json!({"id":"p","compId":"c","comps":{"c":{"id":"c","name":"c","w":16,"h":16,"fps":60,"dur":10,"layers":[]}}}).to_string()).unwrap(),
        )
        .snapshot()
        .document;
        let before_a = clock.key(&doc, 0.1).unwrap();
        let before_b = clock.key(&doc, 2.0).unwrap();
        let during_a = clock.key(&doc, 2.5).unwrap();
        let during_b = clock.key(&doc, 2.6).unwrap();
        let after_a = clock.key(&doc, 3.0).unwrap();
        let after_b = clock.key(&doc, 9.0).unwrap();
        assert!(before_a.starts_with("still:"));
        assert_eq!(before_a, before_b);
        assert!(during_a.starts_with("frame:"));
        assert_ne!(during_a, during_b);
        assert!(after_a.starts_with("still:"));
        assert_eq!(after_a, after_b);
        assert_ne!(before_a, after_a);
    }

    #[test]
    fn clock_offsets_keyframe_span_by_layer_from_and_rejects_expressions() {
        let mut ranges = vec![];
        let mut edges = vec![];
        let shifted = json!({
            "p": {
                "x": {
                    "expr": null,
                    "v": 0.0,
                    "kf": [{"t": 0.5, "v": 0.0}, {"t": 1.0, "v": 10.0}]
                }
            }
        });
        assert!(collect_dynamic_spans(&shifted, 2.0, &mut ranges, &mut edges));
        assert_eq!(ranges.len(), 1);
        assert!((ranges[0].0 - (2.5 - 1e-6)).abs() < 1e-9);
        assert!((ranges[0].1 - (3.0 + 1e-6)).abs() < 1e-9);

        let with_expr = json!({"p": {"x": {"expr": "time * 10", "v": 0.0, "kf": []}}});
        assert!(!collect_dynamic_spans(&with_expr, 0.0, &mut ranges, &mut edges));
    }

    /// The first frame that plays has the picture its surface shows: the one
    /// taken ahead of the shot, or its own. It used to have the model's.
    #[test]
    fn the_first_playing_frame_shows_its_live_surface() {
        use pm_studio3d_engine::compositor::Source;
        let art = json!({"layerId":"art"});
        let mut comp = json!({"id":"test","w":64,"h":64,"fps":30,"dur":2,"layers":[]});
        let mut object = pm_scene3d::service::new_layer(
            &comp, "object", "Object", pm_scene3d::schema::Role::Object,
            json!({"object":{"source":{"primitive":"box"},"material":{"maps":{"color":art}}}}),
            json!({}), true, None, 0.,
        ).unwrap();
        object["from"] = json!(1.);
        let solid = json!({
            "id":"art","type":"solid","name":"Hidden art","on":false,"from":0,"dur":2,
            "d":{"w":64,"h":64,"color":"#FF0000"},"p":{"opacity":{"v":100}}
        });
        comp["layers"] = json!([object, solid]);
        let project = json!({"id":"project","compId":"test","comps":{"test":comp},"assets":{}});
        let doc = pm_kernel::DocumentStore::new_untitled(pm_scene3d::to_model(&project)).snapshot().document;
        let request = |seconds: f64| SceneRequest {
            composition: "test".into(),
            revision: doc.revision(),
            ticks: (seconds * pm_protocol::common::TICKS_PER_SECOND as f64) as i64,
            width: 64,
            height: 64,
            still: None,
        };
        let red = |source: &DocumentSource, request: &SceneRequest| {
            source.captured_material(request, "object", &art).unwrap().is_some_and(|(_, pixels)| {
                pixels.len() == (FULL_MAP * FULL_MAP * 4) as usize && pixels.chunks_exact(4).all(|p| p == [255, 0, 0, 255])
            })
        };
        let play = |source: &DocumentSource, renderer: &mut pm_render::Renderer, request: &SceneRequest| {
            crate::MATERIAL_PLAYBACK.replace(Some((Arc::new(std::sync::atomic::AtomicU64::new(0)), 0)));
            let done = source.prepare_materials(renderer, request, Tier::QualityPlayback);
            crate::MATERIAL_PLAYBACK.replace(None);
            done.unwrap();
        };
        // Nothing was taken ahead.
        let mut renderer = pm_render::Renderer::headless().unwrap();
        let source = DocumentSource::new(doc.clone(), Default::default());
        play(&source, &mut renderer, &request(1.));
        assert!(red(&source, &request(1.)));
        // Another source took one ahead, with the renderer that goes on.
        let mut renderer = pm_render::Renderer::headless().unwrap();
        DocumentSource::new(doc.clone(), Default::default())
            .prepare_materials(&mut renderer, &request(1.), Tier::QualityPlayback)
            .unwrap();
        let source = DocumentSource::new(doc.clone(), Default::default());
        play(&source, &mut renderer, &request(1. + 1. / 30.));
        assert!(red(&source, &request(1. + 1. / 30.)));
        assert_eq!(renderer.material_capture_stats().captures, 1, "the other is still being read");
        // Just before the shot its picture is started, unless that is done
        // elsewhere.
        for elsewhere in [false, true] {
            let mut renderer = pm_render::Renderer::headless().unwrap();
            renderer.set_next_shot_captured(elsewhere);
            let source = DocumentSource::new(doc.clone(), Default::default());
            for _ in 0..200 {
                play(&source, &mut renderer, &request(0.9));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(renderer.material_capture_stats().captures > 0, !elsewhere);
        }
    }
}
