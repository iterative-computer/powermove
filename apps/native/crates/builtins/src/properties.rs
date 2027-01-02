//! Properties presentation using model-issued, selection-fenced leases.
use pm_environment::here;
use pm_kernel::commands::timing::{RetimeMode, TimingCommand};
use pm_kernel::commands::transform::FrameFit;
use pm_kernel::{Caller, Request};
use pm_model::{Node, NodeKind};
use pm_panel_inspector::{
    Binding, FieldType, Inspector, PropertyId,
    v4_properties::{V4Action, V4Adapter, V4Plan},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
mod characters;
mod colour;
mod reset;
mod settings;
mod vector;
mod outliner;
mod smart_groups;
#[cfg(test)]
mod text_weight_tests;

#[derive(Default)]
pub struct Properties {
    adapter: V4Adapter,
    characters: Option<characters::Characters>,
    clipboard: Option<settings::Clipboard>,
    key: String,
    handles: BTreeMap<String, String>,
    /// What each font family offers for variation, read once (CoreText
    /// enumerates every installed face); Refresh Fonts forgets it.
    fonts: BTreeMap<String, pm_panel_inspector::content::FontFacts>,
    /// The fonts the project carries, and which are missing or different here.
    pub project_fonts: Option<pm_kernel::project_fonts::SharedProjectFonts>,
    font_report: pm_kernel::project_fonts::FontReport,
    /// The axes the Type Settings rows were built from, by row id.
    axes: BTreeMap<String, pm_panel_inspector::content::FontAxis>,
    collapsed: BTreeMap<String, bool>,
    selection: Vec<String>,
    document: Option<u64>,
    sequence: u64,
    /// The viewer's layers left out of the frame, `{layer id: reason}`.
    pub failures: Value,
    pub vector_edit: Value,
    vector_point_scope: Value,
    vector_point_generation: u64,
    pub vector_ghosts: Value,
    vector_stagger_open: bool,
    vector_stagger_frames: i32,
    vector_stagger_order: String,
    vector_stagger_seed: u64,
    vector_picker: Option<Vec<Value>>,
    vector_defaults: BTreeMap<String, Value>,
    /// Initial values also apply after a sparse vector channel has been authored.
    vector_reset: BTreeMap<String, Value>,
    /// Commands a row action asks the app to run (a sheet, another panel's
    /// view); the backend sends them on.
    pub(crate) commands: Vec<(String, Vec<Value>)>,
    /// Each listed row's label, for what a row action shows about it.
    labels: BTreeMap<String, String>,
    /// Multi-axis property rows (`position`, `scale`, `anchor`, `orientation`,
    /// `rotation3d`, `target`) mapped to their exact active channel paths on
    /// the current layer so row-level keyframing, reset, expressions and graph
    /// actions always target every visible axis (including 3D Z / X / Y).
    row_channels: BTreeMap<String, Vec<String>>,
    /// Imported files by asset ID, for a model's material slots (read once
    /// per asset into `slots`).
    pub originals: BTreeMap<String, std::path::PathBuf>,
    slots: BTreeMap<String, Vec<Value>>,
    model_parts: BTreeMap<String, Vec<pm_scene3d::geometry::ModelPart>>,
    part_names: BTreeMap<String, String>,
    pub(crate) part_profile: Option<std::path::PathBuf>,
    part_layouts: BTreeMap<String, crate::part_organizer::Presentation>,
    part_asset: Option<String>,
    /// The model part a viewer double-click requested, tracked by request
    /// number so each request expands its section once.
    part_request: u64,
    /// The registered transitions (v1's transitions-basic and any an
    /// extension adds), for a transition's Type menu and parameter labels.
    pub transitions: Vec<RegisteredTransition>,
    /// Effect parameter display metadata synced from the winning registry,
    /// used to label effect controls added to Text Animators.
    pub effect_params: std::collections::HashMap<
        (String, String),
        pm_panel_inspector::v4_effects::ParameterPresentation,
    >,
}
/// A transition the registry offers: its id, name, definition and each
/// parameter's label by key.
#[derive(Clone, Debug, PartialEq)]
pub struct RegisteredTransition {
    pub id: String,
    pub label: String,
    pub definition: pm_kernel::commands::effects::TransitionDefinition,
    pub labels: BTreeMap<String, String>,
}
const PART_TRANSFORMS: &[(&str, &str, &[&str], &str, f64)] = &[
    ("position", "Position", &["x", "y", "z"], "", 0.01),
    ("rotation", "Rotation", &["rx", "ry", "rz"], "°", 1.),
    ("scale", "Scale", &["scale"], "%", 1.),
];
// Part offsets are normalized to the imported model. A landscape layer can
// magnify a single scrub step enough to send a small prop out of the viewer.
fn part_position_step(step: f64, scale_percent: f64) -> (f64, u32) {
    let magnification = (scale_percent.abs() / 100.).clamp(1., 10000.);
    (step / magnification, 2 + magnification.log10().ceil() as u32)
}

#[test]
fn part_scrub_compensates_for_large_and_mirrored_models() {
    assert_eq!(part_position_step(0.01, 100.), (0.01, 2));
    assert_eq!(part_position_step(0.01, 0.), (0.01, 2));
    for scale in [3400., -3400.] {
        let (step, precision) = part_position_step(0.01, scale);
        assert!((step * 34. - 0.01).abs() < 1e-12);
        assert_eq!(precision, 4);
    }
}
const PART_MATERIAL_FIELDS: &[(&str, &str, Option<(f64, f64, f64)>, &str)] = &[
    ("color", "Color", None, ""),
    ("metallic", "Metalness", Some((0., 1., 0.01)), ""),
    ("roughness", "Roughness", Some((0., 1., 0.01)), ""),
    ("clearcoat", "Clearcoat", Some((0., 1., 0.01)), ""),
    ("transmission", "Transmission", Some((0., 1., 0.01)), ""),
    ("ior", "IOR", Some((1., 2.6, 0.01)), ""),
    ("emissionColor", "Emission", None, ""),
    ("emissionIntensity", "Emission Strength", Some((0., 100., 0.1)), ""),
    ("iridescence", "Iridescence", Some((0., 1200., 10.)), "nm"),
];

fn part_material_default(
    object: &Value,
    slot: Option<&Value>,
    key: &str,
    range: Option<(f64, f64, f64)>,
) -> Value {
    let material_key = match key {
        "metallic" => "metalness",
        "emissionColor" => "emissive",
        "emissionIntensity" => "emissiveIntensity",
        _ => key,
    };
    let raw = if object["useSourceMaterials"] == true {
        slot.map(|s| s["values"][key].clone())
            .unwrap_or(Value::Null)
    } else {
        object["material"]["p"][material_key]["v"].clone()
    };
    match range {
        None => {
            if raw.is_string() {
                raw
            } else if key == "emissionColor" {
                json!("#000000")
            } else {
                json!("#FFFFFF")
            }
        }
        Some((min, _, _)) => {
            if raw.is_number() {
                raw
            } else {
                json!(min)
            }
        }
    }
}

/// The two transition fields and their slot names.
const TRANSITION_EDGES: [(&str, &str, pm_kernel::commands::effects::Edge); 2] = [
    (
        "transitionIn",
        "in",
        pm_kernel::commands::effects::Edge::In,
    ),
    (
        "transitionOut",
        "out",
        pm_kernel::commands::effects::Edge::Out,
    ),
];
/// What Add Expression… starts from, as the shipped editor did.
pub const STARTING_EXPRESSION: &str = "value + wiggle(2, 20)";
fn node_string(node: &Node) -> Option<&str> {
    match node.kind() {
        NodeKind::String(value) => value.as_str(),
        _ => None,
    }
}

fn member(node: &Node, key: &str) -> Value {
    node.get(key)
        .map(|value| super::data::wire(&value.to_value()))
        .unwrap_or_default()
}

// The studio and extrusion presenters consume a JSON record. Give them only
// the fields they read, so paths, vertices and unrelated channels stay native.
fn studio_record(layer: &Node) -> Value {
    let mut data = serde_json::Map::new();
    if let Some(content) = layer.get("d") {
        let definition = content.get("definition").and_then(node_string);
        for key in [
            "definition",
            "studio3d",
            "extrusion",
            "color",
            "fill",
            "size",
            "w",
            "h",
        ] {
            if content.get(key).is_some() {
                data.insert(key.into(), member(content, key));
            }
        }
        if matches!(
            definition,
            Some(
                pm_scene3d::schema::OBJECT | pm_scene3d::schema::LIGHT | pm_scene3d::schema::CAMERA
            )
        ) {
            data.insert("data".into(), member(content, "data"));
        }
    }
    json!({"type":member(layer, "type"),"threeD":member(layer, "threeD"),
        "separateDimensions":member(layer, "separateDimensions"),"d":data})
}

impl Properties {
    /// A row's expression field, when one of its channels has an expression:
    /// the source, what the parser says about it, and a lease that writes
    /// every channel of the row.
    fn expression(
        &mut self,
        model: &mut Inspector,
        row: &str,
        bindings: Vec<Binding>,
        source: Option<String>,
        time: f64,
    ) -> Result<Option<Value>, String> {
        let Some(source) = source else {
            return Ok(None);
        };
        let mut runtime_error = None;
        for binding in &bindings {
            if let Some(id) = model.bound_property(binding) {
                runtime_error = runtime_error.or(model
                    .expression_error(&id, time)
                    .map_err(|e| e.to_string())?);
            }
        }
        let key = format!("expr.{row}");
        let handle = match self.handles.get(&key) {
            Some(handle) => handle.clone(),
            None => {
                let handle = self
                    .adapter
                    .register(model, bindings)
                    .map_err(|e| e.to_string())?;
                self.handles.insert(key.clone(), handle.clone());
                handle
            }
        };
        let error = runtime_error
            .or_else(|| pm_kernel::commands::properties::expression_diagnostic(&source));
        Ok(Some(
            json!({"binding":{"handle":handle,"channels":[key]},"source":source,"error":error}),
        ))
    }
    pub(crate) fn lease(
        &mut self,
        model: &Inspector,
        id: &str,
        binding: Binding,
    ) -> Result<Value, String> {
        let handle = if let Some(handle) = self.handles.get(id) {
            handle.clone()
        } else {
            let handle = if id.starts_with("smart:") {
                self.adapter.register_control(model, binding)
            } else {
                self.adapter.register(model, vec![binding])
            }.map_err(|e| e.to_string())?;
            self.handles.insert(id.into(), handle.clone());
            handle
        };
        Ok(json!({"handle":handle,"channels":[id]}))
    }
    pub(crate) fn replace_originals(&mut self, originals: &BTreeMap<String, std::path::PathBuf>) {
        let keep = |id: &String| originals.contains_key(id) && originals.get(id) == self.originals.get(id);
        self.model_parts.retain(|id, _| keep(id));
        self.part_layouts.retain(|id, _| keep(id));
        self.slots.retain(|id, _| keep(id));
        self.originals.clone_from(originals);
    }
    /// The viewer's `focusPart` fact: a new request opens that slot's section.
    pub fn focus_part(&mut self, fact: &Value) {
        let (Some(_layer), Some(slot), Some(request)) = (
            fact["layer"].as_str(),
            fact["slot"].as_u64(),
            fact["seq"].as_u64(),
        ) else {
            return;
        };
        if request != self.part_request {
            self.part_request = request;
            self.collapsed.insert(format!("3d.part.{slot}"), false);
        }
    }
    pub fn snapshot(
        &mut self,
        model: &mut Inspector,
        time: f64,
        playing: bool,
    ) -> Result<Value, String> {
        if self.document != Some(model.document_id()) {
            self.clipboard = None;
        }
        if self.document != Some(model.document_id()) || self.selection != model.selected_layers() {
            self.adapter.retire();
            self.handles.clear();
            self.row_channels.clear();
            self.selection = model.selected_layers().to_vec();
            // Keep axes supplied for the first selection. Only a previous
            // document can have left its own font facts behind.
            if self.document.is_some_and(|old| old != model.document_id()) {
                self.fonts.clear();
            }
            self.document = Some(model.document_id());
            self.vector_stagger_open = false;
            self.vector_stagger_frames = 2;
            self.vector_stagger_order = "layer".into();
            self.vector_stagger_seed = 0;
            self.key.clear();
        }
        if self.key.is_empty() {
            self.sequence = self
                .sequence
                .checked_add(1)
                .ok_or("Properties identity exhausted")?;
            self.key = format!("properties:{}:{}", model.document_id(), self.sequence);
        }
        let report = (self.project_fonts.as_ref())
            .map(|fonts| fonts.0.report(model.document_id()))
            .unwrap_or_default();
        if self.font_report != report {
            self.fonts.clear();
            self.font_report = report;
        }
        self.part_names.clear();
        self.part_asset = None;
        self.vector_defaults.clear();
        self.vector_reset.clear();
        let target = if let Some(id) = model.primary() {
            let layer = model.layer_node(id).map_err(|e| e.to_string())?;
            let kind = layer.get("type").and_then(node_string).unwrap_or("");
            json!({"kind":"layers","key":self.key,"count":model.selected_layers().len(),"first":{"id":id,"name":layer.get("name").and_then(node_string).unwrap_or(""),"type":kind,"typeLabel":super::data::kind_label(kind),"locked":!model.editable(id),"audio":kind=="audio","acceptsEffects": !matches!(kind,"audio"|"camera")},"sharedType":if model.selected_layers().iter().all(|id|model.layer_node(id).ok().and_then(|l|l.get("type")).and_then(node_string)==Some(kind)) {Some(kind)} else {None}})
        } else {
            json!({"kind":"composition","key":self.key})
        };
        // A Studio 3D layer: its role, environment kind and the name it goes by.
        let record = model
            .primary()
            .and_then(|id| model.layer_node(id).ok())
            .map(studio_record);
        let studio = record.as_ref().and_then(|r| {
            if let Some((role, _)) = pm_panel_studio3d::properties::fields(r) {
                let data = &r["d"]["data"];
                let env = pm_panel_studio3d::properties::environment(data);
                return Some((role, env, studio_label(role, env, data)));
            }
            if r["type"] == "null" && r["threeD"] == true && r["d"]["studio3d"] == true {
                return Some((pm_panel_studio3d::properties::Role::Object, None, "3D Null"));
            }
            None
        });
        let mut target = target;
        if let Some((role, _, label)) = &studio
            && model.selected_layers().len() == 1
        {
            // Layers named for their kind usually show the generic 3D label.
            // The inspector uses the Camera label to format camera headings.
            let named = target["first"]["name"].as_str().unwrap_or("") == *label;
            target["first"]["typeLabel"] = json!(
                if named && *role != pm_panel_studio3d::properties::Role::Camera {
                    "3D Layer"
                } else {
                    label
                }
            );
            target["first"]["acceptsEffects"] = json!(false);
            target["first"]["studio"] = json!(true);
        }
        if model.selected_layers().len() == 1
            && let Some(reason) = model
                .primary()
                .and_then(|id| self.failures.get(id))
        {
            // Failures are per layer: each layer reports only its own. One
            // that is a sentence for the person already comes as `said`.
            target["first"]["error"] = match reason.get("said") {
                Some(said) => said.clone(),
                None => json!(failure_copy(reason.as_str().unwrap_or_default(), studio.is_some())),
            };
        }
        let mut sections = vec![];
        if let Some(layer) = model.primary().map(str::to_owned) {
            let kind = target["first"]["type"].as_str().unwrap_or_default();
            let characters = self.selected_characters(model).map(|c| c.readout(model));
            let selected_font = characters.as_ref().and_then(|selection| {
                let font = model.binding_state(&Binding::Content { layer: layer.clone(), field: "font".into() }, time).ok()?;
                selection.read(model, "font", font.value, time).0.as_str().map(str::to_owned)
            });
            if kind == "text" {
                let document = model.document_id();
                let carried = self.project_fonts.as_ref().map(|f| (f, document));
                model
                    .bind_text_weights(|family| {
                        let family = selected_font.as_deref().unwrap_or(family);
                        let facts = self.fonts.entry(family.into())
                            .or_insert_with(|| font_facts(family, carried));
                        facts.axes.iter().find(|axis| axis.tag == "wght").cloned()
                    })
                    .map_err(|e| e.to_string())?;
            }
            let audio = kind == "audio";
            let mut vector_sections = self.vector_sections(model, &layer, time)?;
            let vector_shape = vector_sections.iter().any(|section| section["id"] == "vector-fill");
            // Animators sit under Transform, not ahead of the layer's own
            // properties.
            let animators = vector_sections
                .iter()
                .position(|section| section["id"] == "vector-animators")
                .map(|i| vector_sections.remove(i));
            sections.extend(vector_sections);
            if model.selected_layers().len() == 1 && !audio && studio.is_none() && !vector_shape {
                sections.extend(self.transition_sections(model, &layer, time)?);
            }
            let mut character_rows = vec![];
            let mut content = vec![];
            let mut layer_rows = vec![];
            let mut time_rows = vec![];
            let mut trim_rows = vec![];
            // The model decides applicability; this adapter only maps authored
            // labels and supported control descriptors to frozen v4 rows.
            let fields = model.fields().map_err(|e| e.to_string())?;
            // A contributed layer type's definition, read once (not a copy of the
            // layer per field).
            let definition = model
                .layer_node(&layer)
                .ok()
                .and_then(|l| l.get("d")?.get("definition").and_then(node_string))
                .map(str::to_owned)
                .unwrap_or_default();
            for field in fields {
                let contributed = match &field.binding {
                    Binding::Property(id) => id
                        .path
                        .strip_prefix("x.")
                        .and_then(|key| model.layer_param(&definition, key))
                        .cloned(),
                    _ => None,
                };
                // A pen path's Trim Paths channel (`g.<path>.trimStart`).
                let trim = match &field.binding {
                    Binding::Property(id) => trim_row(&id.path),
                    _ => None,
                };
                let row_id = contributed
                    .as_ref()
                    .map(|p| format!("content.x.{}", p.key))
                    .or_else(|| trim.as_ref().map(|(id, _, _)| id.clone()));
                let (id, label, unit) = match &field.binding {
                    Binding::Property(_) if trim.is_some() => {
                        let (_, label, unit) = trim.as_ref().expect("trim");
                        (row_id.as_deref().unwrap_or_default(), *label, *unit)
                    }
                    // A contributed layer type's parameter, labelled by its definition.
                    Binding::Property(_) if contributed.is_some() => (
                        row_id.as_deref().unwrap_or_default(),
                        contributed.as_ref().map_or("", |p| p.label.as_str()),
                        "",
                    ),
                    _ => match field.row {
                        Some(row) => (row.id, row.label, row.unit),
                        None => continue,
                    },
                };
                let mut state = match model.binding_state(&field.binding, time) {
                    Ok(state) => state,
                    Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                let character_field = characters.as_ref().zip(characters::field(id));
                if id == "content.italic" && state.value == pm_model::Value::Null {
                    state.value = pm_model::Value::Bool(false);
                }
                if let Some((selection, key)) = character_field {
                    (state.value, state.mixed) = selection.read(model, key, state.value, time);
                }
                let lease = self.lease(model, id, field.binding.clone())?;
                let value = super::data::wire(&state.value);
                let control = match (&field.kind, &value) {
                    (FieldType::Number(spec), Value::Number(_)) => {
                        let mut axis = json!({"binding":lease,"value":value,"unit":unit,"step":spec.step,"precision":2,"mixed":state.mixed});
                        if let Some(min) = spec.min {
                            axis["min"] = json!(min);
                        }
                        if let Some(max) = spec.max {
                            axis["max"] = json!(max);
                        }
                        json!({"kind":"number","axes":[axis]})
                    }
                    (FieldType::Boolean, Value::Bool(_)) => {
                        json!({"kind":"toggle","binding":lease,"value":value,"mixed":state.mixed})
                    }
                    (FieldType::Text, Value::String(_)) => {
                        json!({"kind":"text","multiline":id=="content.text","binding":lease,"value":value,"mixed":state.mixed})
                    }
                    // The swatch and its hex beside it, both editable (v1).
                    (FieldType::Color, Value::String(_)) => {
                        let hex = self.lease(model, &format!("{id}#hex"), field.binding.clone())?;
                        let mut control = json!({"kind":"colour","binding":lease,"value":value,
                            "mixed":state.mixed,"hexBinding":hex,"hex":value});
                        // What the picture is drawn with can be seen through;
                        // a label cannot.
                        // Character styles store one RGBA value. Leave all
                        // digits in the hex editor and omit the layer opacity lease.
                        if character_field.is_none() && matches!(id, "content.color" | "content.strokeColor") {
                            let (rgb, alpha) = colour::split(value.as_str().unwrap_or_default());
                            control["hex"] = json!(rgb);
                            control["opacityBinding"] =
                                self.lease(model, &format!("{id}#opacity"), field.binding.clone())?;
                            control["opacity"] = json!(alpha);
                        }
                        control
                    }
                    (FieldType::Font, Value::String(_)) => {
                        json!({"kind":"font","binding":lease,"value":value,"options":[],"mixed":state.mixed})
                    }
                    // Text alignment is three glyphs, not a menu of words (v1).
                    (FieldType::Choice, _) if id == "content.align" => json!({
                        "kind":"segmented","binding":lease,"value":value,"mixed":state.mixed,
                        "options":[
                            {"id":"left","label":"Align Left","symbol":"text.alignleft"},
                            {"id":"center","label":"Align Center","symbol":"text.aligncenter"},
                            {"id":"right","label":"Align Right","symbol":"text.alignright"},
                        ],
                    }),
                    (FieldType::Choice, _) => {
                        let options = match id {
                            "content.shape" => {
                                titled(&["rect", "ellipse", "polygon", "star", "line"])
                            }
                            "content.fit" => titled(&["cover", "contain", "stretch"]),
                            "content.weight" => {
                                let mut options = vec![
                                    json!({"v":100,"label":"Thin"}),
                                    json!({"v":200,"label":"Extra Light"}),
                                    json!({"v":300,"label":"Light"}),
                                    json!({"v":400,"label":"Regular"}),
                                    json!({"v":500,"label":"Medium"}),
                                    json!({"v":600,"label":"Semi Bold"}),
                                    json!({"v":700,"label":"Bold"}),
                                    json!({"v":800,"label":"Extra Bold"}),
                                    json!({"v":900,"label":"Black"}),
                                ];
                                if let Some(axis) = model.weight_axis(&layer) {
                                    options.retain(|o| {
                                        let w = o["v"].as_f64().unwrap();
                                        axis.min.is_none_or(|min| w >= min)
                                            && axis.max.is_none_or(|max| w <= max)
                                    });
                                    // Some older fonts use a scale like 0.5–3.2. Their
                                    // numeric axis is the only meaningful weight control.
                                    if options.is_empty() {
                                        continue;
                                    }
                                }
                                if let Some(weight) = value.as_f64()
                                    && !options.iter().any(|o| o["v"].as_f64() == Some(weight))
                                {
                                    let label = format!("{weight:.2}");
                                    options.push(json!({"v":weight,"label":label.trim_end_matches('0').trim_end_matches('.')}));
                                    options.sort_by(|a, b| {
                                        a["v"]
                                            .as_f64()
                                            .unwrap()
                                            .total_cmp(&b["v"].as_f64().unwrap())
                                    });
                                }
                                json!(options)
                            }
                            _ if contributed.is_some() => json!(
                                contributed
                                    .iter()
                                    .flat_map(|p| p.options.iter().map(super::data::wire))
                                    .collect::<Vec<_>>()
                            ),
                            // Every layer a layer can follow is the host's to list
                            // when the menu opens (`HostRows`): the closed button
                            // shows only None and the current layer.
                            "layer.parent" | "layer.matteSource" => {
                                let mut options = vec![json!({"v":null,"label":"None"})];
                                if let Some(current) = value.as_str() {
                                    let label = model
                                        .layer_name(current)
                                        .unwrap_or_else(|| current.to_owned());
                                    options.push(json!({"v":current,"label":label}));
                                }
                                json!(options)
                            }
                            // After Effects' Track Matte modes, the kernel's values.
                            "layer.matteMode" => json!(
                                [
                                    ("alpha", "Alpha Matte"),
                                    ("alpha-inverted", "Alpha Inverted Matte"),
                                    ("luma", "Luma Matte"),
                                    ("luma-inverted", "Luma Inverted Matte"),
                                ]
                                .map(|(v, label)| json!({"v": v, "label": label}))
                            ),
                            // The kernel's modes, in its order.
                            "layer.blend" => titled(&pm_kernel::commands::layers::BLEND_MODES),
                            _ => continue,
                        };
                        let mut choice = json!({"kind":"choice","binding":lease,"value":value,"options":options,"mixed":state.mixed});
                        if let Some(source) = match id {
                            "layer.parent" => Some("layer-parents"),
                            "layer.matteSource" => Some("layer-mattes"),
                            _ => None,
                        } {
                            choice["rows"] = json!({"source": source, "layer": layer});
                        }
                        choice
                    }
                    _ => continue,
                };
                let animation = if !field.animatable || character_field.is_some() {
                    Value::Null
                } else {
                    json!(if state.key_at_playhead {
                        "key-at-playhead"
                    } else if state.animated {
                        "animated"
                    } else {
                        "static"
                    })
                };
                let mut row = json!({"id":id,"label":label,"locked":!model.editable(&layer),"animation":animation,"control":control});
                if field.animatable && character_field.is_none()
                    && let Some(expression) = self.expression(
                        model,
                        id,
                        vec![field.binding.clone()],
                        state.expression.clone(),
                        time,
                    )?
                {
                    row["expression"] = expression;
                }
                if id == "layer.blend" && matches!(kind, "camera" | "light" | "null") {
                    // Nothing it draws to blend.
                    continue;
                }
                if character_field.is_some() {
                    character_rows.push(row);
                } else if id.starts_with("layer.") {
                    layer_rows.push(row);
                } else if id.starts_with("trim.") {
                    trim_rows.push(row);
                } else if matches!(id, "content.timeRemap" | "content.sourceTime") {
                    time_rows.push(row);
                } else if studio.is_none() {
                    // A 3D layer's canvas size is not something you edit.
                    content.push(row);
                }
            }
            let mut type_settings = self.type_settings(
                model, &layer, selected_font.as_deref(), characters.as_ref(), time,
            )?;
            if !character_rows.is_empty() {
                // Keep variation axes beside the font they affect.
                let mut section = type_settings.take().unwrap_or_else(|| json!({}));
                if let Some(axes) = section["rows"].as_array_mut() {
                    character_rows.append(axes);
                }
                section["id"] = json!("characters");
                section["title"] = json!("Selected Characters");
                section["collapsed"] = json!(self.collapsed.get("characters").copied().unwrap_or(false));
                section["rows"] = json!(character_rows);
                sections.push(section);
            }
            if !content.is_empty() && !vector_shape {
                let mut section = json!({"id":"content","title":"Content","collapsed":self.collapsed.get("content").copied().unwrap_or(kind == "text"),"rows":content});
                // The picture placed in the frame, beside the box it fills
                // (Layer ▸ Transform's three).
                if matches!(kind, "image" | "video" | "precomp") {
                    section["actions"] = json!(["fit-frame", "fill-frame", "centre-frame"]);
                }
                sections.push(section);
            }
            if !trim_rows.is_empty() && !vector_shape {
                sections.push(json!({"id":"trim","title":"Trim Paths","collapsed":self.collapsed.get("trim").copied().unwrap_or(false),"rows":trim_rows}));
            }
            // Time (`RetimingSection.svelte`): the three buttons, then the
            // remapping rows once a layer has a source time channel.
            if matches!(target["first"]["type"].as_str(), Some("video" | "precomp")) {
                let remapped = model
                    .layer_node(&layer)
                    .ok()
                    .is_some_and(|l| l.get("d").and_then(|d| d.get("sourceTime")).is_some());
                if !remapped {
                    time_rows.clear();
                }
                sections.push(json!({"id":"time","title":"Time","collapsed":self.collapsed.get("time").copied().unwrap_or(false),"rows":time_rows,"actions":["time-remap","freeze-frame","reverse"]}));
            }
            if let Some(section) = type_settings {
                sections.push(section);
            }
            if kind == "captions" && model.selected_layers().len() == 1 {
                sections.extend(self.caption_sections(model, &layer)?);
            }
            // One 3D section after content, single selection only.
            if model.selected_layers().len() == 1
                && let Some(record) = record.as_ref()
            {
                if let Some((role, fields)) = pm_panel_studio3d::properties::fields(record) {
                    sections.extend(self.part_sections(model, &layer, record, time)?);
                    sections
                        .extend(self.scene_sections(model, &layer, record, role, fields, time)?);
                } else if matches!(record["type"].as_str(), Some("text" | "shape")) {
                    sections.extend(self.extrude_sections(model, &layer, record, time)?);
                }
            }
            if let Some((role, env, _)) = &studio {
                if *env != Some("world") {
                    let rows = self.transform_3d(model, &layer, *role, time)?;
                    if !rows.is_empty() {
                        let transform = json!({"id":"transform","title":"Transform","collapsed":self.collapsed.get("transform").copied().unwrap_or(false),"rows":rows});
                        if *role == pm_panel_studio3d::properties::Role::Camera {
                            sections.insert(0, transform);
                        } else {
                            sections.push(transform);
                        }
                    }
                }
            } else if !audio {
                let mut rows = vec![];
                let three_d = record.as_ref().is_some_and(|r| r["threeD"] == true);
                let mut groups = vec![
                    (
                        "position",
                        "Position",
                        vec!["position.x", "position.y"],
                        "px",
                        1.,
                    ),
                    ("scale", "Scale", vec!["scale.x", "scale.y"], "%", 1.),
                ];
                if three_d {
                    groups[0].2.push("position.z");
                    groups[1].2.push("scale.z");
                    // Orientation and Rotation are unified into a single 3D
                    // Rotation row; only show legacy Orientation when a layer
                    // already carries non-zero, animated, or scripted values.
                    let has_legacy_orientation = ["orientation.x", "orientation.y", "orientation.z"]
                        .iter()
                        .any(|path| {
                            let binding = Binding::Property(PropertyId::new(&layer, *path));
                            model.binding_state(&binding, time).is_ok_and(|state| {
                                state.animated
                                    || state.key_at_playhead
                                    || state.mixed
                                    || state.expression.is_some()
                                    || state
                                        .value
                                        .as_f64()
                                        .is_some_and(|v| v.abs() > 1e-6)
                            })
                        });
                    if has_legacy_orientation {
                        groups.push((
                            "orientation",
                            "Orientation",
                            vec!["orientation.x", "orientation.y", "orientation.z"],
                            "°",
                            1.,
                        ));
                    }
                    groups.push((
                        "rotation3d",
                        "Rotation",
                        vec!["rotation.x", "rotation.y", "rotation"],
                        "°",
                        1.,
                    ));
                    if target["sharedType"] == "camera" {
                        groups.push(("perspective", "Perspective", vec!["perspective"], "mm", 1.));
                    }
                } else {
                    groups.push(("rotation", "Rotation", vec!["rotation"], "°", 1.));
                }
                let mut anchor = vec!["anchor.x", "anchor.y"];
                if three_d {
                    anchor.push("anchor.z");
                }
                groups.extend([
                    ("skew", "Skew", vec!["skew"], "°", 1.),
                    ("anchor", "Anchor Point", anchor, "px", 1.),
                    ("opacity", "Opacity", vec!["opacity"], "%", 1.),
                ]);
                for (id, label, paths, unit, step) in groups {
                    let mut axes = vec![];
                    let mut all_keyed = true;
                    let mut any_animated = false;
                    let mut active_paths = vec![];
                    let (mut bound, mut expression) = (vec![], None);
                    for (index, path) in paths.iter().enumerate() {
                        let binding = Binding::Property(PropertyId::new(&layer, *path));
                        let state = match model.binding_state(&binding, time) {
                            Ok(state) => state,
                            Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                            Err(error) => return Err(error.to_string()),
                        };
                        let value = state
                            .value
                            .as_f64()
                            .ok_or_else(|| format!("Non-numeric {path}"))?;
                        if !state.key_at_playhead {
                            all_keyed = false;
                        }
                        if state.key_at_playhead || state.animated {
                            any_animated = true;
                        }
                        active_paths.push((*path).to_owned());
                        bound.push(binding.clone());
                        expression = expression.or_else(|| state.expression.clone());
                        let mut axis = json!({"binding":self.lease(model,path,binding)?,"value":value,"unit":unit,"step":step,"precision":2,"mixed":state.mixed,"animation": if state.key_at_playhead { "key-at-playhead" } else if state.animated { "animated" } else { "static" }});
                        if paths.len() > 1 {
                            axis["axis"] = json!(["X", "Y", "Z"][index]);
                        }
                        if *path == "opacity" {
                            axis["min"] = json!(0);
                            axis["max"] = json!(100);
                        } else if *path == "perspective" {
                            axis["min"] = json!(0.001);
                        }
                        axes.push(axis);
                    }
                    if !axes.is_empty() {
                        let animation = if all_keyed {
                            "key-at-playhead"
                        } else if any_animated {
                            "animated"
                        } else {
                            "static"
                        };
                        if active_paths.len() > 1 {
                            self.row_channels.insert(id.into(), active_paths);
                        } else {
                            self.row_channels.remove(id);
                        }
                        let mut row = json!({"id":id,"label":label,"locked":!model.editable(&layer),"animation":animation,"control":{"kind":"number","axes":axes}});
                        if id == "position" {
                            row["separateDimensions"] = json!(
                                record
                                    .as_ref()
                                    .is_some_and(|r| r["separateDimensions"] == true)
                            );
                        }
                        if id == "scale" {
                            let layer_node = model.layer_node(&layer).map_err(|e| e.to_string())?;
                            row["linked"] =
                                json!(member(layer_node, "scaleLinked").as_bool().unwrap_or(true));
                        }
                        if let Some(expression) =
                            self.expression(model, id, bound, expression, time)?
                        {
                            row["expression"] = expression;
                        }
                        rows.push(row);
                    }
                }
                // A layer saved without transform channels has nothing to list.
                if !rows.is_empty() {
                    sections.push(json!({"id":"transform","title":"Transform","collapsed":self.collapsed.get("transform").copied().unwrap_or(false),"rows":rows}));
                }
                if three_d {
                    let locked = !model.editable(&layer);
                    let dof_blur_binding = Binding::Property(PropertyId::new(&layer, "dofBlur"));
                    let dof_blur_state = model.binding_state(&dof_blur_binding, time).ok();
                    let dof_blur_val = dof_blur_state
                        .as_ref()
                        .and_then(|s| s.value.as_f64())
                        .unwrap_or(0.);
                    let dof_on = dof_blur_val > 0.;
                    let toggle_lease = self.control_lease("25d.dof.enabled");
                    let mut dof_rows = vec![json!({
                        "id": "25d.dof.enabled",
                        "label": "Depth of Field",
                        "locked": locked,
                        "control": {"kind": "toggle", "binding": toggle_lease, "value": dof_on}
                    })];
                    if dof_on {
                        for (id, label, path, unit, step, min, max) in [
                            ("dofFocus", "Focus Distance", "dofFocus", "px", 5., None, None),
                            ("dofBlur", "Blur Strength", "dofBlur", "%", 1., Some(0.), Some(100.)),
                        ] {
                            let binding = Binding::Property(PropertyId::new(&layer, path));
                            if let Ok(state) = model.binding_state(&binding, time)
                                && let Some(val) = state.value.as_f64()
                            {
                                let animation = if state.key_at_playhead {
                                    "key-at-playhead"
                                } else if state.animated {
                                    "animated"
                                } else {
                                    "static"
                                };
                                let mut axis = json!({
                                    "binding": self.lease(model, path, binding.clone())?,
                                    "value": val,
                                    "unit": unit,
                                    "step": step,
                                    "precision": 2,
                                    "mixed": state.mixed,
                                    "animation": animation
                                });
                                if let Some(min) = min {
                                    axis["min"] = json!(min);
                                }
                                if let Some(max) = max {
                                    axis["max"] = json!(max);
                                }
                                let mut row = json!({
                                    "id": id,
                                    "label": label,
                                    "locked": locked,
                                    "animation": animation,
                                    "control": {"kind": "number", "axes": [axis]}
                                });
                                if let Some(expression) =
                                    self.expression(model, id, vec![binding], state.expression.clone(), time)?
                                {
                                    row["expression"] = expression;
                                }
                                dof_rows.push(row);
                            }
                        }
                    }
                    sections.push(json!({
                        "id": "dof",
                        "title": "Depth of Field",
                        "collapsed": self.collapsed.get("dof").copied().unwrap_or(false),
                        "rows": dof_rows
                    }));
                }
            }
            if target["first"]["type"] == "text" {
                let source = model.layer_node(&layer).map_err(|e| e.to_string())?;
                let animators_value = source.get("d").map(|d| member(d, "animators"));
                let layer_record = model.layer(&layer).map_err(|e| e.to_string())?;
                // Gather variable font axes (if the layer's font is variable).
                let font_family = source
                    .get("d")
                    .and_then(|d| d.get("font"))
                    .and_then(node_string)
                    .unwrap_or_default()
                    .to_owned();
                let font_facts = self.font_facts(model, &font_family);
                let font_axes = model
                    .font_axes(&layer, &font_facts, time)
                    .unwrap_or_default();
                // Gather effects on this layer and their animatable controls.
                let layer_fx = layer_record
                    .get("fx")
                    .and_then(pm_model::Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
                for fx in &layer_fx {
                    let name = model.effect_display_name(fx);
                    *name_counts.entry(name).or_default() += 1;
                }
                let mut name_seen: BTreeMap<String, usize> = BTreeMap::new();
                struct FxControlMeta {
                    fx_id: String,
                    fx_name: String,
                    param_key: String,
                    param_label: String,
                    kind: String,
                    unit: String,
                    step: f64,
                    precision: usize,
                    min: Option<f64>,
                    max: Option<f64>,
                }
                let mut fx_groups: Vec<(String, Vec<FxControlMeta>)> = Vec::new();
                let mut fx_lookup: BTreeMap<(String, String), FxControlMeta> = BTreeMap::new();
                for fx in &layer_fx {
                    let Some(fx_id) = fx.get("id").and_then(pm_model::Value::as_str) else {
                        continue;
                    };
                    let fx_type = fx
                        .get("type")
                        .and_then(pm_model::Value::as_str)
                        .unwrap_or("");
                    let base_name = model.effect_display_name(fx);
                    let display_name = if name_counts.get(&base_name).copied().unwrap_or(0) > 1 {
                        let n = name_seen.entry(base_name.clone()).or_default();
                        *n += 1;
                        format!("{base_name} {n}")
                    } else {
                        base_name
                    };
                    let params: Vec<pm_panel_inspector::ParamDefinition> =
                        match model.effect_parameters(&layer, fx_id) {
                            Ok(list) => list.into_iter().map(|(_, p)| p).collect(),
                            Err(pm_panel_inspector::InspectorError::MissingDefinition(_)) => fx
                                .get("p")
                                .and_then(pm_model::Value::as_object)
                                .map(|m| {
                                    m.iter()
                                        .filter_map(|(k, v)| {
                                            let inner = v.get("v").unwrap_or(v);
                                            let kind = match inner {
                                                pm_model::Value::Number(_) => "number",
                                                pm_model::Value::Bool(_) => "toggle",
                                                pm_model::Value::String(s)
                                                    if s.as_bytes().starts_with(b"#") =>
                                                {
                                                    "color"
                                                }
                                                _ => return None,
                                            };
                                            Some(pm_panel_inspector::ParamDefinition {
                                                key: k.to_string_lossy(),
                                                kind: kind.into(),
                                                default: inner.clone(),
                                                min: None,
                                                max: None,
                                                reference: false,
                                            })
                                        })
                                        .collect()
                                })
                                .unwrap_or_default(),
                            Err(_) => Vec::new(),
                        };
                    let mut group_items = Vec::new();
                    for param in params {
                        if param.reference
                            || !matches!(param.kind.as_str(), "number" | "color" | "toggle")
                        {
                            continue;
                        }
                        let pres = model.saved_parameter_presentation(fx, &param.key).or_else(|| {
                            self.effect_params
                                .get(&(fx_type.to_owned(), param.key.clone()))
                                .cloned()
                        });
                        if pres
                            .as_ref()
                            .is_some_and(|p| matches!(p.control.as_str(), "text" | "opaque"))
                        {
                            continue;
                        }
                        let param_label = pres
                            .as_ref()
                            .map(|p| p.label.clone())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| pm_surface::humanize(&param.key));
                        let unit = pres
                            .as_ref()
                            .and_then(|p| p.unit.clone())
                            .unwrap_or_default();
                        let step = pres
                            .as_ref()
                            .and_then(|p| p.step)
                            .filter(|s| s.is_finite() && *s > 0.)
                            .unwrap_or(1.0);
                        let precision = pres.as_ref().and_then(|p| p.precision).unwrap_or(2);
                        let meta = FxControlMeta {
                            fx_id: fx_id.to_owned(),
                            fx_name: display_name.clone(),
                            param_key: param.key.clone(),
                            param_label,
                            kind: param.kind.clone(),
                            unit,
                            step,
                            precision,
                            min: param.min,
                            max: param.max,
                        };
                        fx_lookup.insert(
                            (fx_id.to_owned(), param.key.clone()),
                            FxControlMeta {
                                fx_id: meta.fx_id.clone(),
                                fx_name: meta.fx_name.clone(),
                                param_key: meta.param_key.clone(),
                                param_label: meta.param_label.clone(),
                                kind: meta.kind.clone(),
                                unit: meta.unit.clone(),
                                step: meta.step,
                                precision: meta.precision,
                                min: meta.min,
                                max: meta.max,
                            },
                        );
                        group_items.push(meta);
                    }
                    if !group_items.is_empty() {
                        fx_groups.push((display_name, group_items));
                    }
                }

                let mut animators = vec![];
                for animator in animators_value
                    .as_ref()
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(id) = animator["id"].as_str() else {
                        continue;
                    };
                    let mut rows = vec![];
                    for (field, label, default, choices) in [
                        (
                            "unit",
                            "Based on",
                            "characters",
                            vec!["characters", "words", "lines"],
                        ),
                        (
                            "order",
                            "Order",
                            "forward",
                            vec!["forward", "reverse", "center", "edges", "random"],
                        ),
                        (
                            "shape",
                            "Shape",
                            "square",
                            vec!["square", "rampUp", "rampDown", "triangle", "round"],
                        ),
                        (
                            "easing",
                            "Ease",
                            "cubicOut",
                            vec![
                                "expoOut",
                                "cubicOut",
                                "cubicInOut",
                                "cubicIn",
                                "backOut",
                                "spring",
                                "power",
                                "linear",
                                "customBezier",
                                "customSpring",
                            ],
                        ),
                        ("timing", "Timing", "auto", vec!["auto", "appear"]),
                    ] {
                        let mode = animator["mode"].as_str().unwrap_or("range");
                        if (field == "shape" && mode != "range")
                            || (matches!(field, "easing" | "timing") && mode != "stagger")
                        {
                            continue;
                        }
                        let path = format!("animator.{id}.{field}");
                        let lease = self.control_lease(&path);
                        let value = animator[field]
                            .as_str()
                            .or_else(|| animator["p"][field]["v"].as_str())
                            .unwrap_or(default);
                        let options = choices
                            .into_iter()
                            .map(|v| {
                                let label = match v {
                                    "characters" => "Characters",
                                    "words" => "Words",
                                    "lines" => "Lines",
                                    "forward" => "First to last",
                                    "reverse" => "Last to first",
                                    "center" => "Center out",
                                    "edges" => "Edges in",
                                    "random" => "Random",
                                    "square" => "Square",
                                    "rampUp" => "Ramp up",
                                    "rampDown" => "Ramp down",
                                    "triangle" => "Triangle",
                                    "round" => "Round",
                                    "expoOut" => "Expo out",
                                    "cubicOut" => "Ease out",
                                    "cubicInOut" => "Ease in-out",
                                    "cubicIn" => "Ease in",
                                    "backOut" => "Back out",
                                    "spring" => "Spring",
                                    "customBezier" => "Custom Bézier",
                                    "customSpring" => "Custom Spring",
                                    "auto" => "Automatic",
                                    "appear" => "Keyframe Appear",
                                    "power" => "Power",
                                    "linear" => "Linear",
                                    _ => v,
                                };
                                json!({"v":v,"label":label})
                            })
                            .collect::<Vec<_>>();
                        rows.push(json!({"id":path,"label":label,"locked":!model.editable(&layer),"control":{"kind":"choice","binding":lease,"value":value,"options":options}}));
                    }
                    // Selector timing/range channels (non-removable).
                    use pm_eval::text_anim::{APPEAR, stagger_control, stagger_controls};
                    let stagger = animator["mode"] == "stagger";
                    let manual = stagger && animator["timing"] == "appear";
                    let easing = animator["easing"].as_str().unwrap_or_default();
                    let custom = stagger_controls(if stagger { easing } else { "" });
                    let selectors = [
                        ("amount", "Amount", "%"),
                        (APPEAR.key, APPEAR.label, "%"),
                        ("delay", "Start", "s"),
                        ("duration", "Duration", "s"),
                        ("stagger", "Stagger", "s"),
                        ("start", "Range start", "%"),
                        ("end", "Range end", "%"),
                        ("offset", "Range offset", "%"),
                        ("smoothness", "Softness", "%"),
                        ("speed", "Speed", ""),
                        ("spread", "Spread", ""),
                    ];
                    for (key, label, unit) in custom.iter().map(|c| (c.key, c.label, "")).chain(selectors) {
                        if (key == "appear" && !manual) || (key == "delay" && manual)
                            || animator["p"].get(key).is_none()
                        {
                            continue;
                        }
                        let path = format!("ta.{id}.{key}");
                        let binding = Binding::Property(PropertyId::new(&layer, &path));
                        let state = model
                            .binding_state(&binding, time)
                            .map_err(|e| e.to_string())?;
                        let lease = self.lease(model, &path, binding.clone())?;
                        let animation = if state.key_at_playhead {
                            "key-at-playhead"
                        } else if state.animated {
                            "animated"
                        } else {
                            "static"
                        };
                        let step = if matches!(key, "delay" | "duration" | "stagger") { 0.01 } else { 1.0 };
                        let mut axis = json!({"binding":lease,"value":super::data::wire(&state.value),"unit":unit,"step":step,"precision":2});
                        if let Some(spec) = stagger_control(key) {
                            axis["step"] = json!(spec.step);
                            axis["min"] = json!(spec.min);
                            axis["max"] = json!(spec.max);
                        }
                        let control = json!({"kind":"number","axes":[axis]});
                        let mut row = json!({"id":path,"label":label,"locked":!model.editable(&layer),"animation":animation,"control":control});
                        if let Some(expression) = self.expression(
                            model,
                            &path,
                            vec![binding],
                            state.expression.clone(),
                            time,
                        )? {
                            row["expression"] = expression;
                        }
                        rows.push(row);
                    }
                    // Built-in animated text properties (removable).
                    for spec in pm_panel_inspector::text_animators::ANIMATOR_PROPERTIES {
                        let key = spec.key;
                        if animator["p"].get(key).is_none() {
                            continue;
                        }
                        let path = format!("ta.{id}.{key}");
                        let binding = Binding::Property(PropertyId::new(&layer, &path));
                        let state = model
                            .binding_state(&binding, time)
                            .map_err(|e| e.to_string())?;
                        let lease = self.lease(model, &path, binding.clone())?;
                        let animation = if state.key_at_playhead {
                            "key-at-playhead"
                        } else if state.animated {
                            "animated"
                        } else {
                            "static"
                        };
                        let wire_val = super::data::wire(&state.value);
                        let control = match spec.kind {
                            pm_panel_inspector::text_animators::AnimatorPropertyKind::Color => {
                                let hex =
                                    self.lease(model, &format!("{path}#hex"), binding.clone())?;
                                json!({"kind":"colour","binding":lease,"value":wire_val,"hexBinding":hex,"hex":wire_val})
                            }
                            pm_panel_inspector::text_animators::AnimatorPropertyKind::Number(_) => {
                                let mut axis = json!({"binding":lease,"value":wire_val,"unit":spec.unit,"step":spec.step,"precision":2});
                                if let Some(min) = spec.min {
                                    axis["min"] = json!(min);
                                }
                                if let Some(max) = spec.max {
                                    axis["max"] = json!(max);
                                }
                                json!({"kind":"number","axes":[axis]})
                            }
                        };
                        let mut row = json!({"id":path,"label":spec.label,"locked":!model.editable(&layer),"removable":true,"animation":animation,"control":control});
                        if let Some(expression) = self.expression(
                            model,
                            &path,
                            vec![binding],
                            state.expression.clone(),
                            time,
                        )? {
                            row["expression"] = expression;
                        }
                        rows.push(row);
                    }
                    // Additional dynamic channels on `animator.p`: variable font axes & effect controls.
                    if let Some(p_map) = animator["p"].as_object() {
                        for key in p_map.keys() {
                            if pm_panel_inspector::text_animators::is_selector_channel(key)
                                || pm_panel_inspector::text_animators::animator_property_spec(key)
                                    .is_some()
                            {
                                continue;
                            }
                            if let Some(tag) = key.strip_prefix("fontAxis.") {
                                let path = format!("ta.{id}.{key}");
                                let binding = Binding::Property(PropertyId::new(&layer, &path));
                                let state = model
                                    .binding_state(&binding, time)
                                    .map_err(|e| e.to_string())?;
                                let lease = self.lease(model, &path, binding.clone())?;
                                let animation = if state.key_at_playhead {
                                    "key-at-playhead"
                                } else if state.animated {
                                    "animated"
                                } else {
                                    "static"
                                };
                                let mut axis = json!({"binding":lease,"value":super::data::wire(&state.value),"step":1.0,"precision":2});
                                if let Some(found) = font_axes.iter().find(|a| a.axis.tag == tag) {
                                    if let Some(min) = found.axis.min {
                                        axis["min"] = json!(min);
                                    }
                                    if let Some(max) = found.axis.max {
                                        axis["max"] = json!(max);
                                    }
                                }
                                let mut row = json!({"id":path,"label":axis_label(tag),"locked":!model.editable(&layer),"removable":true,"animation":animation,"control":{"kind":"number","axes":[axis]}});
                                if let Some(expression) = self.expression(
                                    model,
                                    &path,
                                    vec![binding],
                                    state.expression.clone(),
                                    time,
                                )? {
                                    row["expression"] = expression;
                                }
                                rows.push(row);
                            } else if let Some((fx_id, param_key)) =
                                pm_eval::text_anim::parse_effect_channel(key)
                            {
                                let path = format!("ta.{id}.{key}");
                                let binding = Binding::Property(PropertyId::new(&layer, &path));
                                let state = model
                                    .binding_state(&binding, time)
                                    .map_err(|e| e.to_string())?;
                                let lease = self.lease(model, &path, binding.clone())?;
                                let animation = if state.key_at_playhead {
                                    "key-at-playhead"
                                } else if state.animated {
                                    "animated"
                                } else {
                                    "static"
                                };
                                let wire_val = super::data::wire(&state.value);
                                let meta = fx_lookup.get(&(fx_id.to_owned(), param_key.to_owned()));
                                let label = match meta {
                                    Some(m) => format!("{} · {}", m.fx_name, m.param_label),
                                    None => format!(
                                        "{fx_id} · {}",
                                        pm_surface::humanize(param_key)
                                    ),
                                };
                                let kind = meta.map(|m| m.kind.as_str()).unwrap_or_else(|| {
                                    if wire_val.is_boolean() {
                                        "toggle"
                                    } else if wire_val.is_string() {
                                        "color"
                                    } else {
                                        "number"
                                    }
                                });
                                let control = match kind {
                                    "color" => {
                                        let hex = self.lease(
                                            model,
                                            &format!("{path}#hex"),
                                            binding.clone(),
                                        )?;
                                        json!({"kind":"colour","binding":lease,"value":wire_val,"hexBinding":hex,"hex":wire_val})
                                    }
                                    "toggle" => {
                                        json!({"kind":"toggle","binding":lease,"value":wire_val})
                                    }
                                    _ => {
                                        let mut axis = json!({
                                            "binding": lease,
                                            "value": wire_val,
                                            "unit": meta.map_or("", |m| m.unit.as_str()),
                                            "step": meta.map_or(1.0, |m| m.step),
                                            "precision": meta.map_or(2, |m| m.precision),
                                        });
                                        if let Some(min) = meta.and_then(|m| m.min) {
                                            axis["min"] = json!(min);
                                        }
                                        if let Some(max) = meta.and_then(|m| m.max) {
                                            axis["max"] = json!(max);
                                        }
                                        json!({"kind":"number","axes":[axis]})
                                    }
                                };
                                let mut row = json!({"id":path,"label":label,"locked":!model.editable(&layer),"removable":true,"animation":animation,"control":control});
                                if let Some(expression) = self.expression(
                                    model,
                                    &path,
                                    vec![binding],
                                    state.expression.clone(),
                                    time,
                                )? {
                                    row["expression"] = expression;
                                }
                                rows.push(row);
                            }
                        }
                    }

                    // Build the Add menu (properties, font axes, and effect controls).
                    let mut add_items = vec![json!({"label":"Properties","header":true})];
                    for spec in pm_panel_inspector::text_animators::ANIMATOR_PROPERTIES {
                        let present = animator["p"].get(spec.key).is_some();
                        add_items.push(json!({
                            "id": format!("prop:{}", spec.key),
                            "label": spec.label,
                            "checked": present,
                            "disabled": present,
                        }));
                    }
                    if !font_axes.is_empty() {
                        let axis_children: Vec<Value> = font_axes
                            .iter()
                            .map(|axis| {
                                let key = format!("fontAxis.{}", axis.axis.tag);
                                let present = animator["p"].get(&key).is_some();
                                json!({
                                    "id": format!("prop:{key}"),
                                    "label": axis_label(&axis.axis.tag),
                                    "checked": present,
                                    "disabled": present,
                                })
                            })
                            .collect();
                        add_items.push(json!({"label":"Font Axes","children":axis_children}));
                    }
                    add_items.push(Value::Null);
                    add_items.push(json!({"label":"Effect Controls","header":true}));
                    if fx_groups.is_empty() {
                        add_items.push(json!({
                            "id": Value::Null,
                            "label": "No Effects on Layer",
                            "disabled": true,
                        }));
                    } else {
                        for (fx_name, controls) in &fx_groups {
                            let children: Vec<Value> = controls
                                .iter()
                                .map(|ctrl| {
                                    let channel_key = format!("fx.{}.{}", ctrl.fx_id, ctrl.param_key);
                                    let present = animator["p"].get(&channel_key).is_some();
                                    json!({
                                        "id": format!("fx:{}:{}", ctrl.fx_id, ctrl.param_key),
                                        "label": ctrl.param_label,
                                        "checked": present,
                                        "disabled": present,
                                    })
                                })
                                .collect();
                            add_items.push(json!({"label":fx_name,"children":children}));
                        }
                    }
                    animators.push(json!({"id":id,"name":animator["name"],"rows":rows,"addItems":add_items}));
                }
                let presets = pm_panel_inspector::text_animators::preset_menu()
                    .into_iter()
                    .map(|(id, label)| json!({"id":id,"label":label,"disabled":id.is_none()}))
                    .collect::<Vec<_>>();
                sections.push(json!({"id":"animators","title":"Text Animators","collapsed":self.collapsed.get("animators").copied().unwrap_or(false),"rows":[],"action":"animator","animators":animators,"presets":presets}));
            }
            let kind = target["first"]["type"].as_str().unwrap_or("").to_owned();
            if !matches!(kind.as_str(), "audio" | "camera") && studio.is_none() {
                let masks = self.masks(model, &layer, time)?;
                if target["first"]["acceptsEffects"].as_bool() == Some(true) {
                    sections.push(json!({"id":"effects","title":"Effects","collapsed":self.collapsed.get("effects").copied().unwrap_or(false),"rows":[]}));
                }
                if vector_shape {
                    sections.extend(self.transition_sections(model, &layer, time)?);
                }
                sections.push(json!({"id":"masks","title":"Masks","collapsed":self.collapsed.get("masks").copied().unwrap_or(false),"rows":[],"action":"mask","masks":masks}));
            }
            // A layer that sounds: its audio chain, as the Mixer's inserts.
            if model.selected_layers().len() == 1
                && matches!(kind.as_str(), "audio" | "video" | "precomp")
                && studio.is_none()
            {
                let effects = self.audio_effects(model, &layer, time)?;
                let bypassed = !effects.is_empty() && effects.iter().all(|e| e["on"] == false);
                sections.push(json!({"id":"audio","title":"Audio Effects","collapsed":self.collapsed.get("audio").copied().unwrap_or(false),"rows":[],
                    "audioEffects":effects,"audioMenu":audio_menu(),"audioBypassed":bypassed}));
            }
            if !layer_rows.is_empty() {
                let mut section = json!({"id":"layer","title":"Layer","collapsed":self.collapsed.get("layer").copied().unwrap_or(false),"rows":layer_rows});
                if target["first"]["type"] == "precomp" {
                    section["action"] = json!("release-precomp");
                }
                sections.push(section);
            }
            if let Some(animators) = animators {
                let at = sections
                    .iter()
                    .position(|section| section["id"] == "transform")
                    .map_or(sections.len(), |i| i + 1);
                sections.insert(at, animators);
            }
        } else {
            let mut rows = vec![];
            for (id, label, unit, step) in [
                ("width", "Width", "px", 2.),
                ("height", "Height", "px", 2.),
                ("duration", "Duration", "s", 0.5),
                ("fps", "Frame Rate", "fps", 1.),
            ] {
                let binding = Binding::Composition(id.into());
                let state = model
                    .binding_state(&binding, time)
                    .map_err(|e| e.to_string())?;
                if let Some(value) = state.value.as_f64() {
                    rows.push(json!({"id":id,"label":label,"control":{"kind":"number","axes":[{"binding":self.lease(model,id,binding)?,"value":value,"unit":unit,"step":step}]}}));
                }
            }
            let bg_binding = Binding::Composition("bg".into());
            if let Ok(state) = model.binding_state(&bg_binding, time) {
                // No `bg` renders black (the engine's `normalize_fill`).
                let value = match super::data::wire(&state.value) {
                    Value::Null => json!("#000000"),
                    value => value,
                };
                if value.is_string() {
                    let lease = self.lease(model, "bg", bg_binding.clone())?;
                    let hex = self.lease(model, "bg#hex", bg_binding)?;
                    rows.push(json!({
                        "id": "bg",
                        "label": "Background",
                        "control": {
                            "kind": "colour",
                            "binding": lease,
                            "value": value,
                            "mixed": false,
                            "hexBinding": hex,
                            "hex": value
                        }
                    }));
                }
            }
            sections.push(
                json!({"id":"composition","title":"Composition","collapsed":self.collapsed.get("composition").copied().unwrap_or(false),"rows":rows}),
            );
            if let Some(section) = self.scene_section(model)? {
                sections.push(section);
            }
        }
        self.smart_groups(model, time, &mut target, &mut sections)?;
        self.settings_availability(model, &mut sections);
        self.labels = sections
            .iter()
            .flat_map(|section| {
                let masks = section["masks"].as_array().into_iter().flatten();
                let animators = section["animators"].as_array().into_iter().flatten();
                let vector_animators = section["vectorAnimators"].as_array().into_iter().flatten();
                let vector_disclosure = section["vectorDisclosure"]["rows"].as_array().into_iter().flatten();
                section["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .chain(masks.flat_map(|m| m["rows"].as_array().into_iter().flatten()))
                    .chain(animators.flat_map(|a| a["rows"].as_array().into_iter().flatten()))
                    .chain(vector_animators.flat_map(|a| a["rows"].as_array().into_iter().flatten()))
                    .chain(vector_disclosure)
            })
            .filter_map(|row| {
                Some((
                    row["id"].as_str()?.to_owned(),
                    row["label"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let mut snapshot = json!({"target":target,"sections":sections,"playing":playing,"time":time});
        // The parts the panel cuts out of a section fold on their own.
        let folds: serde_json::Map<String, Value> = self.collapsed.iter()
            .filter_map(|(id, folded)| Some((id.strip_prefix("part:")?.to_owned(), json!(folded))))
            .collect();
        if !folds.is_empty() {
            snapshot["folds"] = folds.into();
        }
        if let Some(items) = self.vector_picker.take() {
            snapshot["vectorPicker"] = json!(items);
        }
        Ok(snapshot)
    }
    /// Position, rotation and scale with depth, in scene units and degrees.
    /// Lights and cameras move without scale. Cameras are rotation-only (no
    /// Point of Interest).
    fn transform_3d(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        role: pm_panel_studio3d::properties::Role,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        use pm_panel_studio3d::properties::Role;
        let mut rows = vec![];
        let camera = if role == Role::Camera {
            Some(studio_record(
                model.layer_node(layer).map_err(|e| e.to_string())?,
            ))
        } else {
            None
        };
        let mut groups: Vec<(&str, &str, Vec<(&str, &str)>, &str, f64)> = vec![(
            "position",
            "Position",
            vec![
                ("position.x", "X"),
                ("position.y", "Y"),
                ("position.z", "Z"),
            ],
            "",
            0.1,
        )];
        groups.push((
            "rotation3d",
            "Rotation",
            vec![("rotation.x", "X"), ("rotation.y", "Y"), ("rotation", "Z")],
            "°",
            1.,
        ));
        // A light aims at its target (the renderer ignores its rotation): the
        // target sits under its position, and is what the ◆ in the viewer drags.
        if role == Role::Light {
            groups.push((
                "target",
                "Target",
                vec![
                    ("light.targetX", "X"),
                    ("light.targetY", "Y"),
                    ("light.targetZ", "Z"),
                ],
                "",
                0.1,
            ));
        }
        if role == Role::Object {
            groups.push((
                "scale",
                "Scale %",
                vec![("scale.x", "X"), ("scale.y", "Y"), ("scale.z", "Z")],
                // Three axes leave no room for a unit; the label carries it.
                "",
                1.,
            ));
        }
        for (id, label, paths, unit, step) in groups {
            let mut axes = vec![];
            let mut all_keyed = true;
            let mut any_animated = false;
            let mut active_paths = vec![];
            let (mut bound, mut expression) = (vec![], None);
            for (path, axis) in paths {
                let binding = Binding::Property(PropertyId::new(layer, path));
                let state = match model.binding_state(&binding, time) {
                    Ok(state) => state,
                    Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                let Some(value) = state.value.as_f64() else {
                    continue;
                };
                let a = if state.key_at_playhead {
                    "key-at-playhead"
                } else if state.animated {
                    "animated"
                } else {
                    "static"
                };
                if !state.key_at_playhead {
                    all_keyed = false;
                }
                if state.key_at_playhead || state.animated {
                    any_animated = true;
                }
                active_paths.push(path.to_owned());
                if role == Role::Camera {
                    bound.push(binding.clone());
                    expression = expression.or(state.expression);
                }
                // Keep fractional percentages visible when comparing linked
                // axes. The field handles precision, as it does for cameras.
                let shown = if role == Role::Camera || id == "scale" {
                    value
                } else if value.abs() >= 10. {
                    value.round()
                } else {
                    (value * 10.).round() / 10.
                };
                axes.push(json!({"binding":self.lease(model,path,binding)?,"value":shown,"unit":unit,"step":step,"precision":2,"mixed":state.mixed,"animation":a,"axis":axis}));
            }
            let animation = if !axes.is_empty() && all_keyed {
                "key-at-playhead"
            } else if any_animated {
                "animated"
            } else {
                "static"
            };
            // A light's rotation does nothing it can show: only kept in view
            // while a value or keyframe is there to clear.
            if role == Role::Light
                && id == "rotation3d"
                && animation == "static"
                && axes.iter().all(|a| a["value"].as_f64() == Some(0.))
            {
                continue;
            }
            if !axes.is_empty() {
                if active_paths.len() > 1 {
                    self.row_channels.insert(id.into(), active_paths);
                } else {
                    self.row_channels.remove(id);
                }
                let mut row = json!({"id":id,"label":label,"locked":!model.editable(layer),"animation":animation,"control":{"kind":"number","axes":axes}});
                if id == "scale" {
                    let layer_node = model.layer_node(layer).map_err(|e| e.to_string())?;
                    row["linked"] = json!(pm_kernel::model::scale_linked(layer_node));
                }
                if let Some(record) = &camera {
                    if id == "position" {
                        row["separateDimensions"] =
                            json!(record["separateDimensions"].as_bool().unwrap_or(false));
                    }
                    if let Some(expression) = self.expression(model, id, bound, expression, time)? {
                        row["expression"] = expression;
                    }
                }
                rows.push(row);
            }
        }
        Ok(rows)
    }
    /// The composition's sky control when it contains a Studio scene.
    fn scene_section(&mut self, model: &mut Inspector) -> Result<Option<Value>, String> {
        use pm_panel_studio3d::properties::SKIES;
        let snapshot = &model.published().snapshot;
        let Some(comp) = snapshot
            .root()
            .and_then(|root| pm_kernel::model::comp_node(root, snapshot.open_comp().as_deref()))
        else {
            return Ok(None);
        };
        let mut has_studio = false;
        let mut world = None;
        for layer in pm_kernel::model::layers_of(comp) {
            has_studio |= pm_eval::address::layer3d_role(layer).is_some();
            if world.is_none() {
                world = layer
                    .get("d")
                    .and_then(|d| d.get("data"))
                    .and_then(|data| data.get("object"))
                    .and_then(|object| object.get("world"))
                    .filter(|world| matches!(world.kind(), NodeKind::Object(_)));
            }
            if has_studio && world.is_some() {
                break;
            }
        }
        if !has_studio {
            return Ok(None);
        }
        let sky = match world
            .and_then(|world| world.get("mode"))
            .and_then(node_string)
        {
            Some("sky") => world
                .and_then(|world| world.get("preset"))
                .and_then(node_string)
                .unwrap_or("clear-noon"),
            Some(mode) => mode,
            None => "none",
        }
        .to_owned();
        let mut skies: Vec<Value> = vec![json!({"v":"none","label":"None"})];
        skies.extend(
            SKIES
                .iter()
                .map(|(v, label, detail)| json!({"v":v,"label":label,"detail":detail})),
        );
        if sky == "hdri" {
            skies.push(json!({"v":"hdri","label":"HDRI Image","disabled":true}));
        }
        let lease = self.control_lease("3d.scene.sky");
        let sky_row = json!({"id":"3d.scene.sky","label":"Sky","control":{"kind":"choice","binding":lease,"value":sky,"options":skies}});
        Ok(Some(
            json!({"id":"3d.scene","title":"3D Scene","collapsed":self.collapsed.get("3d.scene").copied().unwrap_or(false),"rows":[sky_row]}),
        ))
    }
    /// A 3D control that isn't a channel (a pop-up or checkbox): its lease
    /// names the row, and `write` hands it to the Studio's typed edits.
    fn control_lease(&mut self, id: &str) -> Value {
        let handle = self
            .handles
            .entry(id.into())
            .or_insert_with(|| format!("{}#{id}", self.key))
            .clone();
        json!({"handle":handle,"channels":[id]})
    }
    fn part_transform_rows(
        &mut self,
        model: &mut Inspector,
        part: &Value,
        defaults: &Value,
        layer: &str,
        key: &str,
        time: f64,
    ) -> Vec<Value> {
        let locked = !model.editable(layer);
        let mut rows = Vec::with_capacity(PART_TRANSFORMS.len());
        for &(group, label, fields, unit, step) in PART_TRANSFORMS {
            let mut animated = false;
            let mut at_key = true;
            let mut axes = Vec::with_capacity(fields.len());
            for (index, &field) in fields.iter().enumerate() {
                let id = format!("3d.part.{key}.{field}");
                let channel = &part["p"][field];
                let state = if !channel.is_null() {
                    let binding = Binding::Property(PropertyId::new(
                        layer,
                        format!("pt.{key}.{field}"),
                    ));
                    model.binding_state(&binding, time).ok()
                } else {
                    None
                };
                animated |= state.as_ref().is_some_and(|s| s.animated);
                at_key &= state.as_ref().is_some_and(|s| s.key_at_playhead);
                let value = state
                    .and_then(|s| s.value.as_f64())
                    .or_else(|| channel["v"].as_f64())
                    .unwrap_or_else(|| defaults[field]["v"].as_f64().unwrap_or(0.));
                let (step, precision) = if group == "position" {
                    let scale = Binding::Property(PropertyId::new(layer, format!("scale.{field}")));
                    let percent = model.binding_state(&scale, time).ok()
                        .and_then(|state| state.value.as_f64()).unwrap_or(100.);
                    part_position_step(step, percent)
                } else {
                    (step, 2)
                };
                let mut axis = json!({
                    "binding":self.control_lease(&id), "value":value, "unit":unit,
                    "step":step, "precision":precision,
                });
                if fields.len() > 1 {
                    axis["axis"] = json!(["X", "Y", "Z"][index]);
                } else {
                    axis["min"] = json!(0);
                    axis["max"] = json!(10000);
                }
                axes.push(axis);
            }
            let animation = if at_key {
                "key-at-playhead"
            } else if animated {
                "animated"
            } else {
                "static"
            };
            rows.push(json!({
                "id":format!("3d.part.{key}.{group}"), "label":label,
                "locked":locked, "animation":animation, "control":{"kind":"number","axes":axes},
            }));
        }
        rows
    }

    /// A model's parts: its file's, then any the project names that the file
    /// does not have.
    fn listed_parts(&mut self, asset: &str, object: &Value) -> Vec<pm_scene3d::geometry::ModelPart> {
        if !self.model_parts.contains_key(asset) {
            let parts = self.originals.get(asset).and_then(|path| {
                let name = path.file_name()?.to_str()?;
                let bytes = std::fs::read(path).ok()?;
                let source = pm_scene3d::import::load(name, &bytes).ok()?;
                self.part_layouts.insert(asset.to_owned(),
                    crate::part_organizer::Presentation::new(self.part_profile.as_deref(), &bytes));
                Some(pm_scene3d::geometry::model_parts(&source))
            });
            if let Some(parts) = parts {
                self.model_parts.insert(asset.to_owned(), parts);
            }
        }
        let mut parts = self.model_parts.get(asset).cloned().unwrap_or_default();
        if let Some(saved) = object["parts"].as_object() {
            for (key, part) in saved {
                if !parts.iter().any(|entry| &entry.key == key) {
                    let raw = part["name"].as_str().unwrap_or("Part").to_owned();
                    parts.push(pm_scene3d::geometry::ModelPart {
                        key: key.clone(),
                        name: raw.clone(),
                        raw_name: raw,
                        parent: None,
                        depth: 0,
                        material: None,
                        material_name: None,
                        swatch: None,
                    });
                }
            }
        }
        // Names and groups are given to the whole model at once.
        self.part_layouts.entry(asset.into()).or_default().refresh(&parts);
        parts
    }

    /// Those parts as rows of a panel.
    fn part_items(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        asset: &str,
        object: &Value,
        parts: &[pm_scene3d::geometry::ModelPart],
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let layout = self.part_layouts.entry(asset.into()).or_default();
        let saved = &object["parts"];
        let defaults =
            pm_scene3d::schema::properties("part", None).map_err(|error| error.to_string())?;
        let mut children = BTreeMap::new();
        for parent in parts.iter().filter_map(|part| part.parent.as_deref()) {
            *children.entry(parent).or_insert(0) += 1;
        }
        let items: Vec<Value> = parts
            .iter()
            .map(|part| {
                let presentation = layout.labels.get(&part.key);
                let channel = &saved[&part.key]["p"]["visible"];
                let visibility = if channel["kf"]
                    .as_array()
                    .is_some_and(|keys| !keys.is_empty())
                    || channel["expr"]
                        .as_str()
                        .is_some_and(|expr| !expr.is_empty())
                {
                    let binding = Binding::Property(PropertyId::new(
                        layer,
                        format!("pt.{}.visible", part.key),
                    ));
                    model
                        .binding_state(&binding, time)
                        .ok()
                        .and_then(|state| state.value.as_bool())
                } else {
                    None
                };
                json!({
                    "v":part.key, "label":part.name, "parent":part.parent, "depth":part.depth,
                    "alias":presentation.map(|(_,label)|label), "group":presentation.map(|(group,_)|group),
                    "raw":part.raw_name, "material":part.material_name, "swatch":part.swatch,
                    "children":children.get(part.key.as_str()).copied().unwrap_or(0),
                    "visible":visibility.or_else(|| channel["v"].as_bool()).unwrap_or(true),
                    "edited":pm_scene3d::part_material::edited(&saved[&part.key], &defaults),
                })
            })
            .collect();
        Ok(items)
    }

    /// The selected part: its transform and source material slot.
    fn part_sections(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        record: &Value,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let object = &record["d"]["data"]["object"];
        let Some(asset) = object["source"]["assetId"].as_str() else {
            return Ok(vec![]);
        };
        let active = pm_panel_studio3d::properties::active_part(&model.published().selection)
            .and_then(|(selected, key)| (selected == layer).then(|| key.to_owned()));
        let parts = self.listed_parts(asset, object);
        if parts.is_empty() {
            return Ok(vec![]);
        }
        let selected = active
            .as_deref()
            .and_then(|key| parts.iter().find(|part| part.key == key));
        self.part_asset = Some(asset.into());
        let saved = &object["parts"];
        let defaults =
            pm_scene3d::schema::properties("part", None).map_err(|error| error.to_string())?;
        // The tree is the Outliner's: Properties has the selected part alone.
        let one: Vec<_> = selected.into_iter().cloned().collect();
        let items = self.part_items(model, layer, asset, object, &one, time)?;
        self.part_names.extend(parts.iter().map(|part| (part.key.clone(), part.name.clone())));
        let layout = self.part_layouts.entry(asset.into()).or_default();
        let (editable, can_undo) = (layout.editable(), layout.can_undo());
        let Some(shown) = selected else {
            return Ok(vec![]);
        };
        let rows = self.part_transform_rows(model, &saved[&shown.key], &defaults, layer, &shown.key, time);
        let mut sections = vec![json!({
            "id":"3d.part", "title":"Part", "collapsed":self.collapsed.get("3d.part").copied().unwrap_or(false),
            "parts":{
                "layer":layer, "active":selected.map(|p| &p.key), "activeName":selected.map(|p| &p.name),
                "activeEdited":selected.is_some_and(|p| pm_scene3d::part_material::edited(&saved[&p.key], &defaults)),
                "editableLabels":editable, "canUndoLabels":can_undo,
                "items":items,
            },
            "rows":rows,
        })];
        let Some(index) = selected
            .and_then(|part| part.material)
            .map(|slot| slot as u64)
        else {
            return Ok(sections);
        };
        if !self.slots.contains_key(asset) {
            let slots = self
                .originals
                .get(asset)
                .and_then(|path| {
                    Some((
                        path.file_name()?.to_string_lossy().into_owned(),
                        std::fs::read(path).ok()?,
                    ))
                })
                .map(|(name, bytes)| {
                    pm_scene3d::import::material_slot_values_from_file(&name, &bytes)
                })
                .unwrap_or_default();
            if self.originals.contains_key(asset) {
                self.slots.insert(asset.to_owned(), slots);
            }
        }
        let slots = self.slots.get(asset).cloned().unwrap_or_default();
        let locked = !model.editable(layer);
        let live = pm_panel_studio3d::extrude::sources(model.published(), layer)
            .map_err(|e| e.to_string())?;
        for slot in slots
            .into_iter()
            .filter(|slot| slot["index"].as_u64() == Some(index))
        {
            let title = "Part Material";
            let stored = &object["sourceMaterialProperties"][index.to_string()];
            let mut rows = vec![];
            for &(key, label, range, unit) in PART_MATERIAL_FIELDS {
                let path = format!("mi.{index}.{key}");
                let control_id = format!("3d.part.{index}.{key}");
                let keep_control = self.handles.contains_key(&control_id);
                if stored.get(key).is_some() {
                    let binding = Binding::Property(PropertyId::new(layer, &path));
                    if let Ok(state) = model.binding_state(&binding, time) {
                        let value = super::data::wire(&state.value);
                        // Once a row was issued under its 3d.part.* control lease, keep the
                        // same row id and binding handle after the first edit creates the
                        // stored mi.* channel so an open Color Picker or live scrub is never
                        // torn down and rolled back mid-gesture.
                        let (row_id, lease) = if keep_control {
                            (control_id.clone(), self.control_lease(&control_id))
                        } else {
                            (path.clone(), self.lease(model, &path, binding)?)
                        };
                        let control = match (range, &value) {
                            (_, Value::String(_)) => {
                                json!({"kind":"colour","binding":lease,"value":value})
                            }
                            (Some((min, max, step)), Value::Number(_)) => {
                                json!({"kind":"number","axes":[{"binding":lease,"value":value,"unit":unit,"step":step,"precision":2,"min":min,"max":max}]})
                            }
                            _ => continue,
                        };
                        let animation = if state.key_at_playhead {
                            "key-at-playhead"
                        } else if state.animated {
                            "animated"
                        } else {
                            "static"
                        };
                        rows.push(json!({"id":row_id,"label":label,"locked":locked,"animation":animation,"control":control}));
                        continue;
                    }
                }
                // Not overridden yet: the part's own value; the first edit or
                // keyframe creates the sparse override channel.
                let lease = self.control_lease(&control_id);
                let value = part_material_default(object, Some(&slot), key, range);
                let control = match range {
                    None => json!({"kind":"colour","binding":lease,"value":value}),
                    Some((min, max, step)) => {
                        json!({"kind":"number","axes":[{"binding":lease,"value":value,"unit":unit,"step":step,"precision":2,"min":min,"max":max}]})
                    }
                };
                rows.push(json!({"id":control_id,"label":label,"locked":locked,"animation":"static","control":control}));
            }
            // AE 27: a layer, group or composition as the part's material.
            let mut options = vec![json!({"v":null,"label":"None"})];
            options.extend(live.iter().cloned());
            let value = pm_panel_studio3d::extrude::source_value(
                &object["sourceMaterials"][index.to_string()]["color"],
            );
            let id = format!("3d.part.{index}.map.color");
            let lease = self.control_lease(&id);
            rows.push(json!({"id":id,"label":"Color Map","locked":locked,"animation":null,"control":{"kind":"choice","binding":lease,"value":value,"options":options}}));
            let id = format!("3d.part.{index}");
            let collapsed = self.collapsed.get(&id).copied().unwrap_or(false);
            sections.push(
                json!({"id":id,"title":title,"collapsed":collapsed,"focused":false,"rows":rows}),
            );
        }
        Ok(sections)
    }
    /// Text and shape extrusion: Extrude (on, depth, bevel, detail), then
    /// Front, Bevel, Side and Back, each with its own look. A surface value
    /// that isn't stored yet shows what it starts from and is created on the
    /// first edit; once stored it is an ordinary keyframeable channel.
    fn extrude_sections(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        record: &Value,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        use pm_panel_studio3d::extrude;
        let locked = !model.editable(layer);
        let on = extrude::enabled(record);
        let Some(data) = extrude::data(record) else {
            return Ok(vec![]);
        };
        let row = |id: &str, label: &str, animation: Value, control: Value| json!({"id":id,"label":label,"locked":locked,"animation":animation,"control":control});
        // A stored channel: keyframeable, with its animation state.
        let channel = |this: &mut Self,
                       model: &mut Inspector,
                       path: &str,
                       label: &str,
                       unit: &str,
                       range: Option<(f64, f64, f64)>|
         -> Result<Option<Value>, String> {
            let binding = Binding::Property(PropertyId::new(layer, path));
            let state = match model.binding_state(&binding, time) {
                Ok(state) => state,
                Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => return Ok(None),
                Err(error) => return Err(error.to_string()),
            };
            let value = super::data::wire(&state.value);
            let lease = this.lease(model, path, binding)?;
            let control = match (range, &value) {
                (_, Value::String(_)) => json!({"kind":"colour","binding":lease,"value":value}),
                (Some((min, max, step)), Value::Number(_)) => {
                    json!({"kind":"number","axes":[{"binding":lease,"value":value,"unit":unit,"step":step,"precision":2,"min":min,"max":max}]})
                }
                _ => return Ok(None),
            };
            let animation = if state.key_at_playhead {
                "key-at-playhead"
            } else if state.animated {
                "animated"
            } else {
                "static"
            };
            Ok(Some(row(path, label, json!(animation), control)))
        };
        let mut sections = vec![];
        let mut rows = vec![];
        let lease = self.control_lease("3d.extrude.enabled");
        rows.push(row(
            "3d.extrude.enabled",
            "Extrude",
            Value::Null,
            json!({"kind":"toggle","binding":lease,"value":on}),
        ));
        let bevel = data["p"]["bevelStyle"]["v"]
            .as_str()
            .unwrap_or("none")
            .to_owned();
        if on {
            if let Some(r) = channel(
                self,
                model,
                "geo.depth",
                "Depth",
                "px",
                Some((0., 10000., 1.)),
            )? {
                rows.push(r);
            }
            let lease = self.control_lease("3d.extrude.bevelStyle");
            let options: Vec<Value> = extrude::BEVELS
                .iter()
                .map(|(v, label)| json!({"v":v,"label":label}))
                .collect();
            rows.push(row(
                "3d.extrude.bevelStyle",
                "Bevel",
                Value::Null,
                json!({"kind":"choice","binding":lease,"value":bevel,"options":options}),
            ));
            if bevel != "none" {
                if let Some(r) = channel(
                    self,
                    model,
                    "geo.bevelDepth",
                    "Bevel Size",
                    "px",
                    Some((0., 1000., 0.5)),
                )? {
                    rows.push(r);
                }
                if let Some(r) = channel(
                    self,
                    model,
                    "geo.holeBevelDepth",
                    "Inner Bevel",
                    "%",
                    Some((0., 100., 1.)),
                )? {
                    rows.push(r);
                }
            }
            let lease = self.control_lease("3d.extrude.quality");
            let options: Vec<Value> = extrude::DETAIL
                .iter()
                .map(|(v, label, detail)| json!({"v":v,"label":label,"detail":detail}))
                .collect();
            rows.push(row(
                "3d.extrude.quality",
                "Detail",
                Value::Null,
                json!({"kind":"choice","binding":lease,"value":data["p"]["quality"]["v"],"options":options}),
            ));
        }
        let collapsed = self.collapsed.get("3d.extrude").copied().unwrap_or(false);
        let section =
            json!({"id":"3d.extrude","title":"Extrude","collapsed":collapsed,"rows":rows});
        sections.push(section);
        if !on {
            return Ok(sections);
        }
        let sources = pm_panel_studio3d::extrude::sources(model.published(), layer)
            .map_err(|e| e.to_string())?;
        let surfaces = extrude::SURFACE_LABELS.iter()
            .filter(|(surface, _)| *surface != "bevel" || bevel != "none")
            .map(|(surface, _)| *surface)
            .collect::<Vec<_>>();
        let surface = model.published().selection.channel()
            .and_then(|channel| channel.strip_prefix("studioSurface:"))
            .and_then(|channel| channel.split_once(':'))
            .filter(|(_, owner)| *owner == layer)
            .and_then(|(side, _)| surfaces.iter().copied().find(|surface| *surface == side))
            .unwrap_or("front");
        let options: Vec<_> = surfaces.iter().map(|side| json!({
            "v":side, "label": match *side {
                "bevel" => "Bevel", "side" => "Side", "back" => "Back", _ => "Front",
            },
        })).collect();
        let selector = "3d.extrude.surface";
        let lease = self.control_lease(selector);
        let mut rows = vec![row(selector, "Surface", Value::Null,
            json!({"kind":"choice","binding":lease,"value":surface,"options":options}))];
        // Each surface reads like a model's material: Opacity in percent,
        // and Emission (colour) with its strength, as on 3D models.
        for (key, label, range, unit, precision) in [
            ("color", "Color", None, "", 2),
            ("roughness", "Roughness", Some((0., 1., 0.01)), "", 2),
            ("metallic", "Metalness", Some((0., 1., 0.01)), "", 2),
            ("opacity", "Opacity", Some((0., 100., 1.)), "%", 0),
            ("emissionColor", "Emission", None, "", 2),
            (
                "emissionIntensity",
                "Emission Strength",
                Some((0., 100., 0.1)),
                "",
                1,
            ),
        ] {
            let path = format!("ms.{surface}.{key}");
            let control_id = format!("3d.extrude.{surface}.{key}");
            let keep_control = self.handles.contains_key(&control_id);
            if extrude::has_override(record, surface, key) {
                if keep_control {
                    let binding = Binding::Property(PropertyId::new(layer, &path));
                    if let Ok(state) = model.binding_state(&binding, time) {
                        let value = super::data::wire(&state.value);
                        let lease = self.control_lease(&control_id);
                        let control = match (range, &value) {
                            (_, Value::String(_)) => {
                                json!({"kind":"colour","binding":lease,"value":value})
                            }
                            (Some((min, max, step)), Value::Number(_)) => {
                                json!({"kind":"number","axes":[{"binding":lease,"value":value,"unit":unit,"step":step,"precision":precision,"min":min,"max":max}]})
                            }
                            _ => continue,
                        };
                        let animation = if state.key_at_playhead {
                            "key-at-playhead"
                        } else if state.animated {
                            "animated"
                        } else {
                            "static"
                        };
                        rows.push(row(&control_id, label, json!(animation), control));
                        continue;
                    }
                } else if let Some(r) = channel(self, model, &path, label, unit, range)? {
                    rows.push(r);
                    continue;
                }
            }
            // Not stored yet: what it starts from, created on first edit.
            let lease = self.control_lease(&control_id);
            let value = extrude::surface_value(record, surface, key);
            let control = match range {
                None => json!({"kind":"colour","binding":lease,"value":value}),
                Some((min, max, step)) => {
                    json!({"kind":"number","axes":[{"binding":lease,"value":value,"unit":unit,"step":step,"precision":precision,"min":min,"max":max}]})
                }
            };
            rows.push(row(&control_id, label, Value::Null, control));
        }
        // Color and Emission maps: a live layer, group or composition
        // can paint the surface or make it glow (AE 27 layers as materials).
        for (slot, label) in [("color", "Color Map"), ("emissive", "Emission Map")] {
            let map = &data["surfaces"][surface]["maps"][slot];
            let mut options = vec![json!({"v":null,"label":"None"})];
            options.extend(sources.iter().cloned());
            let value = extrude::source_value(map);
            let id = format!("3d.extrude.{surface}.map.{slot}");
            let lease = self.control_lease(&id);
            rows.push(row(
                &id,
                label,
                Value::Null,
                json!({"kind":"choice","binding":lease,"value":value,"options":options}),
            ));
        }
        let id = "3d.extrude.material";
        let collapsed = self.collapsed.get(id).copied().unwrap_or(false);
        sections.push(json!({"id":id,"title":"Surface Material","collapsed":collapsed,"rows":rows}));
        Ok(sections)
    }
    /// 3d-studio.md §8: Model, Material and its groups, Light, Camera, Shot
    /// and Environment, in the inspector's row grammar.
    fn scene_sections(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        record: &Value,
        role: pm_panel_studio3d::properties::Role,
        fields: Vec<pm_panel_studio3d::properties::Field>,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        use pm_panel_studio3d::properties::Role;
        let data = &record["d"]["data"];
        let locked = !model.editable(layer);
        let mut groups: Vec<(&'static str, Vec<Value>)> = vec![];
        fn push(groups: &mut Vec<(&'static str, Vec<Value>)>, group: &'static str, row: Value) {
            match groups.iter_mut().find(|g| g.0 == group) {
                Some(g) => g.1.push(row),
                None => groups.push((group, vec![row])),
            }
        }
        let row = |id: &str, label: &str, control: Value| json!({"id":id,"label":label,"locked":locked,"animation":null,"control":control});
        let toggle = |this: &mut Self, id: &str, label: &str, value: bool| {
            let lease = this.control_lease(id);
            row(
                id,
                label,
                json!({"kind":"toggle","binding":lease,"value":value}),
            )
        };
        let env = pm_panel_studio3d::properties::environment(data);
        let mut shelf: Option<Value> = None;
        let choice = |this: &mut Self, id: &str, label: &str, value: Value, options: Value| {
            let lease = this.control_lease(id);
            row(
                id,
                label,
                json!({"kind":"choice","binding":lease,"value":value,"options":options}),
            )
        };
        let status = |id: &str, label: &str, value: String| json!({"id":id,"label":label,"control":{"kind":"status","value":value}});
        let perspective_camera =
            role == Role::Camera && data["camera"]["projection"] != "orthographic";
        let camera_state = |model: &mut Inspector, path: &str| {
            model.binding_state(&Binding::Property(PropertyId::new(layer, path)), time)
        };
        let camera_dof_on = perspective_camera
            && (camera_state(model, "camera.blur")
                .is_ok_and(|state| state.value.as_f64().unwrap_or(0.) > 0.)
                || camera_state(model, "camera.fStop")
                    .is_ok_and(|state| state.value.as_f64().unwrap_or(0.) > 0.));
        // Hidden DOF rows only need their stored keyframe metadata.
        let camera_dof_animated = perspective_camera
            && !camera_dof_on
            && fields
                .iter()
                .filter(|field| field.group == "Depth of Field")
                .filter_map(|field| field.id.strip_prefix("camera."))
                .any(|key| {
                    data["camera"]["p"][key]["kf"]
                        .as_array()
                        .is_some_and(|keys| !keys.is_empty())
                });
        match (role, env) {
            (Role::Object, Some("world")) => {
                let world = &data["object"]["world"];
                let mode = world["mode"].as_str().unwrap_or("sky");
                push(
                    &mut groups,
                    "Sky",
                    choice(
                        self,
                        "3d.world.mode",
                        "Lighting",
                        json!(mode),
                        json!([{"v":"sky","label":"Physical Sky"},{"v":"hdri","label":"HDRI Image","disabled":world["source"].is_null()},{"v":"none","label":"None"}]),
                    ),
                );
                if mode == "sky" {
                    let skies = pm_panel_studio3d::properties::SKIES
                        .iter()
                        .map(|(v, label, detail)| json!({"v":v,"label":label,"detail":detail}))
                        .collect::<Vec<_>>();
                    push(
                        &mut groups,
                        "Sky",
                        choice(
                            self,
                            "3d.world.preset",
                            "Preset",
                            world["preset"].clone(),
                            json!(skies),
                        ),
                    );
                }
                let visible = world["p"]["visible"]["v"].as_bool().unwrap_or(true);
                push(
                    &mut groups,
                    "Sky",
                    toggle(self, "3d.world.visible", "Show in Camera", visible),
                );
            }
            (Role::Object, Some("fog")) => {
                let shape = data["object"]["fog"]["p"]["shape"]["v"].clone();
                push(
                    &mut groups,
                    "Fog",
                    choice(
                        self,
                        "3d.fog.shape",
                        "Shape",
                        if shape.is_null() { json!("box") } else { shape },
                        json!([{"v":"box","label":"Box"},{"v":"sphere","label":"Sphere"}]),
                    ),
                );
            }
            (Role::Object, Some("terrain")) => {
                let t = &data["object"]["terrain"];
                let flag = |k: &str| t["p"][k]["v"].as_bool().unwrap_or(false);
                push(
                    &mut groups,
                    "Terrain",
                    toggle(
                        self,
                        "3d.terrain.natural",
                        "Natural Ground",
                        flag("natural"),
                    ),
                );
                push(
                    &mut groups,
                    "Terrain",
                    toggle(self, "3d.terrain.ridged", "Ridged Peaks", flag("ridged")),
                );
                let regions = t["regions"].as_array().map_or(0, Vec::len);
                push(
                    &mut groups,
                    "Ground",
                    status(
                        "3d.terrain.regions",
                        "Regions",
                        match regions {
                            0 => "None, one ground material".into(),
                            1 => "1 region".into(),
                            n => format!("{n} regions"),
                        },
                    ),
                );
            }
            (Role::Object, Some(_)) => {
                let sc = &data["object"]["scatter"];
                // What is scattered and where, as pickers over the scene's
                // models (hidden scatter sources included) and surfaces.
                for (key, label) in [("model", "Object"), ("surface", "Surface")] {
                    let options = pm_panel_studio3d::properties::scatter_options(
                        model.published(),
                        layer,
                        key,
                    )
                    .map_err(|e| e.to_string())?;
                    push(
                        &mut groups,
                        "Scatter",
                        choice(
                            self,
                            &format!("3d.scatter.{key}"),
                            label,
                            sc[key].clone(),
                            json!(options),
                        ),
                    );
                }
            }
            (Role::Object, None) => {
                let object = &data["object"];
                let source = &object["source"];
                let name = if let Some(asset) = source["assetId"].as_str() {
                    model
                        .published()
                        .snapshot
                        .root()
                        .and_then(|r| {
                            r.get("assets")?
                                .get(asset)?
                                .get("name")?
                                .to_value()
                                .as_str()
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| "Model".into())
                } else if let Some(primitive) = source["primitive"].as_str() {
                    match primitive {
                        "box" => "Cube",
                        "roundedBox" => "Rounded Cube",
                        "sphere" => "Sphere",
                        "plane" => "Plane",
                        "cylinder" => "Cylinder",
                        "cone" => "Cone",
                        "torus" => "Torus",
                        "capsule" => "Capsule",
                        "icosahedron" => "Icosphere",
                        _ => "Mesh",
                    }
                    .into()
                } else if source["code"].is_string() {
                    "Written as Code".into()
                } else {
                    "Mesh".into()
                };
                let lease = self.control_lease("3d.source");
                push(
                    &mut groups,
                    "Model",
                    row(
                        "3d.source",
                        "Source",
                        json!({"kind":"text","binding":lease,"value":name,"disabled":true}),
                    ),
                );
                if source.get("assetId").is_some() {
                    let on = object["useSourceMaterials"] == true;
                    push(
                        &mut groups,
                        "Model",
                        toggle(self, "3d.useSourceMaterials", "Use File Materials", on),
                    );
                }
                if object["useSourceMaterials"] != true {
                    let options = pm_panel_studio3d::properties::screens(model.published(), layer)
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .collect::<Vec<_>>();
                    // Studio finishes (3d-studio.md §8): a shelf of swatches
                    // under the Material heading, with no selected state.
                    let lease = self.control_lease("3d.finish");
                    push(
                        &mut groups,
                        "Material",
                        json!({"id":"3d.finish","label":"Finish","hidden":true,"locked":locked,"control":{"kind":"choice","binding":lease,"value":null,"options":[]}}),
                    );
                    shelf = Some(json!(
                        pm_panel_studio3d::properties::finishes()
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|f| {
                                let mut tile = finish_swatch(&f["p"]);
                                tile["id"] = f["id"].clone();
                                tile["label"] = f["label"].clone();
                                tile
                            })
                            .collect::<Vec<_>>()
                    ));
                    let lease = self.control_lease("3d.screen");
                    push(
                        &mut groups,
                        "Material",
                        row(
                            "3d.screen",
                            "Screen",
                            json!({"kind":"choice","binding":lease,"value":object["material"]["screen"],"options":options}),
                        ),
                    );
                    // Image maps: any imported image can drive a slot.
                    let mut images = vec![json!({"v":null,"label":"None"})];
                    if let Some(assets) = model
                        .published()
                        .snapshot
                        .root()
                        .and_then(|r| r.get("assets"))
                        .map(|a| super::data::wire(&a.to_value()))
                        && let Some(assets) = assets.as_object()
                    {
                        for (id, asset) in assets {
                            if asset["kind"] == "image" {
                                images.push(
                                    json!({"v":id,"label":asset["name"].as_str().unwrap_or(id)}),
                                );
                            }
                        }
                    }
                    let maps = &object["material"]["maps"];
                    // AE 27: a layer, group or composition can be the picture
                    // on a Color or Emissive map, live.
                    let live = pm_panel_studio3d::extrude::sources(model.published(), layer)
                        .map_err(|e| e.to_string())?;
                    for (slot, label) in [
                        ("color", "Color Map"),
                        ("normal", "Normal Map"),
                        ("roughness", "Roughness Map"),
                        ("metalness", "Metalness Map"),
                        ("emissive", "Emissive Map"),
                        ("ao", "Occlusion Map"),
                    ] {
                        let value = pm_panel_studio3d::extrude::source_value(&maps[slot]);
                        let mut options = images.clone();
                        if matches!(slot, "color" | "emissive") {
                            options.extend(live.iter().cloned());
                        }
                        if let Some(id) = value.as_str()
                            && !options.iter().any(|o| o["v"] == id)
                        {
                            options.push(json!({"v":id,"label":if id.contains(':') {"Missing source"} else {"Missing image"},"disabled":true}));
                        }
                        let mut r = choice(
                            self,
                            &format!("3d.texture.{slot}"),
                            label,
                            value,
                            json!(options),
                        );
                        if options.len() == 1 {
                            r["disabled"] = json!(true);
                        }
                        push(&mut groups, "Texture Maps", r);
                    }
                }
            }
            (Role::Light, _) => {
                let lease = self.control_lease("3d.type");
                let options = json!([{"v":"area","label":"Softbox"},{"v":"spot","label":"Spotlight"},{"v":"point","label":"Bulb"},{"v":"sun","label":"Sun"}]);
                push(
                    &mut groups,
                    "Light",
                    row(
                        "3d.type",
                        "Type",
                        json!({"kind":"choice","binding":lease,"value":data["light"]["type"],"options":options}),
                    ),
                );
            }
            (Role::Camera, _) => {
                let lease = self.control_lease("3d.projection");
                let options = json!([{"v":"perspective","label":"Perspective"},{"v":"orthographic","label":"Orthographic"}]);
                push(
                    &mut groups,
                    "Camera",
                    row(
                        "3d.projection",
                        "Projection",
                        json!({"kind":"choice","binding":lease,"value":data["camera"]["projection"],"options":options}),
                    ),
                );
                if perspective_camera {
                    push(
                        &mut groups,
                        "Depth of Field",
                        toggle(self, "3d.dof.enabled", "Enabled", camera_dof_on),
                    );
                }
            }
        }
        for field in fields {
            if field.group == "Depth of Field" && !camera_dof_on {
                continue;
            }
            let binding = Binding::Property(PropertyId::new(layer, &field.id));
            let state = match model.binding_state(&binding, time) {
                Ok(state) => state,
                Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let value = super::data::wire(&state.value);
            let lease = self.lease(model, &field.id, binding)?;
            let control = match (field.kind, &value) {
                ("color", Value::String(_)) => {
                    json!({"kind":"colour","binding":lease,"value":value})
                }
                ("number", Value::Number(_)) => {
                    let fine = field.max.is_some_and(|max| max <= 2.);
                    let step = if field.id == "camera.focusDistance" {
                        // Keep nearby subjects adjustable with the same gesture as a wide shot.
                        match value.as_f64().unwrap_or_default() {
                            d if d > 0. && d < 1. => 0.001,
                            d if d > 0. && d < 10. => 0.01,
                            _ => 0.1,
                        }
                    } else if field.id == "camera.fStop" {
                        0.1
                    } else if field.id == "camera.irisAspect" {
                        0.05
                    } else if field.group == "Controls" {
                        // A slider made in code has no range: step by its size.
                        match value.as_f64().unwrap_or_default().abs() {
                            v if v < 0.1 => 0.001,
                            v if v < 5. => 0.01,
                            v if v < 50. => 0.1,
                            _ => 1.,
                        }
                    } else if fine {
                        0.01
                    } else {
                        1.
                    };
                    // A small value (fog density 0.002) shows its first two
                    // significant digits instead of reading "0".
                    let n = value.as_f64().unwrap_or(0.).abs();
                    let small = if n > 0. && n < 0.01 {
                        ((-n.log10()).ceil() as u32 + 1).min(6)
                    } else {
                        0
                    };
                    let floor = if step < 0.01 || field.min.is_some_and(|m| m > 0. && m < 0.01) {
                        3
                    } else {
                        2
                    };
                    let mut axis = json!({"binding":lease,"value":value,"unit":field.unit,"step":step,"precision":floor.max(small)});
                    if let Some(min) = field.min {
                        axis["min"] = json!(min);
                    }
                    if let Some(max) = field.max {
                        axis["max"] = json!(max);
                    }
                    json!({"kind":"number","axes":[axis]})
                }
                _ => continue,
            };
            let animation = if state.key_at_playhead {
                "key-at-playhead"
            } else if state.animated {
                "animated"
            } else {
                "static"
            };
            let group = match field.group {
                "Coat and Glass" | "Surface" | "Emission" => "Material Details",
                _ => field.group,
            };
            push(
                &mut groups,
                group,
                json!({"id":field.id,"label":field.label,"locked":locked,"animation":animation,"control":control}),
            );
        }
        match role {
            Role::Object if env.is_some() => {}
            Role::Object => {
                let object = &data["object"];
                // AE 27 Material Options. The older per-model shadow switches
                // only appear while one is off, so it can be turned back on.
                for (key, label) in [
                    ("castShadow", "Cast Shadows"),
                    ("receiveShadow", "Receive Shadows"),
                ] {
                    if object[key] == false {
                        push(
                            &mut groups,
                            "Model",
                            toggle(self, &format!("3d.{key}"), label, false),
                        );
                    }
                }
                let o = &object["materialOptions"]["p"];
                let casts = o["castsShadows"]["v"].as_str().unwrap_or("on").to_owned();
                push(
                    &mut groups,
                    "Material Options",
                    choice(
                        self,
                        "3d.options.castsShadows",
                        "Casts Shadows",
                        json!(casts),
                        json!([{"v":"on","label":"On"},{"v":"off","label":"Off"},{"v":"only","label":"Only","detail":"Casts shadows but stays invisible."}]),
                    ),
                );
                for (key, label) in [
                    ("acceptsShadows", "Accepts Shadows"),
                    ("acceptsLights", "Accepts Lights"),
                    ("appearsInReflections", "Appears in Reflections"),
                ] {
                    let on = o[key]["v"].as_bool().unwrap_or(true);
                    push(
                        &mut groups,
                        "Material Options",
                        toggle(self, &format!("3d.options.{key}"), label, on),
                    );
                }
            }
            Role::Light => {
                // What the Light tool's panel used to hold lives here with the
                // rest of the light (3d-studio.md §8): colour temperature, its
                // distance from what it lights, and Aim At.
                if let Ok(panel) = pm_panel_studio3d::properties::light_panel(
                    model.published(),
                    time,
                    "area",
                    false,
                ) {
                    let rows = panel["rows"].as_array().cloned().unwrap_or_default();
                    let find = |id: &str| rows.iter().find(|r| r["id"] == id).cloned();
                    if let Some(r) = find("temperature") {
                        let lease = self.control_lease("3d.light.adjust.temperature");
                        push(
                            &mut groups,
                            "Light",
                            row(
                                "3d.light.adjust.temperature",
                                "Temperature",
                                json!({"kind":"number","axes":[{"binding":lease,"value":r["value"],"unit":"K","step":100.,"precision":0,"min":1800,"max":12000}]}),
                            ),
                        );
                    }
                    if let Some(r) = find("distance") {
                        let lease = self.control_lease("3d.light.adjust.distance");
                        push(
                            &mut groups,
                            "Light",
                            row(
                                "3d.light.adjust.distance",
                                "Distance",
                                json!({"kind":"number","axes":[{"binding":lease,"value":r["value"],"unit":"","step":0.1,"precision":2,"min":0.1,"max":200}]}),
                            ),
                        );
                    }
                    let models = panel["models"].as_array().cloned().unwrap_or_default();
                    if !models.is_empty() && data["light"]["type"] != "point" {
                        push(
                            &mut groups,
                            "Light",
                            choice(
                                self,
                                "3d.light.adjust.aimAt",
                                "Aim At",
                                Value::Null,
                                json!(models),
                            ),
                        );
                    }
                }
                let on = data["light"]["castShadow"] != false;
                push(
                    &mut groups,
                    "Light",
                    toggle(self, "3d.castShadow", "Cast Shadows", on),
                );
            }
            Role::Camera => {
                let environment = &data["environment"];
                push(
                    &mut groups,
                    "Environment",
                    toggle(
                        self,
                        "3d.shadows",
                        "Shadows",
                        environment["shadows"] != false,
                    ),
                );
                let background = environment["background"].as_str();
                push(
                    &mut groups,
                    "Environment",
                    toggle(self, "3d.background", "Background", background.is_some()),
                );
                if let Some(colour) = background {
                    let lease = self.control_lease("3d.background.color");
                    push(
                        &mut groups,
                        "Environment",
                        row(
                            "3d.background.color",
                            "Background Color",
                            json!({"kind":"colour","binding":lease,"value":colour}),
                        ),
                    );
                }
            }
        }
        // Maps and options read after the material's own looks.
        groups.sort_by_key(|(title, _)| match *title {
            "Material Details" => 1,
            "Texture Maps" => 2,
            "Material Options" => 3,
            _ => 0,
        });
        Ok(groups
            .into_iter()
            .map(|(title, mut rows)| {
                let id = format!("3d.{}", title.to_ascii_lowercase().replace(' ', "-"));
                if title == "Camera" {
                    rows.sort_by_key(|row| match row["id"].as_str() {
                        Some("3d.projection") => 0,
                        Some("camera.fov" | "camera.zoom") => 1,
                        _ => 2,
                    });
                }
                // Disclosure groups start closed unless a row inside is animated.
                let closed = match title {
                    "Depth of Field" => !camera_dof_on && !camera_dof_animated,
                    "Environment" | "Material Details" | "Material Options" | "Texture Maps"
                    | "Atmosphere" | "Size" | "Ground" | "Variation" | "Placement" => {
                        rows.iter().all(|r| {
                            r["animation"] != "animated" && r["animation"] != "key-at-playhead"
                        })
                    }
                    _ => false,
                };
                let collapsed = self.collapsed.get(&id).copied().unwrap_or(closed);
                let mut section = json!({"id":id,"title":title,"collapsed":collapsed,"rows":rows});
                if title == "Material"
                    && let Some(shelf) = &shelf
                {
                    section["finishes"] = shelf.clone();
                }
                section
            })
            .collect())
    }
    /// Each mask's rows (MasksSection.svelte): Enabled, Shape, Mode and its
    /// animatable box and feather.
    fn masks(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let source = model.layer_node(layer).map_err(|e| e.to_string())?;
        let masks = match source.get("masks").map(Node::kind) {
            Some(NodeKind::Array(masks)) => masks
                .iter()
                .enumerate()
                .filter_map(|(index, mask)| {
                    let id = mask.get("id").and_then(node_string)?.to_owned();
                    let name = mask
                        .get("name")
                        .and_then(node_string)
                        .filter(|name| !name.trim().is_empty())
                        .map_or_else(|| format!("Mask {}", index + 1), str::to_owned);
                    Some((id, name))
                })
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        let locked = !model.editable(layer);
        let mut out = vec![];
        for (mid, name) in masks {
            let mut rows = vec![];
            for (key, label, unit, step) in [
                ("on", "Enabled", "", 0.),
                ("shape", "Shape", "", 0.),
                ("mode", "Mode", "", 0.),
                ("x", "X", "px", 1.),
                ("y", "Y", "px", 1.),
                ("w", "Width", "px", 1.),
                ("h", "Height", "px", 1.),
                ("rotation", "Rotation", "°", 1.),
                ("feather", "Feather", "px", 0.5),
            ] {
                let path = format!("m.{mid}.{key}");
                let binding = Binding::Property(PropertyId::new(layer, &path));
                let state = match model.binding_state(&binding, time) {
                    Ok(state) => state,
                    Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                let lease = self.lease(model, &path, binding)?;
                let value = super::data::wire(&state.value);
                let control = match (key, &value) {
                    ("shape", Value::String(_)) => {
                        json!({"kind":"choice","binding":lease,"value":value,"options":titled(&["rect","ellipse"]),"mixed":state.mixed})
                    }
                    ("mode", Value::String(_)) => {
                        json!({"kind":"choice","binding":lease,"value":value,"options":titled(&["add","subtract"]),"mixed":state.mixed})
                    }
                    (_, Value::Bool(_)) => {
                        json!({"kind":"toggle","binding":lease,"value":value,"mixed":state.mixed})
                    }
                    (_, Value::Number(_)) => {
                        let mut axis = json!({"binding":lease,"value":value,"unit":unit,"step":step,"precision":2,"mixed":state.mixed});
                        if key == "feather" {
                            axis["min"] = json!(0);
                        }
                        json!({"kind":"number","axes":[axis]})
                    }
                    _ => continue,
                };
                let animation = if state.key_at_playhead {
                    "key-at-playhead"
                } else if state.animated {
                    "animated"
                } else {
                    "static"
                };
                rows.push(json!({"id":path,"label":label,"locked":locked,"animation":animation,"control":control}));
            }
            out.push(json!({"id":mid,"name":name,"rows":rows}));
        }
        Ok(out)
    }
    /// A layer's audio chain: each effect's Enabled and parameters (a band's
    /// or stage's controls only while it is on), the EQ's response, and a
    /// gain-reduction meter on the dynamics effects.
    fn audio_effects(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let source = model.layer_node(layer).map_err(|e| e.to_string())?;
        let chain = match source.get("audioFx").map(Node::kind) {
            Some(NodeKind::Array(chain)) => chain
                .iter()
                .filter_map(|fx| {
                    Some((
                        fx.get("id").and_then(node_string)?.to_owned(),
                        fx.get("type").and_then(node_string)?.to_owned(),
                    ))
                })
                .collect::<Vec<_>>(),
            _ => vec![],
        };
        let locked = !model.editable(layer);
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (_, ty) in &chain {
            *counts.entry(ty.clone()).or_default() += 1;
        }
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut out = vec![];
        for (fid, ty) in chain {
            let Some(def) = pm_fx_defs::audio::definition_of(&ty) else {
                continue;
            };
            let name = if counts[&ty] > 1 {
                let n = seen.entry(ty.clone()).or_default();
                *n += 1;
                format!("{} {n}", def.label)
            } else {
                def.label.clone()
            };
            let mut rows = vec![];
            let mut values = pm_audio::fx::Values::defaults(&def);
            let mut on = true;
            let mut off: Vec<String> = vec![];
            let params = std::iter::once(None).chain(def.params.iter().map(Some));
            for param in params {
                let key = param.map_or("$enabled", |p| p.k.as_str());
                // A band's or stage's controls hide while its switch is off.
                if param.is_some() && off.iter().any(|prefix| key.starts_with(prefix.as_str())) {
                    continue;
                }
                let path = format!("{fid}.{key}");
                let binding = Binding::Property(PropertyId::new(layer, &path));
                let state = match model.binding_state(&binding, time) {
                    Ok(state) => state,
                    Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                let value = super::data::wire(&state.value);
                let toggle = param.is_none_or(|p| p.kind.as_deref() == Some("toggle"));
                if toggle {
                    let lit = value.as_bool().unwrap_or(true);
                    match param {
                        None => on = lit,
                        Some(p) => {
                            values.set(key, if lit { 1. } else { 0. });
                            if !lit && let Some(prefix) = key.strip_suffix("On") {
                                off.push(prefix.to_owned());
                            }
                            let _ = p;
                        }
                    }
                } else if let Some(v) = value.as_f64() {
                    values.set(key, v);
                }
                let lease = self.lease(model, &path, binding)?;
                let control = match param {
                    _ if toggle => {
                        json!({"kind":"toggle","binding":lease,"value":value,"mixed":state.mixed})
                    }
                    Some(p) if p.presentation.contains_key("options") => {
                        json!({"kind":"choice","binding":lease,"value":value,"options":p.presentation["options"],"mixed":state.mixed})
                    }
                    Some(p) => {
                        let step = p.presentation.get("step").and_then(Value::as_f64).unwrap_or(1.);
                        let precision = if step >= 1. { 0 } else if step >= 0.1 { 1 } else { 2 };
                        let unit = p.presentation.get("unit").and_then(Value::as_str).unwrap_or("");
                        let mut axis = json!({"binding":lease,"value":value,"unit":unit,"step":step,"precision":precision,"mixed":state.mixed});
                        if let Some(min) = p.min.as_ref().and_then(serde_json::Number::as_f64) {
                            axis["min"] = json!(min);
                        }
                        if let Some(max) = p.max.as_ref().and_then(serde_json::Number::as_f64) {
                            axis["max"] = json!(max);
                        }
                        json!({"kind":"number","axes":[axis]})
                    }
                    None => continue,
                };
                let animation = if state.key_at_playhead {
                    "key-at-playhead"
                } else if state.animated {
                    "animated"
                } else {
                    "static"
                };
                let label = param.map_or("Enabled", |p| p.label.as_str());
                rows.push(json!({"id":path,"label":label,"locked":locked,"animation":animation,"control":control}));
            }
            let mut card = json!({"id":fid,"name":name,"on":on,"rows":rows});
            if ty == pm_fx_defs::audio::EQ {
                // The response across 20 Hz–20 kHz, log spaced, in dB.
                let freqs: Vec<f64> = (0..AUDIO_CURVE_POINTS)
                    .map(|i| 20. * 1000f64.powf(i as f64 / (AUDIO_CURVE_POINTS - 1) as f64))
                    .collect();
                let curve: Vec<f64> = pm_audio::fx::eq::response_db(&values, 48_000., &freqs)
                    .into_iter()
                    .map(|db| (db.clamp(-AUDIO_CURVE_DB, AUDIO_CURVE_DB) * 10.).round() / 10.)
                    .collect();
                card["graph"] = json!({"curve":curve,"range":AUDIO_CURVE_DB});
            } else if pm_audio::fx::reduces_gain(&ty) {
                card["graph"] = json!({"reduction":{"strip":layer,"effect":fid}});
            }
            out.push(card);
        }
        Ok(out)
    }
    fn font_facts(
        &mut self,
        model: &Inspector,
        family: &str,
    ) -> pm_panel_inspector::content::FontFacts {
        let carried = self.project_fonts.as_ref().map(|f| (f, model.document_id()));
        (self.fonts.entry(family.into()))
            .or_insert_with(|| font_facts(family, carried))
            .clone()
    }
    /// The layers a row's handle edits.
    pub fn layers_of(&self, handle: &str) -> Option<std::sync::Arc<[String]>> {
        self.adapter.selection(handle)
    }
    pub fn valid(&self, handle: &str, channels: &[String]) -> bool {
        self.handles
            .iter()
            .any(|(path, h)| h == handle && channels == [path.clone()])
    }
    /// Type Settings (v1): one row per variation axis of the text layer's
    /// font, plus axes the layer saved from a font this Mac doesn't have. A
    /// static font shows nothing; a missing one says so and offers Refresh Fonts.
    /// S088: a captions layer's style in the inspector's row grammar, each
    /// change one `Caption Style` step through `edit_captions` (op style).
    fn caption_sections(&mut self, model: &Inspector, layer: &str) -> Result<Vec<Value>, String> {
        let source = model.layer_node(layer).map_err(|e| e.to_string())?;
        let style = source
            .get("d")
            .map(|d| member(d, "style"))
            .unwrap_or_default();
        let mut style =
            serde_json::to_value(pm_captions::normalize_caption_style(&style)).unwrap_or_default();
        // The style stores no shadow or backplate while they are off.
        for key in pm_captions::PROTECTION_KEYS {
            if style[key].is_null() {
                style[key] = json!(0);
            }
        }
        let locked = !model.editable(layer);
        let mut groups: Vec<(&str, &str, Vec<Value>)> = vec![
            ("captions", "Captions", vec![]),
            ("captions-background", "Background", vec![]),
            ("captions-placement", "Placement", vec![]),
            ("captions-words", "Words", vec![]),
        ];
        let row = |this: &mut Self, key: &str, label: &str, control: Value| {
            let mut control = control;
            control["binding"] = this.control_lease(&format!("captions.{key}"));
            if control.get("value").is_none() {
                control["value"] = style[key].clone();
            }
            control["mixed"] = json!(false);
            json!({"id":format!("captions.{key}"),"label":label,"locked":locked,"animation":null,"control":control})
        };
        let number = |this: &mut Self,
                      key: &str,
                      unit: &str,
                      min: f64,
                      max: Option<f64>,
                      step: f64| {
            let mut axis = json!({"binding":this.control_lease(&format!("captions.{key}")),"value":style[key],
                "unit":unit,"step":step,"precision":2,"mixed":false,"min":min});
            if let Some(max) = max {
                axis["max"] = json!(max);
            }
            json!({"kind":"number","axes":[axis]})
        };
        let choice = |pairs: &[(&str, &str)]| json!({"kind":"choice","options":pairs.iter().map(|(v, l)| json!({"v":v,"label":l})).collect::<Vec<_>>()});
        let mut presets: Vec<(String, String)> = pm_captions::caption_presets()
            .iter()
            .map(|p| (p.id.clone(), p.label.clone()))
            .collect();
        if style["preset"] == "custom" {
            presets.push(("custom".into(), "Custom".into()));
        }
        let presets: Vec<(&str, &str)> = presets
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        groups[0]
            .2
            .push(row(self, "preset", "Style", choice(&presets)));
        groups[0].2.push(row(
            self,
            "font",
            "Font",
            json!({"kind":"font","options":[]}),
        ));
        let mut weights: Vec<Value> = [
            (300, "Light"),
            (400, "Regular"),
            (500, "Medium"),
            (600, "Semibold"),
            (700, "Bold"),
            (800, "Heavy"),
            (900, "Black"),
        ]
        .iter()
        .map(|(v, l)| json!({"v":v,"label":l}))
        .collect();
        if !weights
            .iter()
            .any(|o| o["v"].as_f64() == style["weight"].as_f64())
        {
            weights.push(json!({"v":style["weight"],"label":style["weight"].to_string()}));
        }
        groups[0].2.push(row(
            self,
            "weight",
            "Weight",
            json!({"kind":"choice","options":weights}),
        ));
        let size = number(self, "size", "px", 4., None, 1.);
        groups[0].2.push(row(self, "size", "Size", size));
        groups[0]
            .2
            .push(row(self, "fill", "Color", json!({"kind":"colour"})));
        let stroke = number(self, "stroke", "px", 0., None, 0.5);
        groups[0].2.push(row(self, "stroke", "Outline", stroke));
        if style["stroke"].as_f64().is_some_and(|s| s > 0.) {
            groups[0].2.push(row(
                self,
                "strokeColor",
                "Outline Color",
                json!({"kind":"colour"}),
            ));
        }
        groups[0].2.push(row(
            self,
            "textCase",
            "Case",
            choice(&[
                ("original", "As Typed"),
                ("upper", "Uppercase"),
                ("lower", "Lowercase"),
            ]),
        ));
        groups[1]
            .2
            .push(row(self, "box", "Background", json!({"kind":"toggle"})));
        if style["box"] == true {
            groups[1]
                .2
                .push(row(self, "boxColor", "Color", json!({"kind":"colour"})));
            let opacity = number(self, "boxOpacity", "%", 0., Some(100.), 1.);
            groups[1]
                .2
                .push(row(self, "boxOpacity", "Opacity", opacity));
            let padding = number(self, "boxPadding", "px", 0., None, 1.);
            groups[1]
                .2
                .push(row(self, "boxPadding", "Padding", padding));
            let radius = number(self, "boxRadius", "px", 0., None, 1.);
            groups[1]
                .2
                .push(row(self, "boxRadius", "Corner Radius", radius));
        }
        let shadow = number(self, "shadow", "px", 0., Some(200.), 1.);
        groups[1].2.push(row(self, "shadow", "Shadow", shadow));
        let plate = number(self, "backplate", "%", 0., Some(100.), 1.);
        groups[1].2.push(row(self, "backplate", "Backplate", plate));
        groups[2].2.push(row(
            self,
            "placement",
            "Position",
            choice(&[("bottom", "Bottom"), ("middle", "Middle"), ("top", "Top")]),
        ));
        groups[2].2.push(row(
            self,
            "align",
            "Align",
            json!({"kind":"segmented","options":[
            {"id":"left","label":"Align Left","symbol":"text.alignleft"},
            {"id":"center","label":"Align Center","symbol":"text.aligncenter"},
            {"id":"right","label":"Align Right","symbol":"text.alignright"}]}),
        ));
        let x = self.control_lease("captions.offsetX");
        let y = self.control_lease("captions.offsetY");
        groups[2].2.push(json!({"id":"captions.offset","label":"Offset","locked":locked,"animation":null,
            "control":{"kind":"number","axes":[
                {"binding":x,"value":style["offsetX"],"unit":"px","step":1,"precision":2,"mixed":false,"label":"Horizontal offset"},
                {"binding":y,"value":style["offsetY"],"unit":"px","step":1,"precision":2,"mixed":false,"label":"Vertical offset"}]}}));
        let margin = number(self, "safeMargin", "%", 0., Some(45.), 0.5);
        groups[2]
            .2
            .push(row(self, "safeMargin", "Safe Margin", margin));
        let width = number(self, "maxWidth", "%", 10., Some(100.), 1.);
        groups[2].2.push(row(self, "maxWidth", "Max Width", width));
        let lines = number(self, "maxLines", "", 1., Some(6.), 1.);
        groups[2].2.push(row(self, "maxLines", "Max Lines", lines));
        groups[3].2.push(row(
            self,
            "highlight",
            "Highlight",
            json!({"kind":"toggle"}),
        ));
        if style["highlight"] == true {
            groups[3].2.push(row(
                self,
                "highlightColor",
                "Color",
                json!({"kind":"colour"}),
            ));
            let scale = number(self, "highlightScale", "%", 50., Some(300.), 1.);
            groups[3].2.push(row(self, "highlightScale", "Size", scale));
        }
        groups[3].2.push(row(
            self,
            "wordAnimation",
            "Animation",
            choice(&[("none", "None"), ("pop", "Pop In"), ("fade", "Fade In")]),
        ));
        Ok(groups
            .into_iter()
            .filter(|(_, _, rows)| !rows.is_empty())
            .map(|(id, title, rows)| {
                json!({"id":id,"title":title,
                "collapsed":self.collapsed.get(id).copied().unwrap_or(false),"rows":rows})
            })
            .collect())
    }
    fn transition_definition(&self, kind: &str) -> Option<RegisteredTransition> {
        self.transitions
            .iter()
            .find(|transition| transition.id == kind)
            .cloned()
            .or_else(|| {
                let spec = pm_kernel::commands::transition_edges::builtin_spec(kind)?;
                Some(RegisteredTransition {
                    id: kind.to_owned(),
                    label: pm_surface::humanize(kind),
                    definition: spec.definition,
                    labels: BTreeMap::new(),
                })
            })
    }

    /// A transition on the layer's In or Out (v1's "Transition in" and
    /// "Transition out" groups): its type, duration and parameters, with
    /// Remove on the heading.
    fn transition_sections(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        time: f64,
    ) -> Result<Vec<Value>, String> {
        let source = model.layer_node(layer).map_err(|e| e.to_string())?;
        let locked = !model.editable(layer);
        let span = member(source, "dur")
            .as_f64()
            .unwrap_or(600.)
            .clamp(0.02, 600.);
        let transitions = TRANSITION_EDGES.map(|(field, _, _)| member(source, field));
        let mut sections = vec![];
        for ((field, slot, edge), t) in TRANSITION_EDGES.into_iter().zip(&transitions) {
            let Some(kind) = t["type"].as_str() else {
                continue;
            };
            let registered = self.transition_definition(kind);
            let missing = t["missing"] == true || registered.is_none();
            let duration = t["dur"].as_f64().unwrap_or(0.5);
            let paired = t["paired"].as_str().is_some();
            let offset = t["offset"].as_f64().unwrap_or_else(|| {
                if paired { -duration / 2. } else if slot == "in" { 0. } else { -duration }
            });
            let mut options: Vec<Value> = self
                .transitions
                .iter()
                .map(|r| json!({"v":r.id,"label":r.label}))
                .collect();
            if !options.iter().any(|option| option["v"] == kind) {
                let label = registered.as_ref().map_or_else(
                    || format!("{kind} (missing)"),
                    |definition| definition.label.clone(),
                );
                options.push(json!({"v":kind,"label":label}));
            }
            let mut rows = vec![];
            let lease = self.control_lease(&format!("transition.{slot}.type"));
            rows.push(json!({"id":format!("transition.{slot}.type"),"label":"Type","locked":locked,"animation":null,
                "control":{"kind":"choice","binding":lease,"value":kind,"options":options,"mixed":false}}));
            let lease = self.control_lease(&format!("transition.{slot}.duration"));
            rows.push(json!({"id":format!("transition.{slot}.duration"),"label":"Duration","locked":locked || missing,"animation":null,
                "control":{"kind":"number","axes":[{"binding":lease,"value":duration,
                    "unit":"s","step":0.01,"precision":2,"min":0.02,"max":if paired { 600. } else { span },"mixed":false}]}}));
            let lease = self.control_lease(&format!("transition.{slot}.offset"));
            rows.push(json!({"id":format!("transition.{slot}.offset"),"label":"Offset","locked":locked || missing || !paired,"animation":null,
                "control":{"kind":"number","axes":[{"binding":lease,"value":offset,
                    "unit":"s","step":0.01,"precision":2,"min":-duration,"max":0.,"mixed":false}]}}));
            for param in registered.iter().flat_map(|r| r.definition.params.iter()) {
                if missing || param.reference {
                    continue;
                }
                let path = format!("{field}.p.{}", param.key);
                let binding = Binding::Property(PropertyId::new(layer, &path));
                let state = match model.binding_state(&binding, time) {
                    Ok(state) => state,
                    Err(pm_panel_inspector::InspectorError::MissingProperty(_)) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                let value = super::data::wire(&state.value);
                let id = format!("transition.{slot}.p.{}", param.key);
                let lease = self.lease(model, &id, binding)?;
                let control = match (param.kind.as_str(), &value) {
                    ("color", Value::String(_)) => {
                        let hex = self.lease(
                            model,
                            &format!("{id}#hex"),
                            Binding::Property(PropertyId::new(layer, &path)),
                        )?;
                        json!({"kind":"colour","binding":lease,"value":value,"mixed":false,"hexBinding":hex,"hex":value})
                    }
                    ("toggle", Value::Bool(_)) => {
                        json!({"kind":"toggle","binding":lease,"value":value,"mixed":false})
                    }
                    (_, Value::Number(_)) => {
                        let mut axis = json!({"binding":lease,"value":value,"step":1,"precision":2,"mixed":false});
                        if let Some(min) = param.min {
                            axis["min"] = json!(min);
                        }
                        if let Some(max) = param.max {
                            axis["max"] = json!(max);
                        }
                        json!({"kind":"number","axes":[axis]})
                    }
                    _ => continue,
                };
                let label = registered
                    .as_ref()
                    .and_then(|r| r.labels.get(&param.key))
                    .cloned()
                    .unwrap_or_else(|| pm_surface::humanize(&param.key));
                let animation = if state.key_at_playhead {
                    "key-at-playhead"
                } else if state.animated {
                    "animated"
                } else {
                    "static"
                };
                rows.push(json!({"id":id,"label":label,"locked":locked,"animation":animation,"control":control}));
            }
            let id = format!("transition-{slot}");
            let name = registered.as_ref().map_or(kind, |definition| definition.label.as_str());
            let title = format!("{name} · {}", if slot == "in" { "In" } else { "Out" });
            let mut section = json!({"id":id,"title":title,
                "collapsed":self.collapsed.get(&id).copied().unwrap_or(false),
                "rows":rows,"action":"remove-transition"});
            if paired {
                let published = model.published();
                let fitted = published.snapshot.root().and_then(|root| {
                    let loc = pm_kernel::model::find_layer(root, layer)?;
                    pm_kernel::commands::transition_edges::fitted_edge(
                        root, pm_kernel::model::layer_at(root, &loc)?, edge,
                    )
                });
                let actual = fitted.map_or(0., |edge| edge.duration);
                if actual < duration - 1e-6 {
                    let reason = pm_kernel::commands::transition_edges::SHORTENED_REASON;
                    section["note"] = json!(if actual <= 0. {
                        format!("{reason} · plain cut")
                    } else {
                        format!("{reason} · {actual:.2} s")
                    });
                }
            }
            sections.push(section);
        }
        Ok(sections)
    }

    fn transition_write(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        control: &str,
        value: pm_model::Value,
        time: f64,
    ) -> Result<Request, String> {
        use pm_kernel::commands::effects::{Edge, EffectCommand, TransitionSpec, retime_transition};
        if self.document != Some(model.document_id())
            || self.selection != model.selected_layers()
            || self.selection.len() != 1
        {
            return Err("Transition selection changed".into());
        }
        let (slot, what) = control.split_once('.').ok_or("Invalid transition field")?;
        let (field, _, edge) = TRANSITION_EDGES.into_iter()
            .find(|(_, candidate, _)| *candidate == slot)
            .ok_or("Invalid transition field")?;
        let layer = model.primary().ok_or("No selected layer")?.to_owned();
        if !model.editable(&layer) {
            return Err("Select one unlocked layer".into());
        }
        let record = super::data::wire(&model.layer(&layer).map_err(|e| e.to_string())?);
        let transition = &record[field];
        let kind = transition["type"].as_str().ok_or("The transition was removed")?;
        let duration = transition["dur"].as_f64().unwrap_or(0.5);
        let old_offset = transition["offset"].as_f64().unwrap_or(-duration / 2.);
        let peer = transition["paired"].as_str();
        let registered = self.transition_definition(kind);
        let missing = transition["missing"] == true || registered.is_none();
        if what != "type" && missing {
            return Err("Its extension is not installed".into());
        }
        let revision = model.revision();
        let make_request = |label, commands| Ok(Request::new(
            caller,
            pm_kernel::Call::Transact {
                label: Some(label),
                expected_revision: Some(revision),
                body: pm_kernel::WriteBody::Commands(commands),
            },
        ));
        if let Some(param) = what.strip_prefix("p.") {
            let param = param.strip_suffix("#hex").unwrap_or(param);
            if registered.as_ref().is_none_or(|definition| {
                !definition.definition.params.iter().any(|p| p.key == param && !p.reference)
            }) {
                return Err("Transition controls changed; select the transition again.".into());
            }
            if let Some(peer) = peer {
                let other = if edge == Edge::In { "transitionOut" } else { "transitionIn" };
                let commands = [(layer.as_str(), field), (peer, other)].into_iter()
                    .map(|(clip, channel)| {
                        pm_kernel::PropertyCommand::Set(
                            pm_kernel::commands::properties::SetProperty::new(
                                clip, format!("{channel}.p.{param}"), value.clone(), time,
                            ),
                        ).into()
                    })
                    .collect();
                return make_request("Edit Transition".into(), commands);
            }
            return self.adapter.set(model, caller, handle, &[value], time)
                .map_err(|error| error.to_string());
        }
        let seconds = || value.as_f64().filter(|n| n.is_finite()).ok_or("Expected a finite number");
        let (label, definition, next_duration, offset) = match what {
            "type" => {
                let id = value.as_str().ok_or("Expected a transition")?;
                let chosen = self.transition_definition(id).ok_or("That transition is not installed")?;
                (format!("Set {}", chosen.label), chosen.definition, duration, old_offset)
            }
            "duration" => {
                let next = seconds()?;
                if !(0.02..=600.).contains(&next) {
                    return Err("Transition duration must be between 0.02 and 600 seconds".into());
                }
                if peer.is_none() {
                    let params = transition["p"].as_object()
                        .map(|p| p.keys().cloned().collect::<Vec<_>>()).unwrap_or_default();
                    return make_request(
                        "Edit Transition".into(),
                        vec![retime_transition(&layer, edge, kind, &params, next).into()],
                    );
                }
                let offset = if (old_offset + duration / 2.).abs() <= 1e-6 {
                    -next / 2.
                } else {
                    old_offset.clamp(-next, 0.)
                };
                ("Edit Transition".into(), registered.ok_or("Missing transition")?.definition, next, offset)
            }
            "offset" if peer.is_some() => {
                ("Edit Transition".into(), registered.ok_or("Missing transition")?.definition, duration, seconds()?)
            }
            _ => return Err("Invalid transition field".into()),
        };
        let spec = Box::new(TransitionSpec {
            definition,
            duration: Some(next_duration),
            params: pm_model::Map::new(),
        });
        let command = if let Some(peer) = peer {
            let (left, right) = if edge == Edge::Out {
                (layer, peer.to_owned())
            } else {
                (peer.to_owned(), layer)
            };
            EffectCommand::SetPairedTransition {
                left,
                right,
                transition: Some(spec),
                offset: Some(offset),
            }
        } else {
            EffectCommand::SetTransition {
                layer_id: layer,
                edge,
                transition: Some(spec),
            }
        };
        make_request(label, vec![command.into()])
    }
    fn type_settings(
        &mut self,
        model: &mut Inspector,
        layer: &str,
        selected_font: Option<&str>,
        characters: Option<&characters::Readout>,
        time: f64,
    ) -> Result<Option<Value>, String> {
        let source = model.layer_node(layer).map_err(|e| e.to_string())?;
        if source.get("type").and_then(node_string) != Some("text") {
            return Ok(None);
        }
        let family = selected_font.or_else(|| source
            .get("d")
            .and_then(|d| d.get("font"))
            .and_then(node_string))
            .unwrap_or_default()
            .to_owned();
        #[cfg(target_os = "linux")]
        let family = if family.is_empty() { pm_text::new_text::PREFERRED.into() } else { family };
        #[cfg(target_os = "linux")]
        let other: Vec<_> = self.font_report.fonts.iter()
            .filter(|f| !f.family.eq_ignore_ascii_case(&family)
                && source.get("name").and_then(node_string)
                    .is_some_and(|name| f.layers.iter().any(|layer| layer == name)))
            .map(|f| (f.family.clone(), f.drawn.clone()))
            .collect();
        let facts = self.font_facts(model, &family);
        let axes = model
            .font_axes(layer, &facts, time)
            .map_err(|e| e.to_string())?;
        let notice = (self.font_report.fonts.iter())
            .find(|f| f.family.eq_ignore_ascii_case(&family))
            .cloned();
        #[cfg(target_os = "linux")]
        let has_other = !other.is_empty();
        #[cfg(not(target_os = "linux"))]
        let has_other = false;
        if axes.is_empty() && facts.readable && notice.is_none() && !has_other {
            return Ok(None);
        }
        self.axes.clear();
        let mut rows = vec![];
        for state in axes {
            let id = format!("fontAxis.{}", state.axis.tag);
            let lease = self.lease(
                model,
                &id,
                Binding::Property(PropertyId::new(layer, format!("c.{id}"))),
            )?;
            let animation = match model.binding_state(
                &Binding::Property(PropertyId::new(layer, format!("c.{id}"))),
                time,
            ) {
                Ok(s) if s.key_at_playhead => "key-at-playhead",
                Ok(s) if s.animated => "animated",
                _ => "static",
            };
            let (value, mixed, animation) = if let Some(selection) = characters {
                let (value, mixed) = selection.read(model, &id, state.value, time);
                (value, mixed, None)
            } else {
                (state.value, false, Some(animation))
            };
            let mut axis = json!({"binding":lease,"value":super::data::wire(&value),"step":1,"precision":2,"mixed":mixed});
            if let Some(min) = state.axis.min {
                axis["min"] = json!(min);
            }
            if let Some(max) = state.axis.max {
                axis["max"] = json!(max);
            }
            rows.push(json!({"id":id,"label":axis_label(&state.axis.tag),"locked":!model.editable(layer),"animation":animation,"control":{"kind":"number","axes":[axis]}}));
            self.axes.insert(id, state.axis);
        }
        use pm_kernel::project_fonts::Problem;
        let problem = notice.as_ref().map(|f| f.problem);
        let missing = !facts.readable || problem == Some(Problem::Missing);
        let status = match problem {
            _ if missing => Some("Not installed"),
            Some(Problem::Different) => Some("Different version"),
            Some(Problem::Refused(_)) => Some("Can’t be read"),
            _ => None,
        };
        let drawn = (notice.as_ref())
            .filter(|_| problem != Some(Problem::Different))
            .map(|f| {
                if f.drawn != f.family {
                    f.drawn.as_str()
                } else if cfg!(target_os = "linux") {
                    "Installed copy"
                } else {
                    here!("This Mac’s")
                }
            });
        for (id, label, value) in [("status", "Font", status), ("drawn", "Drawn In", drawn)] {
            if let Some(value) = value {
                rows.push(json!({"id":format!("fontAxis.{id}"),"label":label,"locked":false,"disabled":true,"animation":null,
                    "control":{"kind":"status","value":value}}));
            }
        }
        #[cfg(target_os = "linux")]
        for (i, (name, drawn)) in other.iter().enumerate() {
            rows.push(json!({"id":format!("fontAxis.fallback{i}"),"label":name,"locked":false,"disabled":true,"animation":null,
                "control":{"kind":"status","value":format!("Drawn in {drawn}")}}));
        }
        let mut section = json!({"id":"type","title":"Type Settings","collapsed":self.collapsed.get("type").copied().unwrap_or(false),"rows":rows});
        if missing {
            section["action"] = json!("refresh-fonts");
        } else if problem == Some(Problem::Different) {
            section["action"] = json!("use-this-font");
        }
        Ok(Some(section))
    }
    /// The Audio Effects section's edits: add an effect from the menu, remove
    /// one, or bypass the whole chain (and back) as one step.
    fn audio_intent(
        &self,
        model: &mut Inspector,
        caller: Caller,
        intent: &Value,
        time: f64,
    ) -> Result<Request, String> {
        use pm_kernel::commands::effects::EffectCommand;
        let layer = model.primary().ok_or("No selected layer")?.to_owned();
        if model.selected_layers().len() != 1 || !model.editable(&layer) {
            return Err("Select one unlocked clip".into());
        }
        let chain: Vec<(String, bool)> = match model
            .layer_node(&layer)
            .map_err(|e| e.to_string())?
            .get("audioFx")
            .map(Node::kind)
        {
            Some(NodeKind::Array(chain)) => chain
                .iter()
                .filter_map(|fx| {
                    let on = !matches!(fx.get("on").map(Node::kind), Some(NodeKind::Bool(false)));
                    Some((fx.get("id").and_then(node_string)?.to_owned(), on))
                })
                .collect(),
            _ => vec![],
        };
        let (label, commands): (&str, Vec<pm_kernel::Command>) = match intent["action"].as_str() {
            Some("add") => {
                let ty = intent["effect"].as_str().ok_or("Audio effect")?;
                let add = pm_kernel::commands::effects::add_audio_effect(&layer, ty, pm_model::Map::new(), None)
                    .ok_or("Unknown audio effect")?;
                ("Add Audio Effect", vec![EffectCommand::Add(Box::new(add)).into()])
            }
            Some("remove") => {
                let effect = intent["effect"].as_str().ok_or("Audio effect")?;
                if !chain.iter().any(|(id, _)| id == effect) {
                    return Err("Audio effect removed".into());
                }
                (
                    "Remove Audio Effect",
                    vec![EffectCommand::Remove { layer_id: layer.clone(), effect: effect.into() }.into()],
                )
            }
            // Before and after: every effect off, or every effect back on.
            Some("bypass") => {
                if chain.is_empty() {
                    return Err("No audio effects".into());
                }
                let on = chain.iter().all(|(_, on)| !on);
                let commands = chain
                    .iter()
                    .map(|(id, _)| {
                        pm_kernel::PropertyCommand::Set(pm_kernel::commands::properties::SetProperty::new(
                            layer.clone(),
                            format!("{id}.$enabled"),
                            pm_model::Value::Bool(on),
                            time,
                        ))
                        .into()
                    })
                    .collect();
                (if on { "Enable Audio Effects" } else { "Bypass Audio Effects" }, commands)
            }
            _ => return Err("Unknown audio action".into()),
        };
        Ok(Request::new(
            caller,
            pm_kernel::Call::Transact {
                label: Some(label.into()),
                expected_revision: Some(model.revision()),
                body: pm_kernel::WriteBody::Commands(commands),
            },
        ))
    }
    pub(crate) fn is_gain_handle(&self, handle: &str) -> bool {
        ["content.gain", "content.audioGain"]
            .into_iter()
            .any(|field| self.handles.get(field).is_some_and(|h| h == handle))
    }

    pub fn scrub(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        gesture: u64,
        value: pm_model::Value,
        time: f64,
    ) -> Result<Request, String> {
        if let Some(number) = value.as_f64()
            && let Some(request) = self.adapter
                .scrub_position(model, caller, handle, gesture, number, time)
                .map_err(|error| error.to_string())?
        {
            return Ok(request);
        }
        self.write(model, caller, handle, value, time)
    }
    pub fn finish_scrub(&mut self, gesture: u64) {
        self.adapter.finish_scrub(gesture);
    }
    pub fn write(
        &self,
        model: &mut Inspector,
        caller: Caller,
        handle: &str,
        value: pm_model::Value,
        time: f64,
    ) -> Result<Request, String> {
        if let Some(request) = self.character_write(model, caller, handle, &value, time)? {
            return Ok(request);
        }
        if let Some((address, _)) = self.handles.iter().find(|(_, h)| *h == handle)
            && self.vector_defaults.contains_key(address)
        {
            return self.write_vector_default(model, caller, address, value, time);
        }
        if let Some(control) = self.handles.iter().find(|(_, h)| *h == handle)
            .and_then(|(path, _)| path.strip_prefix("vector-control."))
        {
            return self.vector_write(model, caller, control, value, time);
        }
        if let Some(control) = self
            .handles
            .iter()
            .find(|(_, h)| *h == handle)
            .and_then(|(path, _)| path.strip_prefix("transition."))
        {
            return self.transition_write(model, caller, handle, control, value, time);
        }
        if let Some(control) = self
            .handles
            .iter()
            .find(|(_, h)| *h == handle)
            .and_then(|(path, _)| path.strip_prefix("animator."))
        {
            let (id, field) = control.rsplit_once('.').ok_or("Invalid animator field")?;
            if !matches!(field, "unit" | "order" | "shape" | "easing" | "timing") {
                return Err("Invalid animator field".into());
            }
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            if model.selected_layers().len() != 1 || !model.editable(&layer) {
                return Err("Select one unlocked text layer".into());
            }
            let record = model.layer(&layer).map_err(|e| e.to_string())?;
            let mut animators = record
                .get("d")
                .and_then(|d| d.get("animators"))
                .cloned()
                .ok_or("No animators")?;
            let list = animators.as_array_mut().ok_or("Invalid animators")?;
            let animator = list
                .iter_mut()
                .find(|a| a.get("id").and_then(pm_model::Value::as_str) == Some(id))
                .ok_or("Animator removed")?;
            pm_panel_inspector::text_animators::set_selector(animator, field, value)
                .map_err(|e| e.to_string())?;
            let mut patch = pm_model::Map::new();
            patch.insert("animators", animators);
            return Ok(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some("Edit Text Animator".into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Content(
                        pm_kernel::ContentCommand::Set {
                            layer_id: layer,
                            patch,
                            time,
                        },
                    )]),
                },
            ));
        }
        // A colour's hex and opacity are two halves of one value: writing one
        // keeps the other, on every selected layer.
        if let Some((address, _)) = self.handles.iter().find(|(_, h)| *h == handle) {
            if address.ends_with("#opacity") {
                let percent = value.as_f64().ok_or("Expected a number")?;
                return self
                    .adapter
                    .set_each(
                        model,
                        caller,
                        handle,
                        |old| match old.as_str().and_then(|old| colour::with_opacity(old, percent)) {
                            Some(next) => next.as_str().into(),
                            None => old.clone(),
                        },
                        time,
                    )
                    .map_err(|e| e.to_string());
            }
            if address.ends_with("#hex")
                && let Some(typed) = value.as_str().and_then(colour::typed)
            {
                return self
                    .adapter
                    .set_each(
                        model,
                        caller,
                        handle,
                        |old| {
                            colour::keeping_opacity(&typed, old.as_str().unwrap_or_default())
                                .as_str()
                                .into()
                        },
                        time,
                    )
                    .map_err(|e| e.to_string());
            }
        }
        // A variation axis may not be stored yet: set_axis creates it first.
        if let Some((id, _)) = self
            .handles
            .iter()
            .find(|(id, h)| *h == handle && id.starts_with("fontAxis."))
            && let Some(axis) = self.axes.get(id)
        {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            return model
                .set_axis(
                    caller,
                    &layer,
                    axis,
                    value.as_f64().ok_or("Expected a number")?,
                    time,
                    false,
                )
                .map_err(|e| e.to_string());
        }
        if self
            .handles
            .get("content.independentCorners")
            .is_some_and(|h| h == handle)
        {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            // Verify the selection/document lease before the multi-field command.
            self.adapter
                .read(model, handle, time)
                .map_err(|e| e.to_string())?;
            return model
                .independent_corners(
                    caller,
                    &layer,
                    value.as_bool().ok_or("Expected toggle")?,
                    time,
                )
                .map_err(|e| e.to_string());
        }
        if let Some(key) = self
            .handles
            .iter()
            .find(|(_, h)| *h == handle)
            .and_then(|(path, _)| path.strip_prefix("captions."))
        {
            let layer_id = model.primary().ok_or("No selected layer")?.to_owned();
            let published = model.published().clone();
            if model.selected_layers().len() != 1
                || published.selection.layers() != model.selected_layers()
            {
                return Err("The selection changed".into());
            }
            let value = super::data::wire(&value);
            let patch = pm_model::json::parse(&json!({ key: value }).to_string())
                .map_err(|e| e.to_string())?;
            let edit = pm_kernel::commands::captions::CaptionEdit::Style {
                style: patch,
                language: None,
            };
            return Ok(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some("Caption Style".into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::CaptionCommand::Edit { layer_id, edit }.into(),
                    ]),
                },
            ));
        }
        if self
            .handles
            .iter()
            .any(|(path, h)| h == handle && path.starts_with("expr."))
        {
            // The field holds the whole source; cleared, the expression goes.
            let source = value.as_str().ok_or("Expected text")?.trim().to_owned();
            return match self
                .adapter
                .action(
                    model,
                    caller,
                    handle,
                    V4Action::Expression((!source.is_empty()).then_some(source)),
                    time,
                )
                .map_err(|e| e.to_string())?
            {
                V4Plan::Request(request) => Ok(*request),
                V4Plan::Service(_) => Err("Expected an edit".into()),
            };
        }
        if self
            .handles
            .iter()
            .any(|(path, h)| h == handle && path == "25d.dof.enabled")
        {
            let layer = model.primary().ok_or("Choose a layer")?.to_owned();
            let on = value.as_bool().ok_or("Expected checkbox")?;
            let mut commands: Vec<pm_kernel::Command> = Vec::new();
            let mut set_blur = pm_kernel::commands::properties::SetProperty::new(
                &layer,
                "dofBlur",
                pm_model::Value::Number(if on { 35.0 } else { 0.0 }),
                time,
            );
            set_blur.preserve_hand_edits = false;
            set_blur.mark_intent = true;
            commands.push(pm_kernel::PropertyCommand::Set(set_blur).into());
            if on
                && model
                    .binding_state(&Binding::Property(PropertyId::new(&layer, "dofFocus")), time)
                    .is_err()
            {
                let mut set_focus = pm_kernel::commands::properties::SetProperty::new(
                    &layer,
                    "dofFocus",
                    pm_model::Value::Number(0.0),
                    time,
                );
                set_focus.preserve_hand_edits = false;
                set_focus.mark_intent = true;
                commands.push(pm_kernel::PropertyCommand::Set(set_focus).into());
            }
            return Ok(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some("Depth of Field".into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(commands),
                },
            ));
        }
        if let Some(control) = self
            .handles
            .iter()
            .find(|(_, h)| *h == handle)
            .and_then(|(path, _)| path.strip_prefix("3d."))
        {
            let published = model.published().clone();
            if (!control.starts_with("scene.") && model.selected_layers().len() != 1)
                || published.selection.layers() != model.selected_layers()
            {
                return Err("The selection changed".into());
            }
            if control == "extrude.surface" {
                let layer = model.primary().ok_or("Choose a layer")?;
                let surface = value.as_str().filter(|surface| {
                    pm_panel_studio3d::extrude::SURFACE_LABELS.iter().any(|(name, _)| name == surface)
                }).ok_or("Choose an extrusion surface")?;
                return Ok(Request::new(caller, pm_kernel::SelectionCall::Channel(
                    Some(format!("studioSurface:{surface}:{layer}")),
                ).user()));
            }
            let value = super::data::wire(&value);
            let (label, commands) = if let Some((key, field)) = control
                .strip_prefix("part.")
                .and_then(|part| part.split_once('.'))
                && let Some(name) = self.part_names.get(key)
                && pm_scene3d::part_material::TRANSFORM_FIELDS
                    .iter()
                    .any(|(axis, _)| *axis == field)
            {
                pm_panel_studio3d::properties::part_control(
                    &published, time, key, field, name, value,
                )
            } else {
                pm_panel_studio3d::properties::command(&published, time, control, value)
            }
            .map_err(|e| e.to_string())?;
            return Ok(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(label),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(commands),
                },
            ));
        }
        self.adapter
            .set(model, caller, handle, &[value], time)
            .map_err(|e| e.to_string())
    }
    fn parts_layer<'a>(&self, model: &'a Inspector) -> Result<&'a str, String> {
        let [layer] = model.selected_layers() else {
            return Err("Choose one model".into());
        };
        if self.part_names.is_empty()
            || self.selection != model.selected_layers()
            || self.document != Some(model.document_id())
            || model.published().selection.layers() != model.selected_layers()
        {
            return Err("The selection changed".into());
        }
        Ok(layer)
    }

    /// Commit one handle drag as one edit. Only write changed coordinates so
    /// the untouched handle never gains a keyframe at the playhead.
    fn stagger_curve(
        &self,
        model: &mut Inspector,
        caller: Caller,
        intent: &Value,
        time: f64,
    ) -> Result<Option<Request>, String> {
        let row = intent["row"].as_str().ok_or("Missing easing row")?;
        let id = row.strip_prefix("animator.").and_then(|r| r.strip_suffix(".easing"))
            .ok_or("Invalid easing row")?;
        let layer = model.primary().ok_or("No selected layer")?.to_owned();
        if model.selected_layers().len() != 1 || !model.editable(&layer)
            || self.document != Some(model.document_id()) || self.selection != model.selected_layers()
            || self.handles.get(row).map(String::as_str) != Some(intent["handle"].as_str().ok_or("Missing curve binding")?)
        {
            return Err("The selected animator changed or is locked".into());
        }
        let record = model.layer(&layer).map_err(|e| e.to_string())?;
        let active = record.get("d").and_then(|d| d.get("animators"))
            .and_then(pm_model::Value::as_array).into_iter().flatten().any(|a| {
                let field = |key: &str| a.get(key).and_then(pm_model::Value::as_str);
                field("id") == Some(id) && field("mode") == Some("stagger")
                    && field("easing") == Some("customBezier")
            });
        if !active {
            return Err("Select Custom Bézier first".into());
        }
        let curve: [f64; 4] = serde_json::from_value(intent["curve"].clone())
            .map_err(|_| "Expected four curve coordinates")?;
        let mut bindings = Vec::new();
        let mut values = Vec::new();
        for (spec, value) in pm_eval::text_anim::BEZIER_CONTROLS.iter().zip(curve) {
            let path = format!("ta.{id}.{}", spec.key);
            let binding = Binding::Property(PropertyId::new(&layer, &path));
            let state = model.binding_state(&binding, time).map_err(|e| e.to_string())?;
            let value = value.clamp(spec.min, spec.max);
            if state.value.as_f64() != Some(value) {
                bindings.push(binding);
                values.push(pm_model::Value::Number(value));
            }
        }
        if bindings.is_empty() {
            return Ok(None);
        }
        model.set_many(caller, &bindings, &values, time).map(Some).map_err(|e| e.to_string())
    }

    pub fn intent(
        &mut self,
        model: &mut Inspector,
        caller: Caller,
        intent: &Value,
        time: f64,
    ) -> Result<Option<Request>, String> {
        if matches!(intent["type"].as_str(), Some("copy-settings" | "paste-settings")) {
            return self.transfer_settings(model, caller, intent, time);
        }
        if intent["type"] == "row-action" && intent["action"] == "toggle-smart-control" {
            return self.toggle_control(model, caller, intent).map(Some);
        }
        if intent["type"] == "stagger-curve" {
            return self.stagger_curve(model, caller, intent, time);
        }
        if intent["type"] == "vector-action" {
            return self.vector_intent(model, caller, intent, time);
        }
        if intent["type"] == "key" && let Some(row) = intent["row"].as_str() {
            let point = row.strip_prefix("vector-path.position.");
            if row == "vector-point.position" || point.is_some() {
                return self.key_vector_points(model, caller, time, point).map(Some);
            }
        }
        if (intent["type"] == "key" && intent["removeAnimation"] != true
            || intent["action"] == "add-key")
            && let Some(address) = intent["row"].as_str().filter(|row| row.ends_with(".path"))
            && let Some(request) = self.key_legacy_vector_path(model, caller, address, time)?
        {
            return Ok(Some(request));
        }
        if let Some(row) = intent["row"].as_str()
            && let Some(default) = self.vector_defaults.get(row)
            && (intent["type"] == "key" || intent["action"] == "add-key")
        {
            if intent["removeAnimation"] == true {
                return Ok(None);
            }
            return self.key_vector_default(model, caller, row, default, time).map(Some);
        }
        if intent["type"] == "set-value"
            && let Some(row) = intent["row"].as_str()
            && let Some(response) = self.vector_view_value(model, row, &intent["value"])?
        {
            return Ok(response);
        }
        if intent["type"] == "drop-effect" {
            let target = intent["target"].as_str().ok_or("Effect target")?;
            if model.primary() != Some(target) {
                return Err("Effect target selection changed".into());
            }
            let definition = intent["effect"].as_str().ok_or("Effect definition")?;
            return model
                .add_effect_at(caller, target, definition, time)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        if intent["type"] == "add-animator" || intent["type"] == "remove-animator" {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let request = if intent["type"] == "add-animator" {
                let size = model
                    .binding_state(
                        &Binding::Content {
                            layer: layer.clone(),
                            field: "size".into(),
                        },
                        time,
                    )
                    .ok()
                    .and_then(|state| state.value.as_f64())
                    .unwrap_or(0.);
                let preset = intent["preset"].as_str().ok_or("Animator preset")?;
                model.add_text_animator(caller, &layer, preset, size)
            } else {
                let id = intent["animator"].as_str().ok_or("Text animator")?;
                model.remove_text_animator(caller, &layer, id)
            };
            return request.map(Some).map_err(|e| e.to_string());
        }
        if intent["type"] == "add-animator-property" {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let animator_id = intent["animator"].as_str().ok_or("Text animator")?;
            let item = intent["item"].as_str().ok_or("Animator property")?;
            let (key, default_value) = if let Some(prop_key) = item.strip_prefix("prop:") {
                if let Some(spec) =
                    pm_panel_inspector::text_animators::animator_property_spec(prop_key)
                {
                    let val = match spec.kind {
                        pm_panel_inspector::text_animators::AnimatorPropertyKind::Number(n) => {
                            pm_model::Value::Number(n)
                        }
                        pm_panel_inspector::text_animators::AnimatorPropertyKind::Color => {
                            let current = model
                                .binding_state(
                                    &Binding::Content {
                                        layer: layer.clone(),
                                        field: "color".into(),
                                    },
                                    time,
                                )
                                .ok()
                                .and_then(|s| s.value.as_str().map(str::to_owned))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| "#FFFFFF".into());
                            pm_model::Value::from(current.as_str())
                        }
                    };
                    (prop_key.to_owned(), val)
                } else if let Some(tag) = prop_key.strip_prefix("fontAxis.") {
                    let source = model.layer_node(&layer).map_err(|e| e.to_string())?;
                    let family = source
                        .get("d")
                        .and_then(|d| d.get("font"))
                        .and_then(node_string)
                        .unwrap_or_default()
                        .to_owned();
                    let facts = self.font_facts(model, &family);
                    let current = model
                        .font_axes(&layer, &facts, time)
                        .ok()
                        .and_then(|axes| {
                            axes.into_iter()
                                .find(|a| a.axis.tag == tag)
                                .and_then(|a| a.value.as_f64())
                        })
                        .unwrap_or(if tag == "wght" { 400.0 } else { 0.0 });
                    (prop_key.to_owned(), pm_model::Value::Number(current))
                } else {
                    return Err(format!("Unknown animator property: {prop_key}"));
                }
            } else if let Some(rest) = item.strip_prefix("fx:") {
                let (fx_id, param_key) = rest
                    .split_once(':')
                    .filter(|(a, b)| !a.is_empty() && !b.is_empty())
                    .ok_or("Invalid effect control")?;
                let current = model
                    .binding_state(
                        &Binding::Property(PropertyId::new(&layer, format!("{fx_id}.{param_key}"))),
                        time,
                    )
                    .ok()
                    .map(|s| s.value)
                    .or_else(|| {
                        model
                            .effect_parameters(&layer, fx_id)
                            .ok()
                            .and_then(|params| {
                                params
                                    .into_iter()
                                    .find(|(_, p)| p.key == param_key)
                                    .map(|(_, p)| p.default)
                            })
                    })
                    .unwrap_or(pm_model::Value::Number(0.0));
                (format!("fx.{fx_id}.{param_key}"), current)
            } else {
                return Err(format!("Unknown animator add item: {item}"));
            };
            return model
                .add_text_animator_property(caller, &layer, animator_id, &key, default_value)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        if intent["type"] == "row-action" && intent["action"] == "remove-animator-property" {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let row = intent["row"].as_str().ok_or("Animator property row")?;
            let (animator_id, key) = row
                .strip_prefix("ta.")
                .and_then(|rest| rest.split_once('.'))
                .ok_or("Invalid animator property row")?;
            return model
                .remove_text_animator_property(caller, &layer, animator_id, key)
                .map(Some)
                .map_err(|e| e.to_string());
        }
        if intent["type"] == "audio-action" {
            return self.audio_intent(model, caller, intent, time).map(Some);
        }
        if (intent["type"] == "section-action" && intent["action"] == "mask")
            || intent["type"] == "remove-mask"
        {
            use pm_kernel::commands::masks::{MaskCommand, MaskShape};
            let layer_id = model.primary().ok_or("No selected layer")?.to_owned();
            let (label, command) = if intent["type"] == "remove-mask" {
                let mask = intent["mask"].as_str().ok_or("Mask")?;
                (
                    "Remove Mask",
                    MaskCommand::Remove {
                        layer_id,
                        mask_ids: vec![mask.into()],
                    },
                )
            } else {
                (
                    "Add Mask",
                    MaskCommand::Add {
                        layer_id,
                        mask_id: pm_kernel::new_id("K"),
                        shape: MaskShape::Rect,
                    },
                )
            };
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(label.into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![command.into()]),
                },
            )));
        }
        if intent["type"] == "section-action" && intent["action"] == "set-up-studio" {
            let (label, commands) =
                pm_panel_studio3d::properties::set_up_studio(model.published(), time)
                    .map_err(|e| e.to_string())?;
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(label),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(commands),
                },
            )));
        }
        if intent["type"] == "section-action"
            && let Some((mode, label)) = match intent["action"].as_str() {
                Some("time-remap") => Some((RetimeMode::Remap, "Enable Time Remapping")),
                Some("freeze-frame") => Some((RetimeMode::Freeze, "Freeze Frame")),
                Some("reverse") => Some((RetimeMode::Reverse, "Time-Reverse Layer")),
                _ => None,
            }
        {
            // The selected video and pre-comp layers, as the Layer menu's rows.
            let layer_ids: Vec<String> = model
                .selected_layers()
                .iter()
                .filter(|id| {
                    model.editable(id)
                        && model.layer(id).ok().is_some_and(|l| {
                            matches!(
                                l.get("type").and_then(pm_model::Value::as_str),
                                Some("video" | "precomp")
                            )
                        })
                })
                .cloned()
                .collect();
            if layer_ids.is_empty() {
                return Err("Select a video or pre-comp layer".into());
            }
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(label.into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        TimingCommand::Retime {
                            layer_ids,
                            mode,
                            time,
                        }
                        .into(),
                    ]),
                },
            )));
        }
        if intent["type"] == "section-action" && intent["action"] == "remove-transition" {
            let slot = intent["section"]
                .as_str()
                .and_then(|s| s.strip_prefix("transition-"))
                .ok_or("Transition section")?;
            let (_, _, edge) = TRANSITION_EDGES
                .into_iter()
                .find(|(_, s, _)| *s == slot)
                .ok_or("Transition section")?;
            let layer_id = model.primary().ok_or("No selected layer")?.to_owned();
            if !model.editable(&layer_id) {
                return Err("The layer is locked".into());
            }
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some("Remove Transition".into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![
                        pm_kernel::commands::effects::EffectCommand::SetTransition {
                            layer_id,
                            edge,
                            transition: None,
                        }
                        .into(),
                    ]),
                },
            )));
        }
        if intent["type"] == "section-action" && intent["action"] == "refresh-fonts" {
            // Fonts installed since are read again on the next publication.
            #[cfg(target_os = "linux")]
            pm_text::system_fonts::changed();
            self.fonts.clear();
            return Ok(None);
        }
        if intent["type"] == "section-action" && intent["action"] == "use-this-font" {
            // The project keeps this Mac's version from its next save on.
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let layer = model.layer_node(&layer).map_err(|e| e.to_string())?;
            let family = layer.get("d").and_then(|d| d.get("font")).and_then(node_string);
            if let (Some(fonts), Some(family)) = (&self.project_fonts, family) {
                fonts.0.accept(model.document_id(), family);
            }
            return Ok(None);
        }
        if intent["type"] == "section-action" && intent["action"] == "reset-transform" {
            return model.reset_transform(caller, time).map(Some).map_err(|e| e.to_string());
        }
        if intent["type"] == "section-action" && intent["action"] == "release-precomp" {
            let layer_id = model.primary().ok_or("No selected layer")?.to_owned();
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some("Release Pre-comp".into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Comp(
                        pm_kernel::commands::comps::CompCommand::ReleasePrecomp { layer_id },
                    )]),
                },
            )));
        }
        if intent["type"] == "section-action"
            && let Some(fit) = match intent["action"].as_str() {
                Some("fit-frame") => Some(FrameFit::Fit),
                Some("fill-frame") => Some(FrameFit::Fill),
                Some("centre-frame") => Some(FrameFit::Centre),
                _ => None,
            }
        {
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(fit.label().into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Transform(
                        pm_kernel::TransformCommand::Frame {
                            layer_ids: model.selected_layers().to_vec(),
                            fit,
                            time,
                        },
                    )]),
                },
            )));
        }
        if intent["type"] == "anchor-preset" {
            use pm_kernel::commands::transform::{AnchorAlignment, TransformCommand};
            let axis = |key: &str| match intent[key].as_u64() {
                Some(0) => Ok(AnchorAlignment::Start),
                Some(1) => Ok(AnchorAlignment::Center),
                Some(2) => Ok(AnchorAlignment::End),
                _ => Err("Invalid anchor preset"),
            };
            let command = TransformCommand::SetAnchor {
                layer_ids: model.selected_layers().to_vec(),
                x: axis("x")?,
                y: axis("y")?,
                time,
            };
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(command.label()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![command.into()]),
                },
            )));
        }
        if intent["type"] == "align" {
            use pm_kernel::commands::transform::{AlignMode, TransformCommand};
            let mode = match intent["alignment"].as_str() {
                Some("left") => AlignMode::Left,
                Some("hcenter") => AlignMode::HorizontalCenter,
                Some("right") => AlignMode::Right,
                Some("top") => AlignMode::Top,
                Some("vcenter") => AlignMode::VerticalCenter,
                Some("bottom") => AlignMode::Bottom,
                _ => return Err("Unknown alignment".into()),
            };
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(mode.label().into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Transform(
                        TransformCommand::Align {
                            layer_ids: model.selected_layers().to_vec(),
                            mode,
                            time,
                        },
                    )]),
                },
            )));
        }
        if intent["type"] == "flip" {
            // The picture mirrored about its anchor: only that axis's scale
            // changes, whether or not the two are locked together.
            let (path, label) = match intent["axis"].as_str() {
                Some("horizontal") => ("scale.x", "Flip Horizontal"),
                Some("vertical") => ("scale.y", "Flip Vertical"),
                _ => return Err("Unknown flip".into()),
            };
            let mut commands: Vec<pm_kernel::Command> = vec![];
            for layer in model.selected_layers().to_vec() {
                if !model.editable(&layer) {
                    continue;
                }
                let binding = Binding::Property(PropertyId::new(&layer, path));
                let Ok(state) = model.binding_state(&binding, time) else {
                    continue;
                };
                let Some(scale) = state.value.as_f64() else {
                    continue;
                };
                let set = pm_kernel::commands::properties::SetProperty::new(&layer, path, pm_model::Value::Number(-scale), time);
                commands.push(pm_kernel::PropertyCommand::Set(set).into());
            }
            if commands.is_empty() {
                return Err("Locked layers can’t be edited.".into());
            }
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(label.into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(commands),
                },
            )));
        }
        if intent["type"] == "distribute" {
            use pm_kernel::commands::transform::{Spread, TransformCommand};
            let spread = match intent["axis"].as_str() {
                Some("horizontal") => Spread::HorizontalSpace,
                Some("vertical") => Spread::VerticalSpace,
                _ => return Err("Unknown distribution".into()),
            };
            if model.selected_layers().len() < 3 {
                return Err("Select three or more layers to distribute".into());
            }
            return Ok(Some(Request::new(
                caller,
                pm_kernel::Call::Transact {
                    label: Some(spread.label().into()),
                    expected_revision: Some(model.revision()),
                    body: pm_kernel::WriteBody::Commands(vec![pm_kernel::Command::Transform(
                        TransformCommand::Distribute {
                            layer_ids: model.selected_layers().to_vec(),
                            spread,
                            time,
                        },
                    )]),
                },
            )));
        }
        let row = intent["row"].as_str().unwrap_or("");
        let group_channels = self.row_channels.get(row).cloned();
        let path = group_channels
            .as_ref()
            .and_then(|channels| channels.first().map(String::as_str))
            .unwrap_or(match row {
                "position" => "position.x",
                "scale" => "scale.x",
                "anchor" => "anchor.x",
                "orientation" => "orientation.x",
                "rotation3d" => "rotation.x",
                _ => row,
            });
        // The rows as they are now, for a panel that draws its own
        // (`powermove/live`): the reply is the snapshot.
        if intent["type"] == "read" {
            return Ok(None);
        }
        if intent["type"] == "collapse" {
            self.collapsed.insert(
                intent["section"].as_str().ok_or("section")?.into(),
                intent["collapsed"].as_bool().ok_or("collapsed")?,
            );
            return Ok(None);
        }
        if intent["type"] == "set-value"
            && let Some((key, field)) = row.strip_prefix("3d.organize.").and_then(|p| p.split_once('.'))
        {
            let layer = self.parts_layer(model)?;
            if !pm_panel_studio3d::properties::active_part(&model.published().selection)
                .is_some_and(|(id, selected)| id == layer && selected == key)
            {
                return Err("Choose the selected part".into());
            }
            let layout = self.part_asset.as_ref().and_then(|id| self.part_layouts.get_mut(id))
                .ok_or("Choose a model")?;
            layout.edit(key, field, &intent["value"])?;
            return Ok(None);
        }
        if intent["type"] == "set-value" && row == "3d.part.select" {
            let layer = self.parts_layer(model)?;
            let key = match intent.get("value") {
                Some(Value::Null) => None,
                Some(Value::String(key)) if self.part_names.contains_key(key) => Some(key.as_str()),
                _ => return Err("Choose a model part".into()),
            };
            return pm_panel_studio3d::properties::select_part(layer, key)
                .map(|selection| Some(Request::new(caller, selection.user())))
                .map_err(|error| error.to_string());
        }
        if let Some((key, field)) = row.strip_prefix("3d.part.").and_then(|p| p.split_once('.')) {
            let p = model.published();
            let active = pm_panel_studio3d::properties::active_part(&p.selection)
                .is_some_and(|(_, selected)| selected == key);
            if intent["type"] == "set-value" && matches!(field, "visible" | "reset") {
                let layer = self.parts_layer(model)?;
                let name = self.part_names.get(key).ok_or("Choose a model part")?;
                if !model.editable(layer) || (field == "reset" && !active) {
                    return Err("Choose an editable model part".into());
                }
                let value = intent.get("value").ok_or("Expected a model part value")?;
                let (label, commands) = pm_panel_studio3d::properties::part_control(
                    p,
                    time,
                    key,
                    field,
                    name,
                    value.clone(),
                )
                .map_err(|error| error.to_string())?;
                return Ok(Some(Request::new(
                    caller,
                    pm_kernel::Call::Transact {
                        label: Some(label),
                        expected_revision: Some(model.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                )));
            }
            if let Some(&(_, label, fields, _, _)) =
                PART_TRANSFORMS.iter().find(|spec| spec.0 == field)
                && (intent["type"] == "key"
                    || matches!(
                        intent["action"].as_str(),
                        Some("add-key" | "remove-animation")
                    ))
            {
                let layer = self.parts_layer(model)?.to_owned();
                let name = self.part_names.get(key).ok_or("Choose a model part")?;
                if !model.editable(&layer) || !active {
                    return Err("Choose an editable model part".into());
                }
                let states: Vec<_> = fields
                    .iter()
                    .map(|field| {
                        let binding =
                            Binding::Property(PropertyId::new(&layer, format!("pt.{key}.{field}")));
                        model.binding_state(&binding, time).ok()
                    })
                    .collect();
                let clear =
                    intent["removeAnimation"] == true || intent["action"] == "remove-animation";
                let remove = intent["type"] == "key"
                    && states
                        .iter()
                        .all(|s| s.as_ref().is_some_and(|s| s.key_at_playhead));
                let label = format!(
                    "{} {label}",
                    if clear {
                        "Remove animation for"
                    } else if remove {
                        "Remove keyframe for"
                    } else {
                        "Add keyframe for"
                    }
                );
                let mut commands = pm_panel_studio3d::properties::part_commands(
                    model.published(),
                    time,
                    &layer,
                    key,
                    name,
                    &json!({}),
                )
                .map_err(|error| error.to_string())?;
                for (&field, state) in fields.iter().zip(states) {
                    let layer_id = layer.clone();
                    let channel = format!("pt.{key}.{field}");
                    let key_id = pm_kernel::new_id("kf");
                    let command = if clear {
                        pm_kernel::KeyframeCommand::ClearAll {
                            layer_id,
                            channel,
                            time,
                        }
                    } else if remove {
                        pm_kernel::KeyframeCommand::Toggle {
                            layer_id,
                            channel,
                            time,
                            key_id,
                            value: None,
                        }
                    } else {
                        pm_kernel::KeyframeCommand::Add {
                            layer_id,
                            channel,
                            time,
                            key_id,
                            value: state.map(|s| s.value),
                        }
                    };
                    commands.push(command.into());
                }
                return Ok(Some(Request::new(
                    caller,
                    pm_kernel::Call::Transact {
                        label: Some(label),
                        expected_revision: Some(model.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                )));
            }
        }
        // Unstored Part Material rows (`3d.part.<slot>.<prop>`) materialize
        // their sparse `mi.<slot>.<prop>` channel and insert their first key in
        // a single undoable transaction when keyed from the diamond or menu.
        if let Some((idx_str, prop)) = row
            .strip_prefix("3d.part.")
            .and_then(|rest| rest.split_once('.'))
            && let Ok(index) = idx_str.parse::<u64>()
            && let Some(&(_, label, range, _)) = PART_MATERIAL_FIELDS
                .iter()
                .find(|spec| spec.0 == prop)
            && (intent["type"] == "key"
                || matches!(
                    intent["action"].as_str(),
                    Some("add-key" | "remove-animation" | "reset")
                ))
        {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let record = super::data::wire(&model.layer(&layer).map_err(|e| e.to_string())?);
            let object = &record["d"]["data"]["object"];
            let stored = object["sourceMaterialProperties"][idx_str]
                .get(prop)
                .is_some();
            if !stored {
                if !model.editable(&layer) {
                    return Err("Locked layers can’t be edited.".into());
                }
                let clear_or_reset = intent["removeAnimation"] == true
                    || matches!(intent["action"].as_str(), Some("remove-animation" | "reset"));
                if clear_or_reset {
                    return Ok(None);
                }
                let asset = object["source"]["assetId"].as_str();
                let slot = asset
                    .and_then(|id| self.slots.get(id))
                    .and_then(|slots| slots.iter().find(|s| s["index"].as_u64() == Some(index)));
                let default_value = part_material_default(object, slot, prop, range);
                let default_model = super::data::model(&default_value)?;
                let (_, mut commands) = pm_panel_studio3d::properties::command(
                    model.published(),
                    time,
                    &format!("part.{index}.{prop}"),
                    default_value,
                )
                .map_err(|e| e.to_string())?;
                let channel = format!("mi.{index}.{prop}");
                commands.push(
                    pm_kernel::KeyframeCommand::Add {
                        layer_id: layer.clone(),
                        channel: channel.clone(),
                        time,
                        key_id: pm_kernel::new_id("kf"),
                        value: Some(default_model),
                    }
                    .into(),
                );
                self.commands
                    .push(("timeline.focusGraph".into(), vec![json!(layer), json!(channel)]));
                return Ok(Some(Request::new(
                    caller,
                    pm_kernel::Call::Transact {
                        label: Some(format!("Add keyframe for {label}")),
                        expected_revision: Some(model.revision()),
                        body: pm_kernel::WriteBody::Commands(commands),
                    },
                )));
            }
        }
        // Part material and extrusion surface rows kept under their initial
        // 3d.part.* / 3d.extrude.* row id after their first edit still expose
        // keyframe/expression actions via their underlying mi.* / ms.* channel.
        let synthetic_channel = row
            .strip_prefix("3d.part.")
            .and_then(|rest| rest.split_once('.'))
            .filter(|(idx, prop)| {
                idx.parse::<u64>().is_ok()
                    && pm_scene3d::part_material::PROPERTIES.contains(prop)
            })
            .map(|(idx, prop)| format!("mi.{idx}.{prop}"))
            .or_else(|| {
                row.strip_prefix("3d.extrude.")
                    .and_then(|rest| rest.split_once('.'))
                    .filter(|(surf, prop)| {
                        matches!(*surf, "front" | "bevel" | "side" | "back")
                            && matches!(
                                *prop,
                                "color"
                                    | "roughness"
                                    | "metallic"
                                    | "opacity"
                                    | "emissionColor"
                                    | "emissionIntensity"
                            )
                    })
                    .map(|(surf, prop)| format!("ms.{surf}.{prop}"))
            });
        let handle = self.handles.get(path).ok_or("Unknown property row")?;
        if intent["type"] == "row-action" && intent["action"] == "pick-focus" {
            let targets = self.adapter.targets(model, handle).map_err(|e| e.to_string())?;
            let [target] = targets.as_slice() else {
                return Err("Select one unlocked camera to pick focus.".into());
            };
            if row != "camera.focusDistance" || target.path != row
                || model.selected_layers().len() != 1 || model.primary() != Some(target.layer.as_str())
            {
                return Err("Select one camera to pick focus.".into());
            }
            self.commands.push(("properties.pickFocus".into(), vec![json!(target.layer)]));
            return Ok(None);
        }
        if intent["type"] == "set-value" {
            let value =
                pm_model::json::parse(&intent["value"].to_string()).map_err(|e| e.to_string())?;
            return self.write(model, caller, handle, value, time).map(Some);
        }
        if self.selected_characters(model).is_some() && characters::field(row).is_some() {
            // A character control must never invoke a layer keyframe or reset action.
            if intent["action"] == "reset" {
                let base = self.adapter.read(model, handle, time).ok()
                    .and_then(|states| states.into_iter().next()).map(|s| s.value)
                    .filter(|v| *v != pm_model::Value::Null)
                    .or_else(|| self.axes.get(row).map(|axis| axis.default.into()));
                if let Some(value) = base {
                    return self.write(model, caller, handle, value, time).map(Some);
                }
            }
            return Ok(None);
        }
        let mut reset_value = None;
        if intent["type"] == "row-action" && intent["action"] == "reset" {
            let channel = synthetic_channel.as_deref().unwrap_or(path);
            if self.vector_defaults.contains_key(channel) {
                // Unauthored vector style fields already inherit their defaults.
                return Ok(None);
            }
            if let Some(value) = self.reset_value(model, channel)? {
                // An untouched surface field has no channel to clear. Only
                // materialize it if the creation preset differs from inheritance.
                if let Some((side, name)) = channel.strip_prefix("ms.").and_then(|s| s.split_once('.')) {
                    let layer = model.primary().ok_or("No selected layer")?;
                    let record = studio_record(model.layer_node(layer).map_err(|e| e.to_string())?);
                    if !pm_panel_studio3d::extrude::has_override(&record, side, name) {
                        if pm_panel_studio3d::extrude::surface_value(&record, side, name) == value {
                            return Ok(None);
                        }
                        return self.write(model, caller, handle, super::data::model(&value)?, time).map(Some);
                    }
                }
                let value = super::data::model(&value)?;
                // Selectors and switches are typed controls, not keyframe channels.
                if channel.starts_with("3d.") || channel == "25d.dof.enabled" {
                    return self.write(model, caller, handle, value, time).map(Some);
                }
                reset_value = Some(value);
            }
        }
        let group;
        let has_group = group_channels.as_ref().is_some_and(|c| c.len() > 1)
            || synthetic_channel.is_some();
        let handle = if let Some(channels) = group_channels.as_ref().filter(|c| c.len() > 1) {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            group = self
                .adapter
                .register(
                    model,
                    channels
                        .iter()
                        .map(|channel| Binding::Property(PropertyId::new(&layer, channel)))
                        .collect(),
                )
                .map_err(|e| e.to_string())?;
            &group
        } else if let Some(channel) = synthetic_channel.as_deref() {
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            group = self
                .adapter
                .register(
                    model,
                    vec![Binding::Property(PropertyId::new(&layer, channel))],
                )
                .map_err(|e| e.to_string())?;
            &group
        } else {
            handle
        };
        if intent["type"] == "row-action" && intent["action"] == "edit-expression" {
            // The sheet is the app's: it gets what it edits and where it
            // applies (every channel of the row, on each selected layer).
            let targets = self.adapter.targets(model, handle);
            let source = self
                .adapter
                .read(model, handle, time)
                .map(|states| states.into_iter().find_map(|s| s.expression));
            if has_group {
                self.adapter.dispose(handle);
            }
            let targets = targets.map_err(|e| e.to_string())?;
            if targets.is_empty() {
                return Err("Locked layers can’t be edited.".into());
            }
            let layer = model.primary().ok_or("No selected layer")?.to_owned();
            let name = model
                .layer(&layer)
                .ok()
                .and_then(|l| {
                    l.get("name")
                        .and_then(pm_model::Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let label = self.labels.get(row).map_or(row, String::as_str);
            self.commands.push((
                "properties.expression".into(),
                vec![json!({
                    "document": model.document_id(),
                    "layer": name,
                    "layers": model.selected_layers().len(),
                    "property": label,
                    "source": source.map_err(|e| e.to_string())?,
                    "targets": targets.iter().map(|id| json!([id.layer, id.path])).collect::<Vec<_>>(),
                })],
            ));
            return Ok(None);
        }
        if intent["type"] == "row-action" && intent["action"] == "show-graph"
            && row.ends_with(".path")
            && matches!(row.split_once('.'), Some(("g" | "mp", _)))
        {
            return self.show_vector_easing(model, caller, row, time).map(Some);
        }
        let action = if intent["type"] == "key" {
            if intent["removeAnimation"] == true {
                V4Action::RemoveAnimation
            } else {
                V4Action::Diamond
            }
        } else {
            match intent["action"].as_str() {
                Some("add-key") => V4Action::AddKey,
                Some("remove-animation") => V4Action::RemoveAnimation,
                Some("reset") => V4Action::Reset(reset_value),
                Some("remove-expression") => V4Action::Expression(None),
                Some("link") => V4Action::LinkScale,
                Some("separate-dimensions") => V4Action::SeparateDimensions,
                Some(action) if action.starts_with("ease:") => V4Action::Ease(action[5..].into()),
                Some("show-graph") => V4Action::ShowGraph,
                _ => return Err("Unknown property action".into()),
            }
        };
        // v1's ChannelRow focused the Timeline's graph on a property pressed
        // in Properties: keyed from its diamond, the graph plots it (it fell
        // back to the layer's first animated property, often Opacity).
        let keyed = matches!(action, V4Action::Diamond | V4Action::AddKey);
        let result = self.adapter.action(model, caller, handle, action, time);
        if keyed && result.is_ok() && row.starts_with("smart:") {
            // Focus the actual child channel without selecting or expanding it.
            if let Some(target) = self
                .adapter
                .targets(model, handle)
                .map_err(|e| e.to_string())?
                .first()
            {
                self.commands.push((
                    "timeline.focusGraph".into(),
                    vec![json!(target.layer), json!(target.path)],
                ));
            }
        } else if keyed
            && result.is_ok()
            && let Some(layer) = model.primary()
        {
            let focus_path = if row == "content.weight" {
                model.weight_path(layer)
            } else {
                synthetic_channel.as_deref().unwrap_or(path)
            };
            self.commands
                .push(("timeline.focusGraph".into(), vec![json!(layer), json!(focus_path)]));
        }
        if has_group {
            self.adapter.dispose(handle);
        }
        match result.map_err(|e| e.to_string())? {
            V4Plan::Request(request) => Ok(Some(*request)),
            V4Plan::Service(intents) => {
                // Show in Graph Editor: the Timeline's graph, on this property.
                use pm_panel_inspector::ServiceIntent;
                let mut shown = None;
                let mut keys = vec![];
                for intent in intents {
                    match intent {
                        ServiceIntent::OpenGraph(id) | ServiceIntent::FocusGraph(id) => {
                            shown = Some(id)
                        }
                        ServiceIntent::Reveal(ids) => {
                            keys = ids.into_iter().map(|id| id.path).collect()
                        }
                        _ => {}
                    }
                }
                let id = shown.ok_or("No property to show")?;
                self.commands.push((
                    "timeline.showGraph".into(),
                    vec![json!(id.layer), json!(id.path), json!(keys)],
                ));
                Ok(None)
            }
        }
    }
}

/// Points on the EQ's response curve, and the dB its graph spans each way.
const AUDIO_CURVE_POINTS: usize = 96;
const AUDIO_CURVE_DB: f64 = 18.;

/// Add Audio Effect: every audio effect under its group's heading.
fn audio_menu() -> Value {
    let defs = pm_fx_defs::audio::definitions();
    let mut menu = vec![];
    let mut group = "";
    for def in &defs {
        let g = def.metadata.get("audioGroup").and_then(Value::as_str).unwrap_or("");
        if g != group {
            if !menu.is_empty() {
                menu.push(json!({"separator":true}));
            }
            menu.push(json!({"header":true,"label":g}));
            group = g;
        }
        menu.push(json!({"id":def.id,"label":def.label}));
    }
    json!(menu)
}

/// A family's variation facts from the installed fonts (`inspectFont`).
fn font_facts(
    family: &str,
    carried: Option<(&pm_kernel::project_fonts::SharedProjectFonts, u64)>,
) -> pm_panel_inspector::content::FontFacts {
    let installed = (!family.is_empty())
        .then(|| {
            let axes = carried.and_then(|(fonts, document)| fonts.0.axes(document, family));
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let axes = axes.or_else(|| pm_text::registry::installed_family_axes(family));
            axes
        })
        .flatten();
    pm_panel_inspector::content::FontFacts {
        readable: installed.is_some(),
        axes: installed
            .unwrap_or_default()
            .into_iter()
            .map(|a| pm_panel_inspector::content::FontAxis {
                tag: String::from_utf8_lossy(&a.tag.to_be_bytes()).into_owned(),
                default: a.default as f64,
                min: Some(a.min as f64),
                max: Some(a.max as f64),
            })
            .collect(),
        faces: vec![],
    }
}
/// The model's names for a choice, as its menu says them.
fn titled(names: &[&str]) -> Value {
    json!(
        names
            .iter()
            .map(|name| {
                let label = match *name {
                    "rect" => "Rectangle".into(),
                    "softlight" => "Soft Light".into(),
                    _ => name[..1].to_uppercase() + &name[1..],
                };
                json!({"v": name, "label": label})
            })
            .collect::<Vec<_>>()
    )
}
/// The registered axes by name (OpenType); custom axes keep their tag.
fn axis_label(tag: &str) -> String {
    match tag {
        "wght" => "Weight",
        "wdth" => "Width",
        "slnt" => "Slant",
        "ital" => "Italic",
        "opsz" => "Optical Size",
        _ => tag,
    }
    .to_owned()
}

/// What a Studio layer is, in the header (`Key · Softbox`, `World · Sky`).
fn studio_label(
    role: pm_panel_studio3d::properties::Role,
    env: Option<&str>,
    data: &Value,
) -> &'static str {
    use pm_panel_studio3d::properties::Role;
    match (role, env) {
        (_, Some("world")) => "Sky",
        (_, Some("fog")) => "Fog Volume",
        (_, Some("terrain")) => "Terrain",
        (_, Some("scatter")) => "Scatter",
        (Role::Object, _) => {
            if data["object"]["source"].get("code").is_some() {
                "3D Code"
            } else if data["object"]["source"].get("nature").is_some() {
                "Nature"
            } else if data["object"]["source"].get("assetId").is_some() {
                "3D Model"
            } else {
                "3D Shape"
            }
        }
        (Role::Light, _) => match data["light"]["type"].as_str() {
            Some("area") => "Softbox",
            Some("spot") => "Spotlight",
            Some("point") => "Bulb",
            _ => "Sun",
        },
        (Role::Camera, _) => "Camera",
    }
}

/// A layer the viewer couldn't draw, in the inline Error grammar: what
/// happened and the fix in one sentence. Raw engine text stays in the Error Log.
fn failure_copy(reason: &str, studio: bool) -> String {
    let r = reason.to_ascii_lowercase();
    if r.contains("offline") || r.contains("missing") && r.contains("media") {
        "This layer’s file is missing, so it isn’t drawn. Relink it in Project.".into()
    } else if r.contains("font") {
        "This layer’s font isn’t installed, so it isn’t drawn. Choose an installed font.".into()
    } else if r.contains("texture") || r.contains("image") {
        "A texture on this layer couldn’t be read. Choose another image in Texture Maps.".into()
    } else if r.contains("primitive") {
        "This shape isn’t supported yet, so it isn’t drawn. Choose another 3D shape.".into()
    } else if studio {
        "This 3D layer couldn’t be loaded, so it isn’t drawn. The rest of the scene still renders; details are in Window ▸ Error Log.".into()
    } else {
        "This layer couldn’t be drawn. Details are in Window ▸ Error Log.".into()
    }
}

/// A finish as a tiny shaded sphere (3d-studio.md §8 shelf), drawn from its
/// material: a rim, a lit body, a highlight sized by roughness and tinted by
/// metal, and a sharp glint for a clear coat. Glass reads as a cool,
/// see-through body with a bright edge. Content colours, not UI chrome.
fn finish_swatch(p: &Value) -> Value {
    let hex = |c: [f64; 3]| {
        format!(
            "#{:02X}{:02X}{:02X}",
            (c[0].clamp(0., 1.) * 255.).round() as u8,
            (c[1].clamp(0., 1.) * 255.).round() as u8,
            (c[2].clamp(0., 1.) * 255.).round() as u8
        )
    };
    let base = p["color"]
        .as_str()
        .and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok())
        .unwrap_or(0x808080);
    let base = [(base >> 16) & 255, (base >> 8) & 255, base & 255].map(|c| c as f64 / 255.);
    let num = |k: &str, d: f64| p[k].as_f64().unwrap_or(d);
    let (metal, rough, coat, glass, spec) = (
        num("metalness", 0.),
        num("roughness", 0.5),
        num("clearcoat", 0.),
        num("transmission", 0.),
        num("specular", 1.),
    );
    let mix = |a: [f64; 3], b: [f64; 3], t: f64| -> [f64; 3] {
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    };
    let scale = |a: [f64; 3], k: f64| a.map(|v| v * k);
    let white = [1.; 3];
    let (rim, body, highlight) = if glass > 0.5 {
        // Clear glass: cool, dark-ish centre and a bright edge; frosted is milky.
        let core = mix([0.62, 0.70, 0.78], base, rough * 1.4);
        (mix(core, white, 0.65), core, mix(core, white, 0.95 - rough))
    } else if metal > 0.5 {
        // Metal: strong contrast, the highlight takes the metal's tint.
        (
            scale(base, 0.32),
            base,
            mix(base, white, 0.85 - rough * 0.6),
        )
    } else {
        (
            scale(base, 0.62),
            base,
            mix(base, white, (spec * (1. - rough)).clamp(0.08, 0.9)),
        )
    };
    json!({
        "rim": hex(rim),
        "body": hex(body),
        "highlight": hex(highlight),
        // Sharp finishes: a small bright spot; rough ones: a broad soft one.
        "size": "78%",
        "spot": format!("{}%", (16. + rough * 44.).round()),
        "glintSize": "12%",
        "glint": (coat > 0.5 || (glass > 0.5 && rough < 0.1)).then_some("#FFFFFF"),
    })
}
/// A pen path's Trim Paths channel: its row id, label and unit.
fn trim_row(path: &str) -> Option<(String, &'static str, &'static str)> {
    let rest = path.strip_prefix("g.")?;
    let (pid, param) = rest.split_once('.')?;
    let (label, unit) = match param {
        "trimStart" => ("Start", "%"),
        "trimEnd" => ("End", "%"),
        "trimOffset" => ("Offset", "°"),
        _ => return None,
    };
    Some((format!("trim.{pid}.{param}"), label, unit))
}

#[cfg(test)]
mod layer_drag_profile {
    use super::*;
    use std::time::Instant;

    mod fixture {
        include!("../../kernel/src/drag_fixture.rs");
    }

    #[test]
    fn profile_639_layer_properties_snapshot() {
        let journal = tempfile::tempdir().unwrap();
        let (_actor, kernel) = fixture::open(journal.path().to_owned());
        let mut props = Properties::default();
        let mut model = Inspector::new(
            kernel.published(fixture::PROJECT).unwrap(),
            Default::default(),
        );
        let _ = props.snapshot(&mut model, fixture::TIME, false).unwrap();
        let mut samples = Vec::new();
        fixture::drag(&kernel, |p| {
            let start = Instant::now();
            model.sync(p);
            let sync = start.elapsed();
            let start = Instant::now();
            std::hint::black_box(props.snapshot(&mut model, fixture::TIME, false).unwrap());
            samples.push([sync, start.elapsed()].map(|d| d.as_secs_f64() * 1000.));
        });
        fixture::report(["Inspector sync", "Properties snapshot"], &samples);
        fixture::assert_budget(&samples, [0, 1]);
    }
}

/// Compare the evaluated pivot with the same local bounds used by SetAnchor.
/// A custom pivot or mixed selection doesn't occupy any one grid cell.
pub fn anchor_preset(
    q: &mut pm_kernel::QueryContext,
    layers: &[String],
    time: f64,
) -> Result<Option<[u8; 2]>, pm_kernel::QueryError> {
    fn axis(value: f64, start: f64, end: f64) -> Option<u8> {
        [(1, (start + end) / 2.), (0, start), (2, end)]
            .into_iter()
            .find_map(|(index, v)| ((value - v).abs() < 1e-5).then_some(index))
    }
    let mut shared = None;
    for layer in layers {
        let Some(b) = q.bounds_with_boxes(None, layer, time)? else {
            return Ok(None);
        };
        let x = q.evaluate(None, layer, "anchor.x", time)?.as_f64();
        let y = q.evaluate(None, layer, "anchor.y", time)?.as_f64();
        let (Some(x), Some(y)) = (
            x.and_then(|v| axis(v, b.x0, b.x1)),
            y.and_then(|v| axis(v, b.y0, b.y1)),
        ) else {
            return Ok(None);
        };
        if shared.is_some_and(|previous| previous != [x, y]) {
            return Ok(None);
        }
        shared = Some([x, y]);
    }
    Ok(shared)
}

#[cfg(test)]
#[path = "properties_performance.rs"]
mod performance;
