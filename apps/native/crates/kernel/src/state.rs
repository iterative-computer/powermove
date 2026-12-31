//! Kernel-owned facts and contribution metadata. No DOM, JS closures or runtime.
use crate::{
    library::{LibraryError, LibraryStore, NATIVE_KEYS, STATIC_KEYS},
    tx::Writer,
};
use pm_model::json::{Value, parse};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TextToolDefaults {
    pub font: String,
    pub weight: f64,
    pub size: f64,
    pub color: String,
    pub italic: bool,
    pub align: String,
    pub tracking: f64,
    pub leading: f64,
}
impl Default for TextToolDefaults {
    fn default() -> Self {
        Self {
            font: pm_text::new_text::family(),
            weight: 600.0,
            size: 128.0,
            color: "#F2F2F2".into(),
            italic: false,
            align: "left".into(),
            tracking: -2.0,
            leading: 1.1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShapeToolDefaults {
    pub variant: String,
    pub fill: String,
    pub stroke: String,
    pub stroke_width: f64,
    pub corner_radius: f64,
    pub sides: u32,
}
impl Default for ShapeToolDefaults {
    fn default() -> Self {
        Self {
            variant: "rect".into(),
            fill: "#4F8EF7".into(),
            stroke: "#FFFFFF".into(),
            stroke_width: 0.0,
            corner_radius: 12.0,
            sides: 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PenToolDefaults {
    pub stroke: String,
    pub stroke_width: f64,
    pub fill: String,
    pub closed: bool,
}
impl Default for PenToolDefaults {
    fn default() -> Self {
        Self {
            stroke: "#F2F2F2".into(),
            stroke_width: 4.0,
            fill: "none".into(),
            closed: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ToolDefaults {
    pub text: TextToolDefaults,
    pub shape: ShapeToolDefaults,
    pub pen: PenToolDefaults,
}

fn text_defaults_value(d: &TextToolDefaults) -> Value {
    let mut m = pm_model::json::Map::new();
    m.insert("font", Value::from(d.font.as_str()));
    m.insert("weight", Value::Number(d.weight));
    m.insert("size", Value::Number(d.size));
    m.insert("color", Value::from(d.color.as_str()));
    m.insert("italic", Value::Bool(d.italic));
    m.insert("align", Value::from(d.align.as_str()));
    m.insert("tracking", Value::Number(d.tracking));
    m.insert("leading", Value::Number(d.leading));
    Value::Object(m)
}

fn shape_defaults_value(d: &ShapeToolDefaults) -> Value {
    let mut m = pm_model::json::Map::new();
    m.insert("variant", Value::from(d.variant.as_str()));
    m.insert("fill", Value::from(d.fill.as_str()));
    m.insert("stroke", Value::from(d.stroke.as_str()));
    m.insert("strokeWidth", Value::Number(d.stroke_width));
    m.insert("cornerRadius", Value::Number(d.corner_radius));
    m.insert("sides", Value::Number(f64::from(d.sides)));
    Value::Object(m)
}

fn pen_defaults_value(d: &PenToolDefaults) -> Value {
    let mut m = pm_model::json::Map::new();
    m.insert("stroke", Value::from(d.stroke.as_str()));
    m.insert("strokeWidth", Value::Number(d.stroke_width));
    m.insert("fill", Value::from(d.fill.as_str()));
    m.insert("closed", Value::Bool(d.closed));
    Value::Object(m)
}

fn defaults_value(d: &ToolDefaults) -> Value {
    let mut m = pm_model::json::Map::new();
    m.insert("text", text_defaults_value(&d.text));
    m.insert("shape", shape_defaults_value(&d.shape));
    m.insert("pen", pen_defaults_value(&d.pen));
    Value::Object(m)
}

/// Canonical initial `UiState.tool` value with active tool, shape variant, and pre-placement defaults.
pub fn default_tool_state() -> Value {
    let mut m = pm_model::json::Map::new();
    m.insert("tool", Value::from("select"));
    m.insert("toolShape", Value::from("rect"));
    m.insert("defaults", defaults_value(&stored_tool_defaults(&Value::Null)));
    Value::Object(m)
}

fn canonical_tool_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "text" | "toolText" => Some("text"),
        "shape" | "toolShape" => Some("shape"),
        "pen" | "toolPen" => Some("pen"),
        _ => None,
    }
}

fn valid_shape_variant(v: &str) -> bool {
    matches!(v, "rect" | "rounded" | "ellipse" | "polygon" | "star" | "line")
}

/// Reads typed `ToolDefaults` from a `UiState::tool` value, filling missing fields with defaults.
pub fn tool_defaults_from_value(tool: &Value) -> ToolDefaults {
    let mut out = stored_tool_defaults(tool);
    out.text.font = pm_text::new_text::or_default(out.text.font);
    out
}

/// As stored: a text font the person never chose is the preferred one's name
/// there, and each Mac reads its own from it.
fn stored_tool_defaults(tool: &Value) -> ToolDefaults {
    let mut out = ToolDefaults::default();
    out.text.font = pm_text::new_text::PREFERRED.into();
    if let Some(shape) = tool.get("toolShape").and_then(Value::as_str)
        && valid_shape_variant(shape)
    {
        out.shape.variant = shape.to_owned();
    }
    let Some(defaults) = tool.get("defaults").and_then(Value::as_object) else {
        return out;
    };
    if let Some(text) = defaults.get("text").and_then(Value::as_object) {
        if let Some(s) = text.get("font").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.text.font = s.to_owned();
        }
        if let Some(n) = text.get("weight").and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0) {
            out.text.weight = n;
        }
        if let Some(n) = text.get("size").and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0) {
            out.text.size = n;
        }
        if let Some(s) = text.get("color").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.text.color = s.to_owned();
        }
        if let Some(b) = text.get("italic").and_then(Value::as_bool) {
            out.text.italic = b;
        }
        if let Some(s) = text.get("align").and_then(Value::as_str).filter(|s| matches!(*s, "left" | "center" | "right")) {
            out.text.align = s.to_owned();
        }
        if let Some(n) = text.get("tracking").and_then(Value::as_f64).filter(|n| n.is_finite()) {
            out.text.tracking = n;
        }
        if let Some(n) = text.get("leading").and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0) {
            out.text.leading = n;
        }
    }
    if let Some(shape) = defaults.get("shape").and_then(Value::as_object) {
        if let Some(s) = shape.get("variant").and_then(Value::as_str).filter(|s| valid_shape_variant(s)) {
            out.shape.variant = s.to_owned();
        }
        if let Some(s) = shape.get("fill").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.shape.fill = s.to_owned();
        }
        if let Some(s) = shape.get("stroke").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.shape.stroke = s.to_owned();
        }
        if let Some(n) = shape.get("strokeWidth").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0) {
            out.shape.stroke_width = n;
        }
        if let Some(n) = shape.get("cornerRadius").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0) {
            out.shape.corner_radius = n;
        }
        if let Some(n) = shape.get("sides").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 3.0) {
            out.shape.sides = n.round() as u32;
        }
    }
    if let Some(pen) = defaults.get("pen").and_then(Value::as_object) {
        if let Some(s) = pen.get("stroke").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.pen.stroke = s.to_owned();
        }
        if let Some(n) = pen.get("strokeWidth").and_then(Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0) {
            out.pen.stroke_width = n;
        }
        if let Some(s) = pen.get("fill").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            out.pen.fill = s.to_owned();
        }
        if let Some(b) = pen.get("closed").and_then(Value::as_bool) {
            out.pen.closed = b;
        }
    }
    out
}

/// Reads typed `ToolDefaults` from a `UiState`, falling back to canonical defaults for missing fields.
pub fn tool_defaults_from_ui(ui: &UiState) -> ToolDefaults {
    tool_defaults_from_value(&ui.tool)
}

