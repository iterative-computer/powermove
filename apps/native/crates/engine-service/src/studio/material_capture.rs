//! Immutable source graphs, per-receiver clocks and bounded compositor captures.
use super::*;
use pm_eval::{Comp, Evaluator, Scope};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};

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
    edges: Vec<f64>,
    children: Vec<Child>,
}
impl Clock {
    fn key(&self, document: &pm_model::Document, time: f64) -> Result<String, String> {
        let mut key = if !self.fixed || (time - self.duration).abs() <= 1e-6 {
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
fn constant(value: &Value) -> bool {
    match value {
        Value::Object(m) => {
            !m.get("expr")
                .is_some_and(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                && !m
                    .get("kf")
                    .is_some_and(|v| v.as_array().is_some_and(|a| a.len() > 1))
                && m.values().all(constant)
        }
        Value::Array(a) => a.iter().all(constant),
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
/// or temporal history, so a layer with only constant-parameter instances
/// of these effects (and no external layer inputs) remains a static still.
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

fn static_fx_list(fx: Option<&Vec<Value>>) -> bool {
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
            .is_some_and(is_time_independent_builtin_fx);
        no_inputs && known_static && constant(effect)
    })
}

/// Which extrusion cap (`Some(true)` = front only, `Some(false)` = back only)
/// exclusively uses `source_key` on `layer`. Returns `None` if `layer` is not
/// an extruded layer or if `source_key` is also used by bevel/side/both caps
/// or an object material.
fn exclusive_extrusion_cap(layer: &pm_model::Node, source_key: &str) -> Option<bool> {
    let stored = pm_scene3d::from_model(&layer.to_value()).ok()?;
    if !pm_scene3d::extrusion::enabled(&stored) {
        return None;
    }
    let object = &stored["d"]["data"]["object"];
    if let Some(id) = object["material"]["screen"].as_str()
        && map_key(&json!({"compositionId": id})) == source_key
    {
        return None;
    }
    let object_maps = std::iter::once(&object["material"]["maps"]).chain(
        object["sourceMaterials"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values()),
    );
    for maps in object_maps {
        for source in maps.as_object().into_iter().flat_map(|m| m.values()) {
            if map_key(source) == source_key {
                return None;
            }
        }
    }
    let surfaces = &stored["d"]["extrusion"]["surfaces"];
    let mut front = false;
    let mut back = false;
    for name in pm_scene3d::extrusion::SURFACES {
        let used = surfaces[name]["maps"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .any(|source| map_key(source) == source_key);
        if used {
            match *name {
                "front" => front = true,
                "back" => back = true,
                _ => return None,
            }
        }
    }
    match (front, back) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

fn vec3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn vec3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Exact flat-plane half-space test for an extruded layer's `front` (`z = 0`,
/// outward normal `+z`) or `back` (`z = -depth`, outward normal `-z`) cap:
/// returns `true` only when the camera lies strictly behind the cap plane.
#[allow(clippy::too_many_arguments)]
fn extrusion_cap_facing_away<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d pm_model::Node,
    time: f64,
    depth: f64,
    bridge: &[f64; 16],
    flip: &[f64; 16],
    eye: [f64; 3],
    target: [f64; 3],
    ortho: bool,
    is_front: bool,
) -> bool {
    if !depth.is_finite() || depth < 0. {
        return false;
    }
    let Ok(world3d) = scope.world3d(layer, time, false) else {
        return false;
    };
    let m = pm_scene3d::render::gltf::math::multiply(
        bridge,
        &pm_scene3d::render::gltf::math::multiply(&world3d, flip),
    );
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];
    let origin = [m[12], m[13], m[14]];
    let cross = vec3_cross(c0, c1);
    let det = vec3_dot(cross, c2);
    if !det.is_finite() || det <= 1e-12 {
        return false;
    }
    let n_len = vec3_dot(cross, cross).sqrt();
    if !n_len.is_finite() || n_len <= 1e-12 {
        return false;
    }
    let n_front = [cross[0] / n_len, cross[1] / n_len, cross[2] / n_len];
    let n_cap = if is_front {
        n_front
    } else {
        [-n_front[0], -n_front[1], -n_front[2]]
    };
    let p_cap = if is_front {
        origin
    } else {
        [
            origin[0] - depth * c2[0],
            origin[1] - depth * c2[1],
            origin[2] - depth * c2[2],
        ]
    };
    let view = if ortho {
        vec3_sub(eye, target)
    } else {
        vec3_sub(eye, p_cap)
    };
    let v_len = vec3_dot(view, view).sqrt();
    if !v_len.is_finite() || v_len <= 1e-12 {
        return false;
    }
    vec3_dot(view, n_cap) / v_len <= -0.02
}

fn extrusion_depth_at<'d>(
    scope: &mut Scope<'_, 'd>,
    layer: &'d pm_model::Node,
    time: f64,
    is_front: bool,
) -> Option<f64> {
    if is_front {
        return Some(0.);
    }
    let prop = pm_eval::address::find_prop(layer, &pm_model::JsString::from("geo.depth")).ok()?;
    let value = if let Some(prop) = prop.node() {
        scope
            .evaluated(layer, Some(prop), time, "geo.depth")
            .ok()?
            .to_number()
    } else {
        layer
            .get("d")
            .and_then(|d| d.get("extrusion"))
            .and_then(|e| e.get("p"))
            .and_then(|p| p.get("depth"))
            .and_then(|v| {
                pm_eval::node::number(v.get("v")).or_else(|| pm_eval::node::number(Some(v)))
            })
            .unwrap_or(0.)
    };
    value.is_finite().then_some(value)
}
struct Planner<'a> {
    document: &'a pm_model::Document,
    receiver_comp: &'a str,
    receiver: &'a str,
    visiting: HashSet<(String, Option<String>)>,
    two_dimensional: bool,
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
            fixed &= constant(&candidate)
                && matches!(
                    layer["type"].as_str(),
                    Some("solid" | "shape" | "text" | "null" | "group" | "image" | "precomp")
                )
                && layer["transitionIn"].is_null()
                && layer["transitionOut"].is_null()
                && static_fx_list(layer["fx"].as_array())
                && layer["d"]["animators"].as_array().is_none_or(Vec::is_empty);
            let from = layer["from"].as_f64().unwrap_or(0.);
            let duration = layer["dur"].as_f64().unwrap_or(0.);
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

    pub(super) fn bind_capture_renderer(
        &self,
        renderer: &mut pm_render::Renderer,
    ) -> Result<(), String> {
        if renderer.material_capture_binding() != Some(self.capture_id) {
            if let Some(fonts) = &self.capture_fonts {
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
        let time = request.ticks as f64 / pm_protocol::common::TICKS_PER_SECOND as f64;
        let has_scatter = receiver.layers().iter().any(|layer| {
            layer
                .get("d")
                .and_then(|d| d.get("data"))
                .and_then(|d| d.get("object"))
                .and_then(|o| o.get("scatter"))
                .is_some()
        });
        let playback_camera = if playback && !has_scatter {
            self.resolve(request).ok().and_then(|resolved| {
                let c = &resolved.scene["camera"];
                let cp = &c["p"];
                let choice = self.camera_for(request);
                let ortho = matches!(
                    choice,
                    super::ViewCamera::Orthographic { .. }
                        | super::ViewCamera::Custom {
                            view: FreeView { ortho: true, .. }
                        }
                );
                let (eye, target) = if let Some(view) = choice.pose() {
                    (view.eye, view.target)
                } else {
                    let eye = resolved.camera_position.unwrap_or_else(|| {
                        let e = xyz(cp);
                        [f64::from(e.x), f64::from(e.y), f64::from(e.z)]
                    });
                    let target = resolved
                        .camera_id
                        .as_ref()
                        .and_then(|id| resolved.targets.get(id))
                        .copied()
                        .unwrap_or_else(|| {
                            let t = point(cp, "target");
                            [f64::from(t.x), f64::from(t.y), f64::from(t.z)]
                        });
                    (eye, target)
                };
                let width = pm_eval::node::number(receiver.member("w")).unwrap_or(1.);
                let height = pm_eval::node::number(receiver.member("h"))
                    .unwrap_or(1.)
                    .max(1.);
                let bridge = pm_eval::space3d::pixel_to_scene(width, height);
                let flip = pm_scene3d::render::gltf::math::compose(
                    [0.; 3],
                    [0., 0., 0., 1.],
                    [1., -1., -1.],
                );
                Some((eye, target, ortho, constant(c), bridge, flip))
            })
        } else {
            None
        };
        let mut frames = HashMap::new();
        let mut frame_dedup: HashMap<
            (String, Option<String>, i64, u32, String, String),
            Option<Frame>,
        > = HashMap::new();
        for (owner, source) in refs {
            let receiver_layer = receiver
                .layers()
                .iter()
                .find(|layer| pm_eval::node::is_str(layer.get("id"), &owner));
            // Start decoding the first map just before its receiver's cut.
            // When the composition has a scatter layer, a hidden/out-of-range
            // Studio object can still supply geometry and materials to it.
            let time = if !has_scatter
                && let Some(receiver) = receiver_layer
                && let Some(start) = pm_eval::node::number(receiver.get("from"))
            {
                let end =
                    pm_eval::node::number(receiver.get("dur")).map(|duration| start + duration);
                let lookahead = if playback { 0.25 } else { 1e-6 };
                if time < start - lookahead || end.is_some_and(|end| time > end + 1e-6) {
                    continue;
                }
                time.max(start)
            } else {
                time
            };
            let source_key_id = map_key(&source);
            if let (Some(receiver_layer), Some((eye, target, ortho, cam_const, bridge, flip))) =
                (receiver_layer, &playback_camera)
                && let Some(is_front) = exclusive_extrusion_cap(receiver_layer, &source_key_id)
                && let Some(d_now) = extrusion_depth_at(&mut scope, receiver_layer, time, is_front)
                && extrusion_cap_facing_away(
                    &mut scope,
                    receiver_layer,
                    time,
                    d_now,
                    bridge,
                    flip,
                    *eye,
                    *target,
                    *ortho,
                    is_front,
                )
                && (!*cam_const
                    || extrusion_depth_at(&mut scope, receiver_layer, time + 0.25, is_front)
                        .is_some_and(|d_next| {
                            extrusion_cap_facing_away(
                                &mut scope,
                                receiver_layer,
                                time + 0.25,
                                d_next,
                                bridge,
                                flip,
                                *eye,
                                *target,
                                *ortho,
                                is_front,
                            )
                        }))
            {
                continue;
            }
            let binding_key = (owner.clone(), source_key_id);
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
                let size = if playback { 512 } else { 1024 };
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
                let mut key = base_key;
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
                    cache_bytes: if playback {
                        16 * 1024 * 1024
                    } else {
                        32 * 1024 * 1024
                    },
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
                let previous = self.previous_material(&binding_key);
                match result {
                    Ok(Some(frame)) => {
                        let key = frame.key.clone();
                        let resolved =
                            if let Some(frame) = previous.filter(|frame| frame.key == key) {
                                frame
                            } else {
                                let pixels = if playback {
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