/// Merges a partial defaults patch into `UiState::tool` for `tool_kind` (`"text"`, `"shape"`, or `"pen"`),
/// validating types and bounds and returning the updated defaults section `Value`.
pub fn merge_tool_defaults(tool: &mut Value, tool_kind: &str, patch: &Value) -> Result<Value, String> {
    let kind = canonical_tool_kind(tool_kind)
        .ok_or_else(|| format!("Unknown tool defaults kind: {tool_kind}"))?;
    let patch_map = patch
        .as_object()
        .ok_or_else(|| "Tool defaults patch must be an object".to_owned())?;
    if tool.as_object().is_none() {
        *tool = default_tool_state();
    }
    let mut defaults = stored_tool_defaults(tool);
    let non_empty_str = |key: &str, v: &Value| -> Result<String, String> {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| format!("Invalid {kind} tool default '{key}': expected non-empty string"))
    };
    let finite_num = |key: &str, v: &Value| -> Result<f64, String> {
        v.as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("Invalid {kind} tool default '{key}': expected finite number"))
    };
    match kind {
        "text" => {
            for (k, v) in patch_map.iter() {
                let key = k.as_str().unwrap_or("");
                match key {
                    "font" => defaults.text.font = non_empty_str(key, v)?,
                    "weight" => {
                        let n = finite_num(key, v)?;
                        if n <= 0.0 || n > 1000.0 {
                            return Err("Text weight must be between 1 and 1000".into());
                        }
                        defaults.text.weight = n;
                    }
                    "size" => {
                        let n = finite_num(key, v)?;
                        if n <= 0.0 {
                            return Err("Text size must be positive".into());
                        }
                        defaults.text.size = n;
                    }
                    "color" => defaults.text.color = non_empty_str(key, v)?,
                    "italic" => {
                        defaults.text.italic = v
                            .as_bool()
                            .ok_or_else(|| "Invalid text tool default 'italic': expected boolean".to_owned())?;
                    }
                    "align" => {
                        let s = non_empty_str(key, v)?;
                        if !matches!(s.as_str(), "left" | "center" | "right") {
                            return Err(format!("Invalid text alignment: {s}"));
                        }
                        defaults.text.align = s;
                    }
                    "tracking" => defaults.text.tracking = finite_num(key, v)?,
                    "leading" => {
                        let n = finite_num(key, v)?;
                        if n <= 0.0 {
                            return Err("Text leading must be positive".into());
                        }
                        defaults.text.leading = n;
                    }
                    other => return Err(format!("Unknown text tool default field: {other}")),
                }
            }
        }
        "shape" => {
            for (k, v) in patch_map.iter() {
                let key = k.as_str().unwrap_or("");
                match key {
                    "variant" => {
                        let s = non_empty_str(key, v)?;
                        if !valid_shape_variant(&s) {
                            return Err(format!("Invalid shape variant: {s}"));
                        }
                        defaults.shape.variant = s;
                    }
                    "fill" => defaults.shape.fill = non_empty_str(key, v)?,
                    "stroke" => defaults.shape.stroke = non_empty_str(key, v)?,
                    "strokeWidth" => {
                        let n = finite_num(key, v)?;
                        if n < 0.0 {
                            return Err("Shape strokeWidth must be non-negative".into());
                        }
                        defaults.shape.stroke_width = n;
                    }
                    "cornerRadius" => {
                        let n = finite_num(key, v)?;
                        if n < 0.0 {
                            return Err("Shape cornerRadius must be non-negative".into());
                        }
                        defaults.shape.corner_radius = n;
                    }
                    "sides" => {
                        let n = finite_num(key, v)?;
                        if n < 3.0 || n > 1000.0 || n.fract() != 0.0 {
                            return Err("Shape sides must be an integer >= 3".into());
                        }
                        defaults.shape.sides = n as u32;
                    }
                    other => return Err(format!("Unknown shape tool default field: {other}")),
                }
            }
        }
        "pen" => {
            for (k, v) in patch_map.iter() {
                let key = k.as_str().unwrap_or("");
                match key {
                    "stroke" => defaults.pen.stroke = non_empty_str(key, v)?,
                    "strokeWidth" => {
                        let n = finite_num(key, v)?;
                        if n < 0.0 {
                            return Err("Pen strokeWidth must be non-negative".into());
                        }
                        defaults.pen.stroke_width = n;
                    }
                    "fill" => defaults.pen.fill = non_empty_str(key, v)?,
                    "closed" => {
                        defaults.pen.closed = v
                            .as_bool()
                            .ok_or_else(|| "Invalid pen tool default 'closed': expected boolean".to_owned())?;
                    }
                    other => return Err(format!("Unknown pen tool default field: {other}")),
                }
            }
        }
        _ => unreachable!(),
    }
    let obj = tool.as_object_mut().expect("validated tool object");
    if obj.get("tool").and_then(Value::as_str).is_none() {
        obj.insert("tool", Value::from("select"));
    }
    if kind == "shape" && patch_map.get("variant").is_some()
        && matches!(
            defaults.shape.variant.as_str(),
            "rect" | "rounded" | "ellipse" | "polygon" | "star"
        )
    {
        obj.insert("toolShape", Value::from(defaults.shape.variant.as_str()));
    } else if obj.get("toolShape").and_then(Value::as_str).is_none() {
        obj.insert("toolShape", Value::from(defaults.shape.variant.as_str()));
    }
    obj.insert("defaults", defaults_value(&defaults));
    let section = match kind {
        "text" => text_defaults_value(&tool_defaults_from_value(tool).text),
        "shape" => shape_defaults_value(&defaults.shape),
        "pen" => pen_defaults_value(&defaults.pen),
        _ => unreachable!(),
    };
    Ok(section)
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiState {
    pub tool: Value,
    pub timeline: Arc<Value>,
    pub viewer: Value,
    pub transport: Value,
    pub session: Arc<Value>,
}
impl Default for UiState {
    fn default() -> Self {
        Self {
    tool: default_tool_state(),
    timeline: Arc::new(parse(r#"{"graph":false,"pps":100,"scrollY":0,"scrollT":0,"keySelectionActive":false}"#).unwrap()),
    viewer: parse(r#"{"pan":[0,0],"zoom":1,"fit":true,"shown":0,"showControls":true,"activePath":null,"textSelection":null,"canvasTextEditing":null,"preview":null}"#).unwrap(),
    transport: parse(r#"{"time":0,"playing":false}"#).unwrap(), session: Arc::new(Value::Object(Default::default())),
}
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    /// Per-project extension hosts can register different versions of an id.
    /// Built-in definitions have no project scope.
    pub project: Option<String>,
    pub token: String,
    pub owner: Writer,
    pub id: String,
    pub definition: Value,
}
impl Registration {
    pub fn visible_to(&self, project: &str) -> bool {
        self.project.as_deref().is_none_or(|id| id == project)
    }
}
pub const REGISTRIES: &[&str] = &[
    "panels",
    "inspectorSections",
    "commands",
    "keybindings",
    "effects",
    AUDIO_EFFECTS,
    "transitions",
    "layerTypes",
    "themes",
    "status",
    "services",
    "menus",
    "palette",
];
#[derive(Clone, Debug, PartialEq)]
pub struct ExtensionEntry {
    pub id: String,
    pub installed: bool,
    pub enabled: bool,
    pub version: String,
    pub source: Value,
}
impl ExtensionEntry {
    /// A D11 Stop turned it off for this run, whatever the saved choice.
    pub fn stopped_this_run(&self) -> bool {
        self.source
            .get("hostRecord")
            .and_then(|record| record.get("stopped"))
            .and_then(Value::as_bool)
            == Some(true)
    }
    /// The entry turned on or off by the person (Settings, the Library, an
    /// extension's `setEnabled`): the saved choice. Turning it on also ends a
    /// Stop for this run, so it runs again at once.
    pub fn switched(&self, enabled: bool) -> Self {
        let mut entry = Self {
            enabled,
            ..self.clone()
        };
        if enabled
            && let Some(record) = entry
                .source
                .as_object_mut()
                .and_then(|source| source.get_mut("hostRecord"))
                .and_then(Value::as_object_mut)
        {
            record.remove("stopped");
        }
        entry
    }
}
/// Turns an installed extension on or off (PM-435): one state op that every
/// window's extension host follows at once (it unloads the extension, or
/// activates it again, with no relaunch) and that the saved state keeps
/// across launches. `None` for an extension the state does not know.
pub fn switch_extension(
    state: &StateSnapshot,
    id: &str,
    enabled: bool,
) -> Option<StateTransaction> {
    let entry = state.extensions.get(id)?;
    Some(StateTransaction {
        expected_revision: None,
        ops: vec![StateOp::Extension(entry.switched(enabled))],
    })
}
/// The window moves from a studio workspace that turns `before` on to one
/// that turns `after` on: one transaction, against this revision, turns on
/// each of `after` that is off and turns off each of `before` that `after`
/// doesn't want and a studio turned on (`studioExtensions`). An extension the
/// person turned on stays on. `None` when nothing changes.
pub fn switch_studio(
    state: &StateSnapshot,
    before: &[String],
    after: &[String],
) -> Option<StateTransaction> {
    let owned_now: Vec<String> = state
        .settings
        .get("studioExtensions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    let mut owned = owned_now.clone();
    let mut ops = vec![];
    for id in before.iter().filter(|id| !after.contains(id)) {
        if !owned.contains(id) {
            continue;
        }
        owned.retain(|o| o != id);
        if let Some(entry) = state.extensions.get(id).filter(|e| e.enabled) {
            ops.push(StateOp::Extension(entry.switched(false)));
        }
    }
    for id in after {
        let Some(entry) = state.extensions.get(id).filter(|e| e.installed) else {
            continue;
        };
        if !entry.enabled || entry.stopped_this_run() {
            ops.push(StateOp::Extension(entry.switched(true)));
            if !owned.contains(id) {
                owned.push(id.clone());
            }
        }
    }
    if ops.is_empty() && owned == owned_now {
        return None;
    }
    ops.push(StateOp::Setting {
        key: "studioExtensions".into(),
        value: (!owned.is_empty())
            .then(|| Value::Array(owned.iter().map(|id| Value::from(id.as_str())).collect())),
    });
    Some(StateTransaction {
        expected_revision: Some(state.revision),
        ops,
    })
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateSnapshot {
    pub revision: u64,
    /// Exact v1.2 keys, including workspaces (array), workspace/defaultWorkspace
    /// (ids), workspaceTrash (array). Unknown fields inside values are opaque.
    pub settings: Arc<BTreeMap<String, Value>>,
    pub ui: Arc<BTreeMap<String, UiState>>,
    /// Ordered stacks; last provider wins. Disposal reveals previous providers.
    pub registries: Arc<BTreeMap<String, Vec<Registration>>>,
    pub extensions: Arc<BTreeMap<String, ExtensionEntry>>,
    /// Each open draft ([`crate::OpenSource::Draft`]) and the project it is
    /// of, whose extensions it has.
    pub drafts: Arc<BTreeMap<String, String>>,
}
/// The kernel's own effect and transition providers (v1 registered its
/// built-in transitions at boot too). They sit first in the stack, so an
/// extension registering the same id wins and disposal reveals the built-in.
/// The registry of audio effect definitions (`pm_fx_defs::audio`).
pub const AUDIO_EFFECTS: &str = "audioEffects";

fn builtin_registries() -> Arc<BTreeMap<String, Vec<Registration>>> {
    static SEED: std::sync::OnceLock<Arc<BTreeMap<String, Vec<Registration>>>> =
        std::sync::OnceLock::new();
    SEED.get_or_init(|| {
        let register =
            |registry: &str, kind: &str, definition: &pm_fx_defs::Definition| StateOp::Register {
                registry: registry.into(),
                entry: Registration {
                    project: None,
                    token: format!("builtin.{kind}.{}", definition.id),
                    owner: crate::tx::Caller::native().writer,
                    id: definition.id.clone(),
                    definition: parse(&serde_json::to_string(definition).expect("JSON definition"))
                        .expect("JSON definition"),
                },
            };
        let ops = pm_fx_defs::catalog::main_effects()
            .effects
            .iter()
            .map(|d| register("effects", "effect", d))
            // Audio effects (`audio.*`) sit in their own registry: the
            // picture effect browsers and the renderer never list them.
            .chain(
                pm_fx_defs::audio::definitions()
                    .iter()
                    .map(|d| register(AUDIO_EFFECTS, "audioEffect", d))
                    .collect::<Vec<_>>(),
            )
            .chain(
                pm_fx_defs::builtins()
                    .transitions
                    .iter()
                    .map(|d| register("transitions", "transition", d)),
            )
            .collect();
        let (seeded, _) = StateSnapshot::default()
            .stage(StateTransaction {
                expected_revision: None,
                ops,
            })
            .expect("built-in effect and transition registrations");
        seeded.registries
    })
    .clone()
}
/// A state transaction staged on a revision another write has moved past
/// (`StateTransaction::expected_revision`): nothing was changed. A writer that
/// patches what it read stages again on the new state.
pub const STATE_CHANGED: &str = "Something else changed the project’s view at the same moment, so this change was not made.";
impl StateSnapshot {
    /// The state every kernel starts from, before any profile is attached.
    pub fn seeded() -> Self {
        Self {
            registries: builtin_registries(),
            ..Self::default()
        }
    }
    pub fn load(store: &LibraryStore) -> Result<Self, LibraryError> {
        let mut s = Self::seeded();
        for key in STATIC_KEYS.into_iter().chain(NATIVE_KEYS) {
            if is_setting(key)
                && let Some(v) = store.read(key)?
            {
                Arc::make_mut(&mut s.settings).insert(key.into(), v);
            }
        }
        // Per-provider model preferences and opaque per-extension storage use
        // their existing dynamic library keys. Never flatten or discard them.
        let keys = store.keys()?;
        for k in &keys {
            if let crate::library::StoreKey::Dynamic { prefix, id } = k
                && matches!(
                    prefix.as_str(),
                    "agentModel" | "agentThreads" | "agentAttachment" | "ext"
                )
            {
                let key = format!("{prefix}.{id}");
                if let Some(v) = store.read(&key)? {
                    Arc::make_mut(&mut s.settings).insert(key, v);
                }
            }
        }
        if let Some(m) = s.settings.get("extensions").and_then(Value::as_object) {
            for (id, enabled) in m {
                Arc::make_mut(&mut s.extensions).insert(
                    id.to_string_lossy(),
                    ExtensionEntry {
                        id: id.to_string_lossy(),
                        installed: false,
                        enabled: enabled.as_bool().unwrap_or(true),
                        version: String::new(),
                        source: Value::Null,
                    },
                );
            }
        }
        for key in keys {
            if let crate::library::StoreKey::Dynamic { prefix, id } = key
                && prefix == "kernelExtension"
                && let Some(record) = store.read(&format!("{prefix}.{id}"))?
            {
                let entry = read_extension(&record).map_err(std::io::Error::other)?;
                if extension_key(&entry.id) != format!("{prefix}.{id}") {
                    return Err(std::io::Error::other("Extension record identity mismatch").into());
                }
                let mut entry = entry;
                if let Some(enabled) = s.extensions.get(&entry.id) {
                    entry.enabled = enabled.enabled;
                }
                Arc::make_mut(&mut s.extensions).insert(entry.id.clone(), entry);
            }
        }
        Ok(s)
    }
    pub fn provider(&self, registry: &str, id: &str) -> Option<&Registration> {
        self.registries
            .get(registry)?
            .iter()
            .rev()
            .find(|r| r.id == id)
    }
    /// The project whose registrations `project` has: its own, or a draft's.
    pub fn owner<'a>(&'a self, project: &'a str) -> &'a str {
        self.drafts.get(project).map_or(project, String::as_str)
    }
    pub fn for_project(&self, project: &str) -> Self {
        let project = self.owner(project);
        let mut state = self.clone();
        if self
            .registries
            .values()
            .flatten()
            .any(|entry| !entry.visible_to(project))
        {
            for entries in Arc::make_mut(&mut state.registries).values_mut() {
                entries.retain(|entry| entry.visible_to(project));
            }
        }
        state
    }
    pub fn stage(&self, tx: StateTransaction) -> Result<(Self, Vec<StateChange>), String> {
        if tx.expected_revision.is_some_and(|r| r != self.revision) {
            return Err(STATE_CHANGED.into());
        }
        let mut next = self.clone();
        for op in tx.ops {
            let op = match op {
                StateOp::UiMerge {
                    project,
                    base,
                    next: ours,
                } => {
                    let stored = next.ui.get(&project).cloned().unwrap_or_default();
                    StateOp::Ui {
                        project,
                        next: ours.merged(&base, &stored),
                    }
                }
                op => op,
            };
            match op {
                StateOp::UiMerge { .. } => unreachable!("merged above"),
                StateOp::Setting { key, value } => {
                    if !is_setting(&key) {
                        return Err(format!("Not a settings key: {key}"));
                    }
                    if (key == "workspaces" || key == "workspaceTrash")
                        && value.as_ref().is_some_and(|v| v.as_array().is_none())
                    {
                        return Err("Layouts must be an array".into());
                    }
                    match value {
                        Some(v) => {
                            Arc::make_mut(&mut next.settings).insert(key, v);
                        }
                        None => {
                            Arc::make_mut(&mut next.settings).remove(&key);
                        }
                    }
                }
                StateOp::Ui { project, next: ui }
                | StateOp::UiDocument {
                    project, next: ui, ..
                } => {
                    if ![
                        &ui.tool,
                        ui.timeline.as_ref(),
                        &ui.viewer,
                        &ui.transport,
                        ui.session.as_ref(),
                    ]
                    .iter()
                    .all(|v| v.as_object().is_some())
                    {
                        return Err("UI facts must be objects".into());
                    }
                    Arc::make_mut(&mut next.ui).insert(project, ui);
                }
                StateOp::Register { registry, entry } => {
                    if !REGISTRIES.contains(&registry.as_str())
                        || entry.id.is_empty()
                        || entry.token.is_empty()
                    {
                        return Err("Invalid registration".into());
                    }
                    if next
                        .registries
                        .values()
                        .flatten()
                        .any(|r| r.token == entry.token)
                    {
                        return Err("Registration token already exists".into());
                    }
                    Arc::make_mut(&mut next.registries)
                        .entry(registry)
                        .or_default()
                        .push(entry);
                }
                StateOp::Dispose { token } => {
                    for entries in Arc::make_mut(&mut next.registries).values_mut() {
                        entries.retain(|r| r.token != token);
                    }
                }
                StateOp::DisposeOwner { owner } => {
                    for entries in Arc::make_mut(&mut next.registries).values_mut() {
                        entries.retain(|r| r.owner != owner);
                    }
                }
                StateOp::Extension(entry) => {
                    if entry.id.is_empty() {
                        return Err("Extension id is required".into());
                    }
                    let mut enabled = next
                        .settings
                        .get("extensions")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    enabled.insert(entry.id.clone(), Value::Bool(entry.enabled));
                    Arc::make_mut(&mut next.settings)
                        .insert("extensions".into(), Value::Object(enabled));
                    Arc::make_mut(&mut next.extensions).insert(entry.id.clone(), entry);
                }
                StateOp::RemoveExtension { id } => {
                    if Arc::make_mut(&mut next.extensions).remove(&id).is_some()
                        && let Some(Value::Object(enabled)) = next.settings.get("extensions")
                        && enabled.get(id.as_str()).is_some()
                    {
                        let mut enabled = enabled.clone();
                        enabled.remove(id.as_str());
                        Arc::make_mut(&mut next.settings)
                            .insert("extensions".into(), Value::Object(enabled));
                    }
                }
                StateOp::Workspace { record, base } => {
                    upsert_workspace(Arc::make_mut(&mut next.settings), record, base.as_ref())?;
                }
                StateOp::WorkspaceCatalog { before, after, trash, deleted_at } => {
                    apply_workspace_catalog(Arc::make_mut(&mut next.settings), &before, &after, &trash, deleted_at)?;
                }
                StateOp::ArchiveWorkspace { id, deleted_at } => {
                    let settings = Arc::make_mut(&mut next.settings);
                    let mut all = workspace_list(settings, "workspaces");
                    let Some(at) = all.iter().position(|w| workspace_id(w) == Some(&id)) else {
                        return Err("No such layout".into());
                    };
                    let mut record = all.remove(at);
                    if let Some(o) = record.as_object_mut() {
                        o.insert("deletedAt", Value::Number(deleted_at));
                    }
                    let mut trash = workspace_list(settings, "workspaceTrash");
                    trash.retain(|w| workspace_id(w) != Some(&id));
                    trash.insert(0, record);
                    settings.insert("workspaces".into(), Value::Array(all));
                    settings.insert("workspaceTrash".into(), Value::Array(trash));
                }
            }
        }
        if next.settings != self.settings
            && let Some(enabled) = next.settings.get("extensions").and_then(Value::as_object)
        {
            for (id, v) in enabled {
                if let Some(e) = Arc::make_mut(&mut next.extensions).get_mut(&id.to_string_lossy())
                    && let Some(b) = v.as_bool()
                {
                    e.enabled = b;
                }
            }
        }
        let mut changes = Vec::new();
        for key in self
            .settings
            .keys()
            .chain(next.settings.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            if self.settings.get(key) != next.settings.get(key) {
                changes.push(StateChange::Setting {
                    key: key.clone(),
                    value: next.settings.get(key).cloned(),
                });
            }
        }
        for (id, ui) in next.ui.iter() {
            if self.ui.get(id) != Some(ui) {
                changes.push(StateChange::Ui {
                    project: id.clone(),
                });
            }
        }
        if self.registries != next.registries {
            changes.push(StateChange::Registries);
        }
        if self.extensions != next.extensions {
            changes.push(StateChange::Extensions);
        }
        if !changes.is_empty() {
            next.revision += 1;
        }
        Ok((next, changes))
    }
}
pub fn is_setting(key: &str) -> bool {
    (NATIVE_KEYS.contains(&key) && key != "projectArchive")
        || (STATIC_KEYS.contains(&key)
            && !["projects", "projectTrash", "autosave", "takes"].contains(&key))
        || matches!(crate::library::parse_key(key), Some(crate::library::StoreKey::Dynamic { prefix, .. }) if matches!(prefix.as_str(), "agentModel" | "agentThreads" | "agentAttachment" | "ext"))
}
fn workspace_id(record: &Value) -> Option<&str> {
    record
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}
fn workspace_list(settings: &BTreeMap<String, Value>, key: &str) -> Vec<Value> {
    settings
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}
/// Files `record` in `workspaces` under its id, in place, or appends it.
/// With `base` (the record as its writer last saw it) only what the writer
/// changed lands: another writer's change to the stored record since then
/// stays (`merge3`). Without one, `record` replaces it.
pub(crate) fn upsert_workspace(
    settings: &mut BTreeMap<String, Value>,
    record: Value,
    base: Option<&Value>,
) -> Result<(), String> {
    let id = workspace_id(&record)
        .ok_or("A layout needs an id")?
        .to_owned();
    let mut all = workspace_list(settings, "workspaces");
    match all.iter_mut().find(|w| workspace_id(w) == Some(&id)) {
        Some(existing) => {
            *existing = match base.filter(|b| workspace_id(b) == Some(&id)) {
                Some(base) => merge3(base, record, existing),
                None => record,
            }
        }
        // Deleted (in the trash) while its writer still held it: never back.
        None if trashed(settings, &id) => return Ok(()),
        None => all.push(record),
    }
    settings.insert("workspaces".into(), Value::Array(all));
    Ok(())
}
/// Apply control-plane catalog changes, including explicit undo of a create
/// or delete. Ordinary upserts still cannot resurrect a foreign deletion.
fn apply_workspace_catalog(
    settings: &mut BTreeMap<String, Value>,
    before: &[Value],
    after: &[Value],
    desired_trash: &[String],
    deleted_at: f64,
) -> Result<(), String> {
    let mut stored = workspace_list(settings, "workspaces");
    let mut trash = workspace_list(settings, "workspaceTrash");
    for old in before {
        let id = workspace_id(old).ok_or("A layout needs an id")?;
        if after.iter().any(|record| workspace_id(record) == Some(id)) { continue; }
        if let Some(at) = stored.iter().position(|record| workspace_id(record) == Some(id)) {
            // Do not remove a record changed by another writer after the checkpoint.
            if stored[at] != *old { continue; }
            let mut removed = stored.remove(at);
            trash.retain(|record| workspace_id(record) != Some(id));
            if desired_trash.iter().any(|wanted| wanted == id) {
                if let Some(obj) = removed.as_object_mut() {
                    obj.insert("deletedAt", Value::Number(deleted_at));
                }
                trash.insert(0, removed);
            }
        }
    }
    settings.insert("workspaces".into(), Value::Array(stored));
    settings.insert("workspaceTrash".into(), Value::Array(trash));
    for record in after {
        let id = workspace_id(record).ok_or("A layout needs an id")?;
        let old = before.iter().find(|old| workspace_id(old) == Some(id));
        if old == Some(record) { continue; }
        if old.is_none() {
            // An explicit addition (including undo of a deletion) is distinct
            // from a delayed write to a workspace another window deleted.
            let mut trash = workspace_list(settings, "workspaceTrash");
            trash.retain(|record| workspace_id(record) != Some(id));
            settings.insert("workspaceTrash".into(), Value::Array(trash));
        }
        upsert_workspace(settings, record.clone(), old)?;
    }
    Ok(())
}

/// Whether workspace `id` is in `workspaceTrash` and not in `workspaces`.
pub(crate) fn trashed(settings: &BTreeMap<String, Value>, id: &str) -> bool {
    let has = |key: &str| {
        workspace_list(settings, key)
            .iter()
            .any(|w| workspace_id(w) == Some(id))
    };
    has("workspaceTrash") && !has("workspaces")
}
/// Three-way merge of JSON: `ours` and `theirs` both started from `base`.
/// Objects merge key by key, recursively; arrays of identifiable items (each
/// an object with a string `id`, or a bare string such as a panel id; ids
/// unique) merge item by item (`merge_items`); anything else one side left
/// alone takes the other side's value; where both changed the same value,
/// `ours` (the later writer) wins.
pub(crate) fn merge3(base: &Value, ours: Value, theirs: &Value) -> Value {
    if ours == *base {
        return theirs.clone();
    }
    if theirs == base {
        return ours;
    }
    if let (Value::Array(b), Value::Array(o), Value::Array(t)) = (base, &ours, theirs)
        && let (Some(bk), Some(ok), Some(tk)) = (item_ids(b), item_ids(o), item_ids(t))
    {
        return Value::Array(merge_items((b, &bk), (o, &ok), (t, &tk)));
    }
    let (Value::Object(b), Value::Object(o), Value::Object(t)) = (base, &ours, theirs) else {
        return ours;
    };
    let mut merged = t.clone();
    let keys: std::collections::BTreeSet<_> = b.keys().chain(o.keys()).cloned().collect();
    for key in keys {
        let (bv, ov, tv) = (b.get_key(&key), o.get_key(&key), t.get_key(&key));
        if ov == bv {
            continue;
        }
        match (ov, bv, tv) {
            (None, _, _) => {
                merged.remove_key(&key);
            }
            (Some(ov), Some(bv), Some(tv)) => {
                merged.insert(key, merge3(bv, ov.clone(), tv));
            }
            (Some(ov), _, _) => {
                merged.insert(key, ov.clone());
            }
        }
    }
    Value::Object(merged)
}
/// Each item's id (`id` of an object, or the string itself), when every item
/// has one and none repeats.
fn item_ids(items: &[Value]) -> Option<Vec<&str>> {
    let ids: Vec<&str> = items
        .iter()
        .map(|item| match item {
            Value::String(_) => item.as_str(),
            _ => workspace_id(item),
        })
        .collect::<Option<_>>()?;
    let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
    (unique.len() == ids.len()).then_some(ids)
}
/// `merge3` of id-keyed arrays: items present on all sides merge three ways;
/// an item one side added is added, one side removed is removed (unless the
/// other changed it, then the later writer, `ours`, decides). The order is
/// that of the writer who reordered, else `theirs`; items it lacks keep their
/// place after the item they followed on their own side.
fn merge_items(
    (b, bk): (&[Value], &[&str]),
    (o, ok): (&[Value], &[&str]),
    (t, tk): (&[Value], &[&str]),
) -> Vec<Value> {
    let find = |items: &[Value], keys: &[&str], id: &str| {
        keys.iter().position(|k| *k == id).map(|i| items[i].clone())
    };
    let merged = |id: &str| -> Option<Value> {
        match (find(b, bk, id), find(o, ok, id), find(t, tk, id)) {
            (Some(bv), Some(ov), Some(tv)) => Some(merge3(&bv, ov, &tv)),
            // We removed it; or they removed it and we left it alone.
            (Some(_), None, _) => None,
            (Some(bv), Some(ov), None) => (ov != bv).then_some(ov),
            (None, Some(ov), _) => Some(ov),
            (None, None, tv) => tv,
        }
    };
    // Did `ours` move items that both it and the base hold?
    let common = |keys: &[&str], other: &[&str]| -> Vec<String> {
        keys.iter()
            .filter(|k| other.contains(k))
            .map(|k| (*k).to_owned())
            .collect()
    };
    let (primary, secondary) = if common(ok, bk) != common(bk, ok) {
        (ok, tk)
    } else {
        (tk, ok)
    };
    let mut order: Vec<&str> = primary.to_vec();
    for (i, id) in secondary.iter().enumerate() {
        if order.contains(id) {
            continue;
        }
        let at = secondary[..i]
            .iter()
            .rev()
            .find_map(|prev| order.iter().position(|o| o == prev))
            .map_or(0, |p| p + 1);
        order.insert(at, id);
    }
    order.into_iter().filter_map(merged).collect()
}
#[derive(Clone, Debug, Default)]
pub struct StateTransaction {
    pub expected_revision: Option<u64>,
    pub ops: Vec<StateOp>,
}
#[derive(Clone, Debug)]
pub enum StateOp {
    Setting {
        key: String,
        value: Option<Value>,
    },
    Ui {
        project: String,
        next: UiState,
    },
    /// Native document-owned UI completion, checked atomically by Kernel.
    UiDocument {
        project: String,
        document: u64,
        next: UiState,
    },
    /// Writes only what `next` changes from `base` onto the project's UI
    /// entry as it is when this lands (`merge3`). Several writers share the
    /// entry: a whole `Ui` from a copy read earlier would undo what another
    /// wrote since. A member `base` lacks is written whatever it was.
    UiMerge {
        project: String,
        base: UiState,
        next: UiState,
    },
    Register {
        registry: String,
        entry: Registration,
    },
    Dispose {
        token: String,
    },
    DisposeOwner {
        owner: Writer,
    },
    Extension(ExtensionEntry),
    /// Forgets an extension whose folder is gone (deleted outside Powermove):
    /// its entry and on/off preference go; its saved values stay.
    RemoveExtension {
        id: String,
    },
    /// Adds or replaces the `workspaces` record with this record's id, keeping
    /// the others and their order (one writer's edit never drops another's).
    /// `base` is the record as the writer last saw it: given, only the
    /// writer's own changes land on the stored record (`merge3`).
    Workspace {
        record: Value,
        base: Option<Value>,
    },
    /// Explicit control-plane record changes, including undo/redo of catalog edits.
    WorkspaceCatalog {
        before: Vec<Value>,
        after: Vec<Value>,
        trash: Vec<String>,
        deleted_at: f64,
    },
    /// Moves a `workspaces` record to the front of `workspaceTrash`, stamped
    /// `deletedAt` (Unix ms), as v1's `WS.remove`.
    ArchiveWorkspace {
        id: String,
        deleted_at: f64,
    },
}
#[derive(Clone, Debug, PartialEq)]
pub enum StateChange {
    Setting { key: String, value: Option<Value> },
    Ui { project: String },
    Registries,
    Extensions,
}
#[derive(Clone, Debug)]
pub struct StateAck {
    pub revision: u64,
    pub changes: Vec<StateChange>,
}

impl StateSnapshot {
    /// Serialize a rollback record when Agent storage migrates from the library
    /// and there is no legacy snapshot to preserve.
    pub(crate) fn legacy_rollback_snapshot(&self) -> Value {
        use pm_model::json::Map;
        let settings = self.settings.iter()
            .map(|(key, value)| (key.clone().into(), value.clone()))
            .collect();
        let extensions = self.extensions.values().map(extension_value).collect();
        let mut record = Map::new();
        record.insert("settings", Value::Object(settings));
        record.insert("extensions", Value::Array(extensions));
        Value::Object(record)
    }

    /// Native metadata is stored one record per extension, with the file name
    /// independent of punctuation in the extension id.
    pub(crate) fn durable_extensions_since(&self, old: &Self) -> Vec<(String, Option<Value>)> {
        if Arc::ptr_eq(&self.extensions, &old.extensions) {
            return Vec::new();
        }
        old.extensions
            .keys()
            .chain(self.extensions.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|id| {
                let new = self.extensions.get(id);
                (new != old.extensions.get(id))
                    .then(|| (extension_key(id), new.map(extension_value)))
            })
            .collect()
    }

    pub(crate) fn restore_durable(&mut self, v: &Value) -> Result<(), String> {
        let settings = v
            .get("settings")
            .and_then(Value::as_object)
            .ok_or("Invalid kernel settings record")?;
        if settings
            .keys()
            .any(|key| !is_setting(&key.to_string_lossy()))
        {
            return Err("Invalid kernel settings key".into());
        }
        self.settings = Arc::new(
            settings
                .iter()
                .map(|(k, v)| (k.to_string_lossy(), v.clone()))
                .collect(),
        );
        for e in v
            .get("extensions")
            .and_then(Value::as_array)
            .ok_or("Invalid extension registry record")?
        {
            let entry = read_extension(e)?;
            Arc::make_mut(&mut self.extensions).insert(entry.id.clone(), entry);
        }
        Ok(())
    }
}

fn extension_key(id: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("kernelExtension.{:x}", Sha256::digest(id.as_bytes()))
}

fn extension_value(entry: &ExtensionEntry) -> Value {
    use pm_model::json::Map;
    let mut record = Map::new();
    record.insert("id", Value::from(entry.id.clone()));
    record.insert("installed", Value::Bool(entry.installed));
    record.insert("enabled", Value::Bool(entry.enabled));
    record.insert("version", Value::from(entry.version.clone()));
    record.insert("source", entry.source.clone());
    Value::Object(record)
}

fn read_extension(record: &Value) -> Result<ExtensionEntry, String> {
    Ok(ExtensionEntry {
        id: record
            .get("id")
            .and_then(Value::as_str)
            .ok_or("Invalid extension id")?
            .into(),
        installed: record
            .get("installed")
            .and_then(Value::as_bool)
            .ok_or("Invalid install state")?,
        enabled: record
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or("Invalid enable state")?,
        version: record
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        source: record.get("source").cloned().unwrap_or(Value::Null),
    })
}

impl UiState {
    /// This state's changes from `base`, on `stored`.
    fn merged(self, base: &Self, stored: &Self) -> Self {
        let shared = |base: &Arc<Value>, ours: Arc<Value>, stored: &Arc<Value>| {
            if Arc::ptr_eq(base, &ours) || base == &ours {
                stored.clone()
            } else {
                Arc::new(merge3(base, Arc::unwrap_or_clone(ours), stored))
            }
        };
        Self {
            tool: merge3(&base.tool, self.tool, &stored.tool),
            timeline: shared(&base.timeline, self.timeline, &stored.timeline),
            viewer: merge3(&base.viewer, self.viewer, &stored.viewer),
            transport: merge3(&base.transport, self.transport, &stored.transport),
            session: shared(&base.session, self.session, &stored.session),
        }
    }
    pub fn from_session(session: impl Into<Arc<Value>>) -> Self {
        let mut ui = Self {
            session: session.into(),
            ..Default::default()
        };
        if let Some(timeline) = ui
            .session
            .get("timeline")
            .filter(|v| v.as_object().is_some())
        {
            ui.timeline = Arc::new(timeline.clone());
        }
        if let Some(tool) = ui.session.get("tool").filter(|v| v.as_object().is_some()) {
            let mut normalized = tool.clone();
            let defaults = tool_defaults_from_value(&normalized);
            if let Some(obj) = normalized.as_object_mut() {
                if obj.get("tool").and_then(Value::as_str).is_none() {
                    obj.insert("tool", Value::from("select"));
                }
                if obj.get("toolShape").and_then(Value::as_str).is_none() {
                    obj.insert("toolShape", Value::from(defaults.shape.variant.as_str()));
                }
                obj.insert("defaults", defaults_value(&defaults));
            }
            ui.tool = normalized;
        }
        if let Some(viewer) = ui.session.get("view").filter(|v| v.as_object().is_some()) {
            ui.viewer = viewer.clone();
        }
        if let Some(time) = ui.session.get("time").cloned()
            && let Value::Object(m) = &mut ui.transport
        {
            m.insert("time", time);
        }
        ui
    }
    pub fn to_session(&self) -> Value {
        let mut m = self.session.as_object().cloned().unwrap_or_default();
        m.insert("timeline", self.timeline.as_ref().clone());
        m.insert("tool", self.tool.clone());
        m.insert("view", self.viewer.clone());
        if let Some(time) = self.transport.get("time") {
            m.insert("time", time.clone());
        }
        Value::Object(m)
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    fn ids(state: &StateSnapshot, key: &str) -> Vec<String> {
        state.settings[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.get("id").and_then(Value::as_str).unwrap().to_owned())
            .collect()
    }
    fn stage(state: &StateSnapshot, ops: Vec<StateOp>) -> StateSnapshot {
        state
            .stage(StateTransaction {
                expected_revision: None,
                ops,
            })
            .unwrap()
            .0
    }

    #[test]
    fn merge3_keeps_both_writers_changes_and_the_later_wins_a_clash() {
        let v = |j: &str| parse(j).unwrap();
        let base = v(r#"{"a":1,"b":{"x":1,"y":1},"c":[1],"d":1}"#);
        let theirs = v(r#"{"a":2,"b":{"x":2,"y":1},"c":[1],"d":1,"e":1}"#);
        let ours = v(r#"{"a":3,"b":{"x":1,"y":3},"c":[2]}"#);
        assert_eq!(
            merge3(&base, ours, &theirs),
            v(r#"{"a":3,"b":{"x":2,"y":3},"c":[2],"e":1}"#)
        );
        assert_eq!(merge3(&base, base.clone(), &theirs), theirs);
    }
    #[test]
    fn a_merged_ui_write_leaves_what_others_wrote_since() {
        let v = |j: &str| parse(j).unwrap();
        let ui = |timeline: &str, transport: &str| UiState {
            timeline: v(timeline).into(),
            transport: v(transport),
            ..Default::default()
        };
        let stored = ui(r#"{"mode":"tracks","nativePps":80}"#, r#"{"time":5,"rate":2}"#);
        let s = stage(
            &StateSnapshot::default(),
            vec![StateOp::Ui {
                project: "P".into(),
                next: stored,
            }],
        );
        let s = stage(
            &s,
            vec![StateOp::UiMerge {
                project: "P".into(),
                // Read before the mode changed; the time is always written.
                base: ui(r#"{"mode":"layers","nativePps":80}"#, "{}"),
                next: ui(r#"{"mode":"layers","nativePps":120}"#, r#"{"time":3}"#),
            }],
        );
        assert_eq!(
            s.ui["P"],
            ui(r#"{"mode":"tracks","nativePps":120}"#, r#"{"time":3,"rate":2}"#)
        );
    }
    #[test]
    fn id_keyed_arrays_merge_item_by_item_and_keep_the_reorderers_order() {
        let v = |j: &str| parse(j).unwrap();
        let base = v(r#"[{"id":"left","size":1},"viewer",{"id":"right","size":1},{"id":"gone"}]"#);
        // They resize `right`, add `bottom` after `right`, drop `gone`.
        let theirs =
            v(r#"[{"id":"left","size":1},"viewer",{"id":"right","size":3},{"id":"bottom"}]"#);
        // We resize `left`, move `viewer` to the front, add `tools` at the end.
        let ours = v(
            r#"["viewer",{"id":"left","size":2},{"id":"right","size":1},{"id":"gone"},{"id":"tools"}]"#,
        );
        assert_eq!(
            merge3(&base, ours, &theirs),
            v(
                r#"["viewer",{"id":"left","size":2},{"id":"right","size":3},{"id":"bottom"},{"id":"tools"}]"#
            )
        );
        // Items without ids (generated controls) stay one value.
        let plain = v(r#"[{"label":"A"}]"#);
        assert_eq!(
            merge3(&plain, v(r#"[{"label":"B"}]"#), &v(r#"[{"label":"C"}]"#)),
            v(r#"[{"label":"B"}]"#)
        );
    }
    #[test]
    fn interface_workspace_catalog_changes_undo_redo_without_touching_other_records() {
        let a = parse(r#"{"id":"a","name":"A"}"#).unwrap();
        let b = parse(r#"{"id":"b","name":"B"}"#).unwrap();
        let s = stage(&StateSnapshot::default(), vec![StateOp::Workspace { record:b.clone(),base:None }]);
        let change = |before,after,trash| StateOp::WorkspaceCatalog {before,after,trash,deleted_at:1.};
        let s = stage(&s,vec![change(vec![],vec![a.clone()],vec![])]);
        assert_eq!(ids(&s,"workspaces"),["b","a"]);
        let s = stage(&s,vec![change(vec![a.clone()],vec![],vec!["a".into()])]);
        assert_eq!(ids(&s,"workspaces"),["b"]);
        assert_eq!(ids(&s,"workspaceTrash"),["a"]);
        let s = stage(&s,vec![change(vec![],vec![a.clone()],vec![])]);
        assert_eq!(ids(&s,"workspaces"),["b","a"]);
        assert!(ids(&s,"workspaceTrash").is_empty());
        let s = stage(&s,vec![change(vec![a],vec![],vec![])]);
        assert_eq!(ids(&s,"workspaces"),["b"]);
        assert!(ids(&s,"workspaceTrash").is_empty());
    }

    #[test]
    fn workspace_records_upsert_in_place_and_archive_to_the_trash_front() {
        let record =
            |id: &str, name: &str| parse(&format!(r#"{{"id":"{id}","name":"{name}"}}"#)).unwrap();
        let s = StateSnapshot::default();
        let s = stage(
            &s,
            vec![StateOp::Workspace {
                record: record("a", "A"),
                base: None,
            }],
        );
        let s = stage(
            &s,
            vec![StateOp::Workspace {
                record: record("b", "B"),
                base: None,
            }],
        );
        let s = stage(
            &s,
            vec![StateOp::Workspace {
                record: record("a", "A2"),
                base: None,
            }],
        );
        assert_eq!(ids(&s, "workspaces"), ["a", "b"]);
        assert_eq!(
            s.settings["workspaces"].as_array().unwrap()[0]
                .get("name")
                .unwrap()
                .as_str(),
            Some("A2")
        );
        let s = stage(
            &s,
            vec![StateOp::ArchiveWorkspace {
                id: "a".into(),
                deleted_at: 5.,
            }],
        );
        assert_eq!(ids(&s, "workspaces"), ["b"]);
        assert_eq!(ids(&s, "workspaceTrash"), ["a"]);
        let trashed = &s.settings["workspaceTrash"].as_array().unwrap()[0];
        assert_eq!(trashed.get("deletedAt"), Some(&Value::Number(5.)));
        assert!(
            s.stage(StateTransaction {
                expected_revision: None,
                ops: vec![StateOp::ArchiveWorkspace {
                    id: "zz".into(),
                    deleted_at: 1.
                }],
            })
            .is_err()
        );
        assert!(
            s.stage(StateTransaction {
                expected_revision: None,
                ops: vec![StateOp::Workspace {
                    record: parse("{}").unwrap(),
                    base: None,
                }],
            })
            .is_err()
        );
    }
}

#[cfg(test)]
mod extension_switch_tests {
    use super::*;
    fn entry(stopped: bool) -> ExtensionEntry {
        let source =
            parse(&format!(r#"{{"hostRecord":{{"stopped":{stopped},"name":"Glow"}}}}"#)).unwrap();
        ExtensionEntry {
            id: "glow".into(),
            installed: true,
            enabled: true,
            version: "1.0.0".into(),
            source,
        }
    }
    /// PM-435: the person's switch is the saved choice; turning it on also
    /// ends a Stop for this run, and turning it off keeps the Stop's mark.
    #[test]
    fn the_switch_is_the_saved_choice_and_turning_on_ends_a_stop() {
        let stopped = entry(true);
        assert!(stopped.stopped_this_run());
        let off = stopped.switched(false);
        assert!(!off.enabled && off.stopped_this_run());
        let on = off.switched(true);
        assert!(on.enabled && !on.stopped_this_run());
        let name = |e: &ExtensionEntry| e.source.get("hostRecord").and_then(|r| r.get("name")).cloned();
        assert_eq!(name(&on), name(&stopped), "the rest of its record stays");
        let mut extensions = BTreeMap::new();
        extensions.insert("glow".to_owned(), entry(false));
        let state = StateSnapshot {
            extensions: Arc::new(extensions),
            ..StateSnapshot::default()
        };
        let Some(StateTransaction { ops, .. }) = switch_extension(&state, "glow", false) else {
            panic!("a known extension switches");
        };
        assert!(matches!(&ops[..], [StateOp::Extension(e)] if !e.enabled && e.id == "glow"));
        assert!(switch_extension(&state, "unknown", false).is_none());
    }
    fn installed(id: &str, enabled: bool) -> ExtensionEntry {
        ExtensionEntry {
            id: id.into(),
            installed: true,
            enabled,
            version: "1.0.0".into(),
            source: parse("{}").unwrap(),
        }
    }
    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }
    fn enabled(state: &StateSnapshot) -> Vec<&str> {
        state.extensions.values().filter(|e| e.enabled).map(|e| e.id.as_str()).collect()
    }
    /// A studio turns its extensions on in one write and, when another
    /// workspace is chosen, turns off only what it turned on: the person's
    /// own extension stays on, an ordinary workspace changes nothing, and a
    /// write that lost a race to another window is refused whole.
    #[test]
    fn a_studio_turns_on_its_extensions_and_off_only_what_it_turned_on() {
        let mut extensions = BTreeMap::new();
        for (id, on) in [("pages", false), ("theme", false), ("mine", true)] {
            extensions.insert(id.to_owned(), installed(id, on));
        }
        let state = StateSnapshot {
            revision: 7,
            extensions: Arc::new(extensions),
            ..StateSnapshot::default()
        };
        let studio = ids(&["pages", "theme", "mine", "missing"]);
        assert!(switch_studio(&state, &[], &[]).is_none(), "ordinary layouts");
        let on = switch_studio(&state, &[], &studio).unwrap();
        assert_eq!(on.expected_revision, Some(7));
        let (state, _) = state.stage(on).unwrap();
        assert_eq!(enabled(&state), ["mine", "pages", "theme"]);
        assert_eq!(
            state.settings.get("studioExtensions"),
            parse(r#"["pages","theme"]"#).ok().as_ref()
        );
        assert!(switch_studio(&state, &studio, &studio).is_none(), "a layout edit in the studio");
        // Another studio that shares one extension keeps it on.
        let next = ids(&["theme"]);
        let (moved, _) = state.stage(switch_studio(&state, &studio, &next).unwrap()).unwrap();
        assert_eq!(enabled(&moved), ["mine", "theme"]);
        let (off, _) = moved.stage(switch_studio(&moved, &next, &[]).unwrap()).unwrap();
        assert_eq!(enabled(&off), ["mine"], "the person's own extension stays on");
        assert_eq!(off.settings.get("studioExtensions"), None);
        // Built from a snapshot another write has since replaced: refused whole.
        let stale = switch_studio(&state, &studio, &[]).unwrap();
        assert_eq!(off.stage(stale).unwrap_err(), STATE_CHANGED);
    }
}

#[cfg(test)]
mod tool_defaults_tests {
    use super::*;

    #[test]
    fn default_ui_state_includes_backward_compatible_tool_and_defaults() {
        let ui = UiState::default();
        assert_eq!(ui.tool.get("tool").and_then(Value::as_str), Some("select"));
        assert_eq!(ui.tool.get("toolShape").and_then(Value::as_str), Some("rect"));
        let defaults = tool_defaults_from_ui(&ui);
        assert_eq!(defaults, ToolDefaults::default());
        assert_eq!(defaults.text.font, pm_text::new_text::DEFAULT);
        assert_eq!(defaults.text.weight, 600.0);
        assert_eq!(defaults.text.size, 128.0);
        assert_eq!(defaults.text.color, "#F2F2F2");
        assert!(!defaults.text.italic);
        assert_eq!(defaults.text.align, "left");
        assert_eq!(defaults.text.tracking, -2.0);
        assert_eq!(defaults.text.leading, 1.1);
        assert_eq!(defaults.shape.variant, "rect");
        assert_eq!(defaults.shape.fill, "#4F8EF7");
        assert_eq!(defaults.shape.stroke, "#FFFFFF");
        assert_eq!(defaults.shape.stroke_width, 0.0);
        assert_eq!(defaults.shape.corner_radius, 12.0);
        assert_eq!(defaults.shape.sides, 5);
        assert_eq!(defaults.pen.stroke, "#F2F2F2");
        assert_eq!(defaults.pen.stroke_width, 4.0);
        assert_eq!(defaults.pen.fill, "none");
        assert!(!defaults.pen.closed);
    }

    #[test]
    fn merge_tool_defaults_validates_and_syncs_tool_shape() {
        let mut ui = UiState::default();
        let text_patch = parse(r##"{"font":"Inter","weight":700,"size":96,"color":"#112233","italic":true,"align":"center","tracking":1.5,"leading":1.4}"##).unwrap();
        let updated = merge_tool_defaults(&mut ui.tool, "text", &text_patch).unwrap();
        assert_eq!(updated.get("font").and_then(Value::as_str), Some("Inter"));
        assert_eq!(tool_defaults_from_ui(&ui).text, TextToolDefaults {
            font: "Inter".into(),
            weight: 700.0,
            size: 96.0,
            color: "#112233".into(),
            italic: true,
            align: "center".into(),
            tracking: 1.5,
            leading: 1.4,
        });

        let shape_patch = parse(r##"{"variant":"star","fill":"#FF0000","stroke":"#00FF00","strokeWidth":3.5,"cornerRadius":8,"sides":7}"##).unwrap();
        merge_tool_defaults(&mut ui.tool, "toolShape", &shape_patch).unwrap();
        assert_eq!(ui.tool.get("toolShape").and_then(Value::as_str), Some("star"));
        assert_eq!(tool_defaults_from_ui(&ui).shape.sides, 7);

        let pen_patch = parse(r##"{"stroke":"#AABBCC","strokeWidth":2.5,"fill":"#123456","closed":true}"##).unwrap();
        merge_tool_defaults(&mut ui.tool, "pen", &pen_patch).unwrap();
        let pen = tool_defaults_from_ui(&ui).pen;
        assert_eq!(pen, PenToolDefaults {
            stroke: "#AABBCC".into(),
            stroke_width: 2.5,
            fill: "#123456".into(),
            closed: true,
        });

        assert!(merge_tool_defaults(&mut ui.tool, "unknown", &pen_patch).is_err());
        assert!(merge_tool_defaults(&mut ui.tool, "text", &parse(r#"{"size":0}"#).unwrap()).is_err());
        assert!(merge_tool_defaults(&mut ui.tool, "text", &parse(r#"{"align":"justify"}"#).unwrap()).is_err());
        assert!(merge_tool_defaults(&mut ui.tool, "shape", &parse(r#"{"sides":2}"#).unwrap()).is_err());
        assert!(merge_tool_defaults(&mut ui.tool, "pen", &parse(r#"{"strokeWidth":-1}"#).unwrap()).is_err());
    }

    #[test]
    fn legacy_session_tool_state_is_normalized_with_defaults() {
        let session = parse(r#"{"tool":{"tool":"pen","toolShape":"ellipse"}}"#).unwrap();
        let ui = UiState::from_session(session);
        assert_eq!(ui.tool.get("tool").and_then(Value::as_str), Some("pen"));
        assert_eq!(ui.tool.get("toolShape").and_then(Value::as_str), Some("ellipse"));
        let defaults = tool_defaults_from_ui(&ui);
        assert_eq!(defaults.shape.variant, "ellipse");
        assert_eq!(defaults.text.font, pm_text::new_text::DEFAULT);
    }
}
