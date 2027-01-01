//! Legacy command JSON -> typed kernel commands. A scratch store resolves
//! names, $selection and 1-based references after each preceding command.
//! The real kernel receives the complete batch once, with a revision guard.
//!
//! The scratch store shares the published snapshot's tree and the planner
//! reads it through [`Doc`] (the open composition's layer nodes; one layer as
//! JSON when a result needs it), so a call costs what its commands touch, not
//! the project's size.
use crate::{Error, Result, json_value, model};
use pm_kernel::commands::timing::{TimeEdge, TimingCommand};
use pm_kernel::commands::{
    captions::{AddCaptions, CaptionCommand, CaptionEdit, CaptionFormat, CueSource},
    comps::{CompPatch, NewComp},
    effects::EffectPatch,
    keyframes::{EaseSpec, KeyframeSpec, ReplaceKeyframes, SimplifyScope},
    layers::{AddLayer, LayerPatch, ParentChange},
    masks::{MaskCommand, MaskPatch, MaskShape},
    properties::{KeyMode, SetProperty},
};
use pm_kernel::{
    Command, CommentAuthor, CommentCommand, CompCommand, ContentCommand, DocumentStore,
    EffectCommand, GroupCommand, KeyframeCommand, LayerCommand, LibraryCommand,
    Origin, PropertyCommand,
};
use pm_kernel::commands::transform::FrameFit;
use pm_model::{Node, NodeKind};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Commands accepted beyond the published list, documented in the script types.
pub const MORE_OPERATIONS: &[&str] = &["add_svg", "set_media_ext", "reply_comment", "set_comment_status"];
pub const OPERATIONS: &[&str] = &[
    "set_property",
    "replace_keyframes",
    "simplify_keyframes",
    "set_easing",
    "set_expression",
    "set_content",
    "edit_vector",
    "edit_mask",
    "edit_timing",
    "set_layer",
    "set_composition",
    "add_composition",
    "duplicate_composition",
    "rename_composition",
    "delete_composition",
    "open_composition",
    "add_layer",
    "delete_layers",
    "reorder_layer",
    "group_layers",
    "set_smart_controls",
    "stretch_smart_group",
    "ungroup_layers",
    "move_to_group",
    "add_effect",
    "remove_effect",
    "set_effect",
    "set_transition",
    "set_scene_parameter",
    "create_section",
    "update_section",
    "transform_layers",
    "add_captions",
    "edit_captions",
];
pub struct Batch {
    pub commands: Vec<Command>,
    pub results: Vec<Value>,
    pub descriptions: Vec<String>,
    pub selection: Vec<String>,
}
pub(crate) struct Edits {
    pub batch: Batch,
    pub new_ids: Vec<String>,
    pub changed_layer_ids: Vec<String>,
    pub activity: Vec<(Value, Option<String>)>,
}

#[derive(Clone, Copy)]
pub(crate) struct EditMode {
    pub atomic: bool,
    pub verbose: bool,
}

impl EditMode {
    pub fn parse(args: &Value) -> Result<Self> {
        for key in ["atomic", "verbose"] {
            if args.get(key).is_some_and(|v| !v.is_boolean()) {
                return Err(Error::invalid(format!("Invalid arguments.{key}")));
            }
        }
        Ok(Self { atomic: args["atomic"] != false, verbose: args["verbose"] == true })
    }
}
fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_owned)
}
/// An expression that names nothing Powermove knows is refused with the names
/// it does: applied, it would fail on every frame and change nothing.
fn known_names(expression: Option<&str>) -> Result<()> {
    let Some(problem) = expression
        .filter(|source| !source.is_empty())
        .and_then(pm_kernel::commands::properties::expression_name_diagnostic)
    else {
        return Ok(());
    };
    Err(Error::invalid(format!(
        "{problem} An expression reads time (composition seconds), t (the layer's own), frame, fps, value, idx, layer, comp, PI and Math, and calls sample(layerId, \"position.x\", t) for another layer's property, param(name), wiggle, loop, pingpong, bounce, random, clamp, lerp, linear, ease, motionPath, sin, cos, abs, min, max, floor, round, pow, sqrt and the like."
    )))
}
fn required(v: &Value, k: &str) -> Result<String> {
    text(v, k)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid(format!("{k} is required")))
}
fn number(v: &Value, k: &str, default: f64) -> Result<f64> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_f64()
            .ok_or_else(|| Error::invalid(format!("{k} must be a finite number"))),
    }
}
fn map(v: &Value) -> Result<pm_model::Map> {
    if v.is_null() {
        Ok(Default::default())
    } else {
        model(v)
            .as_object()
            .cloned()
            .ok_or_else(|| Error::invalid("Patch must be an object"))
    }
}
fn index(v: &Value, k: &str) -> Result<usize> {
    v[k].as_u64()
        .map(|v| v as usize)
        .ok_or_else(|| Error::invalid(format!("{k} must be a nonnegative integer")))
}
pub(crate) fn ease(v: &Value) -> Result<Option<EaseSpec>> {
    if v.is_null() {
        Ok(None)
    } else if let Some(s) = v.as_str() {
        Ok(Some(EaseSpec::Preset(s.into())))
    } else {
        let a = v
            .as_array()
            .filter(|a| a.len() == 4)
            .ok_or_else(|| Error::invalid("Easing curve must contain four handles"))?;
        let mut c = [0.; 4];
        for (i, n) in a.iter().enumerate() {
            c[i] = n
                .as_f64()
                .ok_or_else(|| Error::invalid("Invalid easing handle"))?;
        }
        Ok(Some(EaseSpec::Curve(c)))
    }
}
pub fn layer_patch(v: &Value, time: f64) -> Result<LayerPatch> {
    let allowed = [
        "name",
        "from",
        "duration",
        "visible",
        "locked",
        "shy",
        "solo",
        "blend",
        "motionBlur",
        "parent",
        "matteSource",
        "color",
        "labelColor",
        "collapsed",
        "audioRole",
        "threeD",
        "scaleLinked",
        "separateDimensions",
        "continuousRaster",
        "effectSpace",
    ];
    let o = v
        .as_object()
        .ok_or_else(|| Error::invalid("Layer patch must be an object"))?;
    for k in o.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(Error::invalid(format!("Layer field {k} is not editable")));
        }
    }
    let num = |k: &str| -> Result<Option<f64>> {
        v.get(k)
            .filter(|v| !v.is_null())
            .map(|_| number(v, k, 0.))
            .transpose()
    };
    Ok(LayerPatch {
        name: text(v, "name"),
        from: num("from")?,
        duration: num("duration")?,
        visible: v["visible"].as_bool(),
        locked: v["locked"].as_bool(),
        shy: v["shy"].as_bool(),
        solo: v["solo"].as_bool(),
        blend: text(v, "blend"),
        motion_blur: v["motionBlur"].as_bool(),
        parent: v.get("parent").map(|p| ParentChange {
            parent: p.as_str().map(str::to_owned),
            time,
        }),
        matte_source: v.get("matteSource").map(|p| p.as_str().map(str::to_owned)),
        color: text(v, "color"),
        label_color: match v.get("labelColor") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(value) => Some(Some(value.as_str()
                .filter(|s| pm_kernel::commands::layers::valid_label_color(s))
                .ok_or_else(|| Error::invalid("labelColor must be a label name or #rrggbb"))?
                .to_owned())),
        },
        collapsed: v["collapsed"].as_bool(),
        audio_role: v.get("audioRole").map(|r| r.as_str().map(str::to_owned)),
        three_d: v["threeD"].as_bool(),
        scale_linked: v["scaleLinked"].as_bool(),
        separate_dimensions: v["separateDimensions"].as_bool(),
        continuous_raster: v["continuousRaster"].as_bool(),
        effect_space: match v["effectSpace"].as_str() {
            None => None,
            Some("source") => Some(pm_kernel::commands::layers::EffectSpace::Source),
            Some("composition") => Some(pm_kernel::commands::layers::EffectSpace::Composition),
            _ => return Err(Error::invalid("Invalid effectSpace")),
        },
        time,
    })
}
fn comp_patch(v: &Value) -> Result<CompPatch> {
    let allowed = [
        "name",
        "width",
        "height",
        "fps",
        "duration",
        "background",
        "backgroundFill",
        "shutter",
        "workArea",
        "colorDepth",
        "output",
        "masteringPeak",
        "audioGain",
        "audioLimit",
        "audioFx",
    ];
    let o = v
        .as_object()
        .ok_or_else(|| Error::invalid("Composition patch must be an object"))?;
    for k in o.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(Error::invalid(format!(
                "Composition field {k} is not editable"
            )));
        }
    }
    let num = |k: &str| -> Result<Option<f64>> {
        v.get(k)
            .filter(|v| !v.is_null())
            .map(|_| number(v, k, 0.))
            .transpose()
    };
    let work_area = if let Some(a) = v.get("workArea") {
        let a = a
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or_else(|| Error::invalid("workArea must contain start and end"))?;
        Some((
            a[0].as_f64()
                .ok_or_else(|| Error::invalid("Invalid workArea"))?,
            a[1].as_f64()
                .ok_or_else(|| Error::invalid("Invalid workArea"))?,
        ))
    } else {
        None
    };
    Ok(CompPatch {
        name: text(v, "name"),
        width: num("width")?,
        height: num("height")?,
        fps: num("fps")?,
        duration: num("duration")?,
        background: text(v, "background"),
        background_fill: v.get("backgroundFill").map(model),
        shutter: num("shutter")?,
        work_area,
        color_depth: v["colorDepth"].as_u64().map(|v| v as u32),
        hdr: None,
        mastering_peak: num("masteringPeak")?,
        output: v
            .get("output")
            .map(|o| {
                o.as_str()
                    .and_then(pm_kernel::commands::comps::ProjectOutput::parse)
                    .ok_or_else(|| Error::invalid("output must be sdr, pq or hlg"))
            })
            .transpose()?,
        audio_gain: num("audioGain")?,
        audio_limit: match v.get("audioLimit") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(_) => Some(Some(number(v, "audioLimit", 0.)?)),
        },
        audio_fx: v.get("audioFx").map(model),
        export_defaults: None,
    })
}
/// The planning document at one point of a batch, read where the realized
/// project would be: the open composition's layers (`layers`) and
/// the project's library. Holding the snapshot keeps it readable after the
/// scratch store moves on.
struct Doc(pm_kernel::Snapshot);
impl Doc {
    fn of(store: &DocumentStore) -> Doc {
        Doc(store.snapshot())
    }
    fn root(&self) -> Option<&pm_model::Node> {
        self.0.document.root()
    }
    fn comp(&self) -> Option<&pm_model::Node> {
        let root = self.root()?;
        pm_kernel::model::comp_node(root, pm_kernel::model::open_comp_id(root).as_deref())
    }
    fn layers(&self) -> impl Iterator<Item = &pm_model::Node> {
        self.comp()
            .into_iter()
            .flat_map(pm_kernel::model::layers_of)
    }
    fn layer_node(&self, id: &str) -> Option<&pm_model::Node> {
        self.layers().find(|l| text_of(l.get("id")) == Some(id))
    }
    /// One layer of the open composition as JSON.
    fn layer(&self, id: &str) -> Option<Value> {
        self.layer_node(id).map(|l| json_value(&l.to_value()))
    }
    fn layer_ids(&self) -> std::collections::HashSet<&str> {
        self.layers().filter_map(|l| text_of(l.get("id"))).collect()
    }
    fn comp_field(&self, key: &str) -> Value {
        self.comp()
            .and_then(|c| c.get(key))
            .map_or(Value::Null, |v| json_value(&v.to_value()))
    }
    fn root_field(&self, key: &str) -> Value {
        self.root()
            .and_then(|r| r.get(key))
            .map_or(Value::Null, |v| json_value(&v.to_value()))
    }
}
fn text_of(node: Option<&pm_model::Node>) -> Option<&str> {
    match node?.kind() {
        pm_model::NodeKind::String(s) => s.as_str(),
        _ => None,
    }
}
fn resolve(v: &Value, p: &Doc, selection: &[String]) -> Result<String> {
    if p.comp().is_none() {
        return Err(Error::invalid("Missing layers"));
    }
    if v == "$selection" {
        return selection
            .first()
            .cloned()
            .ok_or_else(|| Error::invalid("No selected layer"));
    }
    if let Some(n) = v.as_u64() {
        return p
            .layers()
            .nth(n.wrapping_sub(1) as usize)
            .and_then(|l| text_of(l.get("id")))
            .map(str::to_owned)
            .ok_or_else(|| Error::invalid("Layer index not found"));
    }
    let s = v
        .as_str()
        .ok_or_else(|| Error::invalid("Layer target is required"))?;
    if p.layer_node(s).is_some() {
        return Ok(s.into());
    }
    let mut matches = p
        .layers()
        .filter(|l| match l.get("name").map(pm_model::Node::kind) {
            Some(pm_model::NodeKind::String(n)) => n.to_string_lossy().eq_ignore_ascii_case(s),
            _ => false,
        });
    match (matches.next(), matches.next()) {
        (Some(l), None) => Ok(text_of(l.get("id")).unwrap_or_default().into()),
        _ => Err(Error::invalid(format!("Layer not found or ambiguous: {s}"))),
    }
}
fn targets(c: &Value, p: &Doc, selection: &[String]) -> Result<Vec<String>> {
    if let Some(a) = c["targets"].as_array() {
        a.iter().map(|v| resolve(v, p, selection)).collect()
    } else if let Some(t) = c.get("target") {
        if t == "$selection" {
            Ok(selection.to_vec())
        } else {
            Ok(vec![resolve(t, p, selection)?])
        }
    } else {
        Ok(selection.to_vec())
    }
}
/// The tagged harness cleans the entire batch before revision admission or
/// command semantics. In particular a malformed later command cannot expose a
/// stale-revision/earlier-target error or apply a prefix of a batch.
pub fn clean_commands(raw: &[Value]) -> Result<Vec<Value>> {
    if raw.is_empty() {
        return Err(Error::invalid(
            "No valid Powermove edit commands were supplied.",
        ));
    }
    raw.iter().enumerate().map(|(index, raw)| clean_command(raw, index, true)).collect()
}

fn command_fields(kind: &str) -> Option<&'static [String]> {
    static FIELDS: std::sync::OnceLock<std::collections::HashMap<String, Vec<String>>> =
        std::sync::OnceLock::new();
    let map = FIELDS.get_or_init(|| {
        crate::catalog::catalog()["commandFields"]
            .as_object()
            .map(|obj| {
                obj.iter()
                    .map(|(k, v)| {
                        let list = v
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect();
                        (k.clone(), list)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
    map.get(kind).map(Vec::as_slice)
}

fn clean_command(raw: &Value, index: usize, atomic: bool) -> Result<Value> {
    const LIMIT: usize = 1_000_000;
    let suffix = if atomic {
        " No commands were applied."
    } else {
        ""
    };
    let invalid = || {
        Error::invalid(format!(
            "Invalid or oversized command at index {index}.{suffix} Each command must be valid JSON with a supported type and at most {LIMIT} characters."
        ))
    };
    let source = if let Some(text) = raw.as_str() {
        if text.encode_utf16().count() > LIMIT {
            return Err(invalid());
        }
        serde_json::from_str::<Value>(text).map_err(|_| invalid())?
    } else {
        raw.clone()
    };
    let Some(kind) = source["type"]
        .as_str()
        .filter(|k| OPERATIONS.contains(k) || MORE_OPERATIONS.contains(k))
    else {
        let Some(given) = source["type"].as_str() else {
            return Err(invalid());
        };
        let hint = nearest(given, OPERATIONS.iter().copied())
            .map(|n| format!(" Did you mean {n}?"))
            .unwrap_or_default();
        return Err(Error::invalid(format!(
            "Unknown command type \"{given}\" at index {index}.{suffix}{hint} Types: {}.",
            OPERATIONS.join(", ")
        )));
    };
    let fields = command_fields(kind).ok_or_else(invalid)?;
    // A field the command doesn't take is refused, not dropped: a
    // misspelt `params` used to apply the effect with every default and
    // report ok.
    if let Some(obj) = source.as_object() {
        let has_unknown = obj
            .keys()
            .any(|k| k != "type" && !fields.iter().any(|f| f == k));
        if has_unknown {
            let unknown: Vec<&str> = obj
                .keys()
                .map(String::as_str)
                .filter(|k| *k != "type" && !fields.iter().any(|f| f == *k))
                .collect();
            let takes = fields.iter().map(String::as_str).filter(|f| *f != "type");
            let hints = unknown
                .iter()
                .filter_map(|k| {
                    nearest(k, takes.clone()).map(|n| format!(" Did you mean {n} for {k}?"))
                })
                .collect::<String>();
            return Err(Error::invalid(format!(
                "{kind} at index {index} has no field {}.{suffix}{hints} {kind} takes {}.",
                unknown.join(", "),
                takes.collect::<Vec<_>>().join(", ")
            )));
        }
    }
    let mut cleaned = serde_json::Map::with_capacity(fields.len());
    for key in fields {
        if let Some(value) = source.get(key.as_str()) {
            cleaned.insert(key.clone(), value.clone());
        }
    }
    let mut command = Value::Object(cleaned);
    if approx_json_bytes(&command, LIMIT / 2) > LIMIT / 2 {
        let serialized = pm_model::json::to_canonical_string(&model(&command));
        if serialized.encode_utf16().count() > LIMIT {
            return Err(invalid());
        }
    }
    if ["replace_keyframes", "set_easing"].contains(&kind) && !command["keyframes"].is_array() {
        return Err(invalid());
    }
    if kind == "add_layer" && command.get("from").is_none() {
        command["from"] = json!(0);
    }
    if kind == "create_section" {
        if !command["section"]["layers"].is_array() {
            return Err(invalid());
        }
        if let Some(section) = command["section"].as_object_mut() {
            for key in ["__proto__", "prototype", "constructor"] {
                section.remove(key);
            }
        }
    }
    if kind == "update_section"
        && (!truthy(&command["sectionId"])
            || command["layers"].as_array().is_none_or(|l| l.is_empty()))
    {
        return Err(invalid());
    }
    if ["set_property", "replace_keyframes"].contains(&kind) {
        command["preserveHandEdits"] = json!(command["preserveHandEdits"] != false);
    }
    Ok(command)
}
fn approx_json_bytes(value: &Value, cap: usize) -> usize {
    let mut stack = vec![value];
    let mut total = 0usize;
    while let Some(v) = stack.pop() {
        total += match v {
            Value::Null | Value::Bool(_) => 5,
            Value::Number(_) => 24,
            Value::String(s) => s.len() + 2,
            Value::Array(arr) => {
                stack.extend(arr.iter());
                arr.len() + 2
            }
            Value::Object(obj) => {
                for (k, val) in obj {
                    total += k.len() + 4;
                    stack.push(val);
                }
                2
            }
        };
        if total > cap {
            return total;
        }
    }
    total
}

/// The closest name to a misspelt one: a plural/prefix form or at most two
/// edits away.
pub(crate) fn nearest<'a>(given: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    fn distance(a: &str, b: &str) -> usize {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut prev = row[0];
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let cur = row[j + 1];
                row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
                prev = cur;
            }
        }
        row[b.len()]
    }
    let lower = given.to_ascii_lowercase();
    names
        .map(|n| {
            let l = n.to_ascii_lowercase();
            let shared = l
                .chars()
                .zip(lower.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let close = l.starts_with(&lower)
                || lower.starts_with(&l)
                || (shared >= 4 && shared * 2 >= lower.len().min(l.len()));
            let score = if close { 0 } else { distance(&lower, &l) };
            (score, n)
        })
        .filter(|(score, n)| *score <= 2.min(n.len() / 2))
        .min_by_key(|(score, _)| *score)
        .map(|(_, n)| n)
}
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.0),
        _ => true,
    }
}

pub fn plan(project: &Value, selection: &[String], raw: &[Value], time: f64) -> Result<Batch> {
    plan_with_definitions(project, selection, raw, time, None)
}
pub fn plan_with_definitions(
    project: &Value,
    selection: &[String],
    raw: &[Value],
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
) -> Result<Batch> {
    let cleaned = clean_commands(raw)?;
    plan_cleaned_with_definitions(project, selection, &cleaned, time, state)
}

pub(crate) fn plan_cleaned_with_definitions(
    project: &Value,
    selection: &[String],
    cleaned: &[Value],
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
) -> Result<Batch> {
    plan_on(
        DocumentStore::new_untitled(model(project)),
        selection,
        cleaned.iter().cloned().map(Ok),
        time,
        state,
        None,
    )
    .map(|edits| edits.batch)
}

/// Plans against the kernel's published snapshot (shared, never copied).
pub(crate) fn plan_snapshot(
    snapshot: &pm_kernel::Snapshot,
    selection: &[String],
    cleaned: &[Value],
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
) -> Result<Batch> {
    plan_on(
        DocumentStore::scratch(snapshot),
        selection,
        cleaned.iter().cloned().map(Ok),
        time,
        state,
        None,
    )
    .map(|edits| edits.batch)
}

/// Kernel commands for pm.edit's typed commands, planned against a
/// published snapshot: the write path extensions share with agent scripts.
pub fn plan_for_extension(
    snapshot: &pm_kernel::Snapshot,
    selection: &[String],
    raw: &[Value],
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
) -> std::result::Result<Vec<Command>, String> {
    let cleaned = clean_commands(raw).map_err(|e| e.to_string())?;
    plan_snapshot(snapshot, selection, &cleaned, time, state)
        .map(|batch| batch.commands)
        .map_err(|e| e.to_string())
}

pub(crate) fn plan_edits(
    snapshot: &pm_kernel::Snapshot,
    selection: &[String],
    cleaned: Vec<Result<Value>>,
    time: f64,
    state: &pm_kernel::state::StateSnapshot,
    mode: EditMode,
) -> Result<Edits> {
    let mut scratch = DocumentStore::scratch(snapshot);
    scratch.set_runtime_state(state.clone(), None);
    plan_edits_on_store(
        &mut scratch,
        None,
        selection,
        cleaned.into_iter(),
        time,
        Some(state),
        Some(mode),
    )
}

pub(crate) fn plan_edits_on_store(
    scratch: &mut DocumentStore,
    gesture: Option<pm_kernel::GestureId>,
    selection: &[String],
    cleaned: impl Iterator<Item = Result<Value>>,
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
    mode: Option<EditMode>,
) -> Result<Edits> {
    plan_on_store(scratch, gesture, selection, cleaned, time, state, mode)
}

/// Signs the comment edits among `edits` with the agent making them; a
/// caller can't name itself (`agent` is no field of either command).
pub(crate) fn sign_comments(edits: &mut [Result<Value>], agent: &str) {
    for c in edits.iter_mut().flatten() {
        if matches!(c["type"].as_str(), Some("reply_comment" | "set_comment_status")) {
            c["agent"] = json!(agent);
        }
    }
}
fn comment_author(c: &Value) -> CommentAuthor {
    CommentAuthor::agent(c["agent"].as_str().unwrap_or("Agent"))
}
fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or_default()
}

pub(crate) fn prepare_edits(args: &Value, mode: EditMode) -> Result<Vec<Result<Value>>> {
    let raw = args["commands"].as_array().map(Vec::as_slice).unwrap_or_default();
    if mode.atomic || raw.is_empty() {
        return Ok(clean_commands(raw)?.into_iter().map(Ok).collect());
    }
    Ok(raw.iter().enumerate().map(|(index, raw)| clean_command(raw, index, false)).collect())
}

fn plan_on(
    mut scratch: DocumentStore,
    selection: &[String],
    cleaned: impl Iterator<Item = Result<Value>>,
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
    mode: Option<EditMode>,
) -> Result<Edits> {
    if let Some(state) = state {
        scratch.set_runtime_state(state.clone(), None);
    }
    plan_on_store(&mut scratch, None, selection, cleaned, time, state, mode)
}

fn plan_on_store(
    scratch: &mut DocumentStore,
    gesture: Option<pm_kernel::GestureId>,
    selection: &[String],
    cleaned: impl Iterator<Item = Result<Value>>,
    time: f64,
    state: Option<&pm_kernel::state::StateSnapshot>,
    mode: Option<EditMode>,
) -> Result<Edits> {
    let mut batch = Batch {
        commands: vec![],
        results: vec![],
        descriptions: vec![],
        selection: selection.to_vec(),
    };
    let before = mode.map(|_| Doc::of(scratch));
    let compact = mode.is_some_and(|mode| !mode.verbose);
    let mut other_ids = Vec::new();
    let mut activity = Vec::new();
    let mut plan = |scratch: &mut DocumentStore, batch: &mut Batch, command_index: usize, mut c: Value| -> Result<()> {
        let kind = c["type"].as_str().unwrap().to_owned();
        let p = Doc::of(scratch);
        let target = || resolve(&c["target"], &p, &batch.selection);
        let mut data = Value::Null;
        let cmd: Command = match kind.as_str() {
            "set_property" => {
                let id = target()?;
                let path = required(&c, "path")?;
                if let Some((definition, key)) = effect_parameter(state, &p, &id, &path) {
                    check_grade_value(&definition, &key, &c["value"])?;
                }
                let mut s =
                    SetProperty::new(&id, &path, model(&c["value"]), number(&c, "time", time)?);
                s.mode = match c["mode"].as_str() {
                    None | Some("auto") => KeyMode::Auto,
                    Some("static") => KeyMode::Static,
                    Some("keyframe") => KeyMode::Keyframe,
                    _ => return Err(Error::invalid("Unknown property mode")),
                };
                s.ease = ease(&c["ease"])?;
                s.hold = c["hold"].as_bool();
                s.preserve_hand_edits = c["preserveHandEdits"] != false;
                c["preserveHandEdits"] = json!(s.preserve_hand_edits);
                data = json!({"id":id,"channel":path,"value":c["value"]});
                PropertyCommand::Set(s).into()
            }
            "transform_layers" => LayerCommand::TransformLayers {
                transform: model(&c["transform"]),
                state: if c["state"].is_object() {
                    model(&c["state"])
                } else {
                    pm_model::Value::Object(Default::default())
                },
                selection: batch.selection.clone(),
                time,
            }
            .into(),
            "set_expression" => {
                let id = target()?;
                let channel = required(&c, "path")?;
                let expression = text(&c, "expression").filter(|s| !s.is_empty());
                known_names(expression.as_deref())?;
                data = json!({"id":id,"channel":channel,"expression":expression});
                PropertyCommand::SetExpression {
                    layer_id: id,
                    channel,
                    expression,
                }
                .into()
            }
            "replace_keyframes" => {
                let id = target()?;
                let channel = required(&c, "path")?;
                if let Some((definition, key)) = effect_parameter(state, &p, &id, &channel) {
                    for k in c["keyframes"].as_array().into_iter().flatten() {
                        check_grade_value(&definition, &key, &k["value"])?;
                    }
                }
                let keys = c["keyframes"]
                    .as_array()
                    .ok_or_else(|| Error::invalid("keyframes must be an array"))?
                    .iter()
                    .map(|k| {
                        let mut spec =
                            KeyframeSpec::new(number(k, "time", 0.)?, model(&k["value"]));
                        spec.ease = ease(&k["ease"])?;
                        spec.hold = k["hold"] == true;
                        spec.id = text(k, "id");
                        spec.temporal = k.get("temporal").map(model);
                        spec.spring = k
                            .get("spring")
                            .map(|v| if v.is_null() { None } else { Some(model(v)) });
                        if let Some(a) = k["handles"].as_array() {
                            if a.len() != 4 {
                                return Err(Error::invalid("Expected four keyframe handles"));
                            }
                            let mut h = [0.; 4];
                            for (i, v) in a.iter().enumerate() {
                                h[i] = v
                                    .as_f64()
                                    .ok_or_else(|| Error::invalid("Invalid keyframe handle"))?;
                            }
                            spec.handles = Some(h);
                        }
                        Ok(spec)
                    })
                    .collect::<Result<Vec<_>>>()?;
                known_names(c["expression"].as_str())?;
                c["preserveHandEdits"] = json!(c["preserveHandEdits"] != false);
                data = json!({"id":id,"channel":channel});
                KeyframeCommand::Replace(Box::new(ReplaceKeyframes {
                    layer_id: id,
                    channel,
                    keyframes: keys,
                    replace: c["replace"] != false,
                    expression: c.get("expression").map(|v| v.as_str().map(str::to_owned)),
                    preserve_hand_edits: c["preserveHandEdits"] != false,
                    time,
                }))
                .into()
            }
            "set_easing" => {
                let key_ids = c["keyframes"]
                    .as_array()
                    .ok_or_else(|| Error::invalid("keyframes must be an array"))?
                    .iter()
                    .map(|k| {
                        k.as_str()
                            .map(str::to_owned)
                            .ok_or_else(|| Error::invalid("Keyframe ids must be strings"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                data = json!({"keyframes":key_ids.len()});
                KeyframeCommand::SetEasing {
                    key_ids,
                    curve: ease(&c["curve"])?.ok_or_else(|| Error::invalid("curve is required"))?,
                }
                .into()
            }
            "simplify_keyframes" => {
                let scope = match c["scope"].as_str() {
                    Some("project") => SimplifyScope::All,
                    Some("layers") => SimplifyScope::Layers(targets(&c, &p, &batch.selection)?),
                    Some("properties") => SimplifyScope::Properties(
                        c["properties"]
                            .as_array()
                            .ok_or_else(|| Error::invalid("properties are required"))?
                            .iter()
                            .map(|r| {
                                Ok((
                                    resolve(&r["layerId"], &p, &batch.selection)?,
                                    required(r, "path")?,
                                ))
                            })
                            .collect::<Result<_>>()?,
                    ),
                    _ => return Err(Error::invalid("Invalid simplification scope")),
                };
                KeyframeCommand::Simplify { scope }.into()
            }
            // `{fit}` places the layer in the frame (Layer ▸ Transform's
            // command); it goes on its own, apart from the layer's fields.
            "set_layer" if c["patch"].get("fit").is_some() => {
                let id = target()?;
                let word = c["patch"]["fit"].as_str().unwrap_or_default();
                if c["patch"].as_object().is_some_and(|o| o.len() > 1) {
                    return Err(Error::invalid(
                        "set_layer: send fit in a patch of its own (\"fit\": \"frame\" | \"fill\" | \"centre\")",
                    ));
                }
                let fit = FrameFit::from_word(word).ok_or_else(|| {
                    Error::invalid(format!(
                        "set_layer: fit is \"frame\", \"fill\" or \"centre\"; got {}",
                        c["patch"]["fit"]
                    ))
                })?;
                data = json!({"id":id,"keys":["fit"]});
                pm_kernel::TransformCommand::Frame {
                    layer_ids: vec![id],
                    fit,
                    time: number(&c, "time", time)?,
                }
                .into()
            }
            "set_layer" => {
                let id = target()?;
                let mut patch = layer_patch(&c["patch"], number(&c, "time", time)?)?;
                if let Some(ref mut parent) = patch.parent
                    && let Some(ref s) = parent.parent
                {
                    parent.parent = Some(resolve(&json!(s), &p, &batch.selection)?);
                }
                data = json!({"id":id,"keys":c["patch"].as_object().unwrap().keys().collect::<Vec<_>>()});
                LayerCommand::Set {
                    layer_id: id,
                    patch,
                }
                .into()
            }
            "add_captions" => {
                let id = text(&c, "id").unwrap_or_else(|| pm_kernel::new_id("L"));
                c["id"] = json!(id);
                let source = caption_source(&mut c, true)?;
                data = json!({"id":id});
                CaptionCommand::Add(Box::new(AddCaptions {
                    id,
                    name: text(&c, "name"),
                    source,
                    style: c.get("style").filter(|v| !v.is_null()).map(model),
                    language: text(&c, "language"),
                    from: c
                        .get("from")
                        .filter(|v| !v.is_null())
                        .map(|_| number(&c, "from", 0.))
                        .transpose()?,
                    duration: c
                        .get("duration")
                        .filter(|v| !v.is_null())
                        .map(|_| number(&c, "duration", 0.))
                        .transpose()?,
                    index: c
                        .get("index")
                        .filter(|v| !v.is_null())
                        .map(|_| index(&c, "index"))
                        .transpose()?,
                    comp: None,
                }))
                .into()
            }
            "edit_captions" => {
                let id = target()?;
                let edit = match c["op"].as_str() {
                    Some("replace") => CaptionEdit::Replace(caption_source(&mut c, false)?),
                    Some("insert") => {
                        reserve_insert_ids(&mut c, &p, &id);
                        caption_ids(&mut c);
                        CaptionEdit::Insert(model(&c["cues"]))
                    }
                    Some("update") => CaptionEdit::Update(model(&c["cues"])),
                    Some("delete") => CaptionEdit::Delete(caption_target_ids(&c)?),
                    Some("split") => {
                        let tail_id = pm_kernel::new_id("cue");
                        data = json!({"id":id,"tailId":tail_id});
                        CaptionEdit::SplitWithId {
                            id: required(&c, "id")?,
                            at: number(&c, "at", 0.)?,
                            tail_id,
                        }
                    }
                    Some("merge") => CaptionEdit::Merge(caption_target_ids(&c)?),
                    Some("move") => {
                        let by = number(&c, "by", 0.)?;
                        if c.get("ids").is_none_or(Value::is_null) {
                            CaptionEdit::MoveAll { by }
                        } else {
                            CaptionEdit::Move {
                                ids: caption_target_ids(&c)?,
                                by,
                            }
                        }
                    }
                    Some("import") => CaptionEdit::Import {
                        source: caption_source(&mut c, false)?,
                        replace: c["replace"] != false,
                    },
                    Some("style") => CaptionEdit::Style {
                        style: model(&c["style"]),
                        language: text(&c, "language"),
                    },
                    _ => {
                        return Err(Error::invalid(format!(
                            "Unknown captions operation: {}",
                            c["op"]
                        )));
                    }
                };
                if data.is_null() {
                    data = json!({"id":id});
                }
                if let Some(language) = c.get("language") {
                    CaptionCommand::EditWithLanguage {
                        layer_id: id,
                        edit,
                        language: (!language.is_null()).then(|| caption_text(language)),
                    }
                    .into()
                } else {
                    CaptionCommand::Edit { layer_id: id, edit }.into()
                }
            }
            "edit_vector" => {
                let id = target()?;
                data = json!({"id":id,"pathId":c["pathId"],"action":c["action"]});
                if c["action"] == "addAnimator" && c["patch"].is_object() {
                    if c["patch"]["id"].is_null() {
                        c["patch"]["id"] = json!(pm_kernel::new_id("sa"));
                    }
                    data["animatorId"] = c["patch"]["id"].clone();
                }
                crate::vector_commands::plan(&c, id, time)?
            }
            "add_svg" => {
                let at = number(&c, "from", 0.)?;
                let (w, h) = comp_size(&p);
                let end = p.comp_field("dur").as_f64().unwrap_or(5.0);
                let (command, drawn) = crate::vector_commands::draw(&c, at, end, (w, h))?;
                data = drawn;
                command
            }
            // Layer masks (w263): add, remove, set (mode, on, inverted,
            // name) and reorder; a mask's shape, feather and the rest are
            // `m.<id>.<field>` properties (set_property, replace_keyframes).
            "edit_mask" => {
                let id = target()?;
                let mask_id = || required(&c, "maskId");
                let action = required(&c, "action")?;
                let mask: Command = match action.as_str() {
                    "add" => {
                        let mask_id = text(&c, "maskId").unwrap_or_else(|| pm_kernel::new_id("K"));
                        let shape = match c["shape"].as_str() {
                            None | Some("rect") => MaskShape::Rect,
                            Some("ellipse") => MaskShape::Ellipse,
                            Some(other) => {
                                return Err(Error::invalid(format!(
                                    "Unknown mask shape {other}: rect or ellipse"
                                )));
                            }
                        };
                        data = json!({"id":id,"maskId":mask_id});
                        MaskCommand::Add {
                            layer_id: id,
                            mask_id,
                            shape,
                        }
                        .into()
                    }
                    "remove" => {
                        let mask_id = mask_id()?;
                        data = json!({"id":id,"maskId":mask_id});
                        MaskCommand::Remove {
                            layer_id: id,
                            mask_ids: vec![mask_id],
                        }
                        .into()
                    }
                    "set" => {
                        let mask_id = mask_id()?;
                        let patch = &c["patch"];
                        data = json!({"id":id,"maskId":mask_id});
                        MaskCommand::Set {
                            layer_id: id,
                            mask_id,
                            patch: MaskPatch {
                                mode: text(patch, "mode"),
                                on: patch["on"].as_bool(),
                                inverted: patch["inverted"].as_bool(),
                                name: text(patch, "name"),
                                time: number(&c, "time", time)?,
                            },
                        }
                        .into()
                    }
                    "reorder" => {
                        let mask_id = mask_id()?;
                        data = json!({"id":id,"maskId":mask_id});
                        MaskCommand::Reorder {
                            layer_id: id,
                            mask_id,
                            index: index(&c, "index")?,
                        }
                        .into()
                    }
                    other => {
                        return Err(Error::invalid(format!(
                            "Unknown mask action {other}: add, remove, set or reorder"
                        )));
                    }
                };
                mask
            }
            // The editor's timing edits (w263): Roll an edit point (both
            // sides of a cut move together), Slide a clip between its
            // neighbours, and Speed/Duration with Maintain Audio Pitch.
            "edit_timing" => {
                let action = required(&c, "action")?;
                // Several clips at once: `targets` (else `target`).
                let many = || -> Result<Vec<String>> {
                    if c["targets"].is_array() {
                        targets(&c, &p, &batch.selection)
                    } else {
                        Ok(vec![target()?])
                    }
                };
                let edge = || match c["edge"].as_str() {
                    Some("in") => Ok(TimeEdge::In),
                    Some("out") => Ok(TimeEdge::Out),
                    _ => Err(Error::invalid("The edge is \"in\" or \"out\"")),
                };
                let at = |k: &str| {
                    c[k].as_f64()
                        .filter(|v| v.is_finite())
                        .ok_or_else(|| Error::invalid(format!("{k} must be a finite number")))
                };
                // The clip-level timing edits a timeline makes (a drag, a
                // trim, a blade, a lift), each checked by the kernel as the
                // built-in timeline's are.
                let generic = match action.as_str() {
                    "move" => Some(TimingCommand::Move { layer_ids: many()?, delta: at("delta")? }),
                    "moveTo" => Some(TimingCommand::MoveInTo { layer_ids: many()?, time: at("time")? }),
                    "moveEndTo" => Some(TimingCommand::MoveOutTo { layer_ids: many()?, time: at("time")? }),
                    "trimIn" => Some(TimingCommand::TrimIn { layer_ids: many()?, time: at("time")? }),
                    "trimOut" => Some(TimingCommand::TrimOut { layer_ids: many()?, time: at("time")? }),
                    "slip" => Some(TimingCommand::Slip { layer_id: target()?, source_in: at("sourceIn")? }),
                    "rippleTrim" => Some(TimingCommand::RippleTrim { layer_ids: many()?, edge: edge()?, time: at("time")? }),
                    "split" => {
                        let ids = many()?;
                        let new_ids: Vec<String> = match (&c["newId"], ids.len()) {
                            (Value::String(id), 1) => vec![id.clone()],
                            _ => ids.iter().map(|_| pm_kernel::new_id("L")).collect(),
                        };
                        data = json!({"ids":ids,"action":"split","newIds":new_ids});
                        Some(TimingCommand::Split { layer_ids: ids, time: at("time")?, new_ids })
                    }
                    "removeRange" => Some(TimingCommand::RemoveRange {
                        layer_ids: many()?,
                        start: at("start")?,
                        end: at("end")?,
                        close: c["close"].as_bool().unwrap_or(false),
                    }),
                    // Which track each clip sits on (0 is the first video
                    // track), held as the timeline shows them.
                    "track" => {
                        let lanes: Vec<(String, u32)> = match c["lanes"].as_object() {
                            Some(lanes) => lanes
                                .iter()
                                .map(|(id, n)| {
                                    n.as_u64()
                                        .map(|n| (id.clone(), n as u32))
                                        .ok_or_else(|| Error::invalid("A lane is a track number from 0"))
                                })
                                .collect::<Result<_>>()?,
                            None => {
                                let n = c["track"]
                                    .as_u64()
                                    .ok_or_else(|| Error::invalid("track is a track number from 0"))?;
                                many()?.into_iter().map(|id| (id, n as u32)).collect()
                            }
                        };
                        Some(TimingCommand::PinTracks { lanes })
                    }
                    _ => None,
                };
                if let Some(command) = generic {
                    if data.is_null() {
                        data = json!({"action":action});
                    }
                    command.into()
                } else {
                let id = target()?;
                data = json!({"id":id,"action":action});
                match action.as_str() {
                    "roll" => TimingCommand::Roll {
                        layer_id: id,
                        edge: match c["edge"].as_str() {
                            Some("in") => TimeEdge::In,
                            Some("out") => TimeEdge::Out,
                            _ => {
                                return Err(Error::invalid(
                                    "A roll moves the clip's \"in\" or \"out\" edge",
                                ));
                            }
                        },
                        time: number(&c, "time", time)?,
                    }
                    .into(),
                    "slide" => TimingCommand::Slide {
                        layer_id: id,
                        delta: number(&c, "delta", 0.)?,
                    }
                    .into(),
                    "speed" => TimingCommand::SetSpeed {
                        layer_id: id,
                        speed: number(&c, "speed", 1.)?,
                        ripple: c["ripple"].as_bool().unwrap_or(false),
                        keep_pitch: c["keepPitch"].as_bool(),
                    }
                    .into(),
                    other => {
                        return Err(Error::invalid(format!(
                            "Unknown timing action {other}: move, moveTo, moveEndTo, trimIn, trimOut, slip, rippleTrim, split, removeRange, track, roll, slide or speed"
                        )));
                    }
                }
                }
            }
            // A mod's own data on a media asset (`ext.<mod id>`).
            "set_media_ext" => {
                let asset = required(&c, "asset")?;
                if !c["ext"].is_object() {
                    return Err(Error::invalid("ext is an object of mod namespaces"));
                }
                data = json!({"asset":asset});
                pm_kernel::MediaCommand::SetExt { asset_id: asset, ext: model(&c["ext"]) }.into()
            }
            "set_content" => {
                let id = target()?;
                let kind = p
                    .layer(&id)
                    .and_then(|l| l["type"].as_str().map(str::to_owned))
                    .unwrap_or_default();
                check_content_keys(&kind, &c["patch"])?;
                data = json!({"id":id,"keys":c["patch"].as_object().map(|m|m.keys().collect::<Vec<_>>()).unwrap_or_default()});
                ContentCommand::Set {
                    layer_id: id,
                    patch: map(&c["patch"])?,
                    time,
                }
                .into()
            }
            "set_composition" => {
                data = json!({"keys":c["patch"].as_object().map(|m|m.keys().collect::<Vec<_>>()).unwrap_or_default()});
                CompCommand::Set {
                    patch: Box::new(comp_patch(&c["patch"])?),
                }
                .into()
            }
            "add_composition" => {
                let id = text(&c, "id").unwrap_or_else(|| pm_kernel::new_id("C"));
                let size = |k: &str| c.get(k).map(|_| number(&c, k, 0.)).transpose();
                data = json!({"id":id});
                CompCommand::Create {
                    comp_id: id,
                    settings: NewComp {
                        name: text(&c, "name"),
                        width: size("width")?,
                        height: size("height")?,
                        fps: size("fps")?,
                        duration: size("duration")?,
                        background: text(&c, "background"),
                    },
                }
                .into()
            }
            // One composition's own name (set_composition's name is the
            // project's, as in v1).
            "rename_composition" => {
                let name = required(&c, "name")?;
                CompCommand::Settings {
                    comp_id: required(&c, "target")?,
                    settings: pm_kernel::commands::comps::NewComp {
                        name: Some(name),
                        ..Default::default()
                    },
                }
                .into()
            }
            "duplicate_composition" => {
                let id = text(&c, "id").unwrap_or_else(|| pm_kernel::new_id("C"));
                data = json!({"id":id});
                CompCommand::Duplicate {
                    comp_id: required(&c, "target")?,
                    new_id: id,
                }
                .into()
            }
            // Shown in the editor, in the Undo step of the edit that made it.
            "open_composition" => CompCommand::Open {
                comp_id: required(&c, "target")?,
            }
            .into(),
            "delete_composition" => {
                let id = required(&c, "target")?;
                data = json!({"id":id});
                CompCommand::Delete {
                    comp_id: id,
                    fallback: text(&c, "fallback"),
                }
                .into()
            }
            "add_layer" => {
                let id = text(&c, "id").unwrap_or_else(|| pm_kernel::new_id("L"));
                let from = number(&c, "from", 0.)?;
                c["from"] = json!(from);
                if c["layerType"] == "captions"
                    && let Some(content) = c.get_mut("content")
                {
                    caption_ids(content);
                }
                check_content_keys(c["layerType"].as_str().unwrap_or(""), &c["content"])?;
                data = json!({"id":id});
                LayerCommand::Add(Box::new(AddLayer {
                    id,
                    layer_type: required(&c, "layerType")?,
                    comp: None,
                    name: text(&c, "name"),
                    from: Some(from),
                    duration: c
                        .get("duration")
                        .map(|_| number(&c, "duration", 0.))
                        .transpose()?,
                    content: map(&c["content"])?,
                    properties: map(&c["properties"])?,
                    color: text(&c, "color"),
                    index: c.get("index").map(|_| index(&c, "index")).transpose()?,
                    parent: c
                        .get("parent")
                        .filter(|v| !v.is_null())
                        .map(|v| resolve(v, &p, &batch.selection))
                        .transpose()?,
                    blend: text(&c, "blend"),
                    motion_blur: c["motionBlur"].as_bool(),
                    visible: c["visible"].as_bool(),
                    shy: c["shy"].as_bool(),
                    collapsed: c["collapsed"].as_bool(),
                    track: None,
                    time,
                }))
                .into()
            }
            "delete_layers" => {
                let ids = targets(&c, &p, &batch.selection)?;
                data = json!({"ids":ids});
                LayerCommand::DeleteAt {
                    layer_ids: ids,
                    time,
                }
                .into()
            }
            "reorder_layer" => {
                let id = target()?;
                let index = index(&c, "index")?;
                data = json!({"id":id,"index":index});
                LayerCommand::Reorder {
                    layer_id: id,
                    index,
                    time,
                }
                .into()
            }
            "group_layers" => {
                let group_id = pm_kernel::new_id("L");
                data = json!({"id":group_id});
                let layer_ids = targets(&c, &p, &batch.selection)?;
                let name = text(&c, "name");
                if let Some(controls) = c.get("smartControls") {
                    GroupCommand::Smart {
                        group_id,
                        members: Some(layer_ids),
                        name,
                        controls: model(controls),
                    }
                    .into()
                } else {
                    GroupCommand::Group {
                        layer_ids,
                        group_id,
                        name,
                        time,
                    }
                    .into()
                }
            }
            "set_smart_controls" => {
                let group_id = target()?;
                data = json!({"id":group_id});
                GroupCommand::Smart {
                    group_id,
                    members: None,
                    name: None,
                    controls: model(&c["controls"]),
                }
                .into()
            }
            "stretch_smart_group" => {
                let group_id = target()?;
                data = json!({"id":group_id});
                GroupCommand::Stretch {
                    group_id,
                    factor: number(&c, "factor", 0.)?,
                }
                .into()
            }
            "ungroup_layers" => {
                let group_ids = targets(&c, &p, &batch.selection)?;
                let members = p
                    .layers()
                    .filter(|l| {
                        text_of(l.get("group")).is_some_and(|g| group_ids.iter().any(|id| id == g))
                    })
                    .filter_map(|l| text_of(l.get("id")))
                    .collect::<Vec<_>>();
                data = json!({"ids":members});
                GroupCommand::Ungroup { group_ids, time }.into()
            }
            "move_to_group" => {
                let layer_ids = targets(&c, &p, &batch.selection)?;
                let group = if c["group"].is_null() {
                    None
                } else {
                    Some(resolve(&c["group"], &p, &batch.selection)?)
                };
                data = json!({"ids":layer_ids,"group":group});
                GroupCommand::MoveToGroup {
                    layer_ids,
                    group,
                    time,
                }
                .into()
            }
            "add_effect" => {
                let id = target()?;
                let name = required(&c, "effect")?;
                let definition = definition(state, effect_registry(&name), &name)?;
                for (key, value) in c["parameters"].as_object().into_iter().flatten() {
                    check_parameter_name(&definition, &name, key)?;
                    check_grade_value(&definition, key, value)?;
                }
                let effect_id = pm_kernel::new_id("f");
                data = json!({"id":id,"effectId":effect_id});
                EffectCommand::Add(Box::new(pm_kernel::commands::effects::AddEffect {
                    layer_id: id,
                    effect_id,
                    definition: pm_kernel::commands::effects::EffectDefinition {
                        effect_type: name,
                        version: definition["version"].as_u64().unwrap_or(1) as u32,
                        label: definition["label"].as_str().unwrap_or("Effect").into(),
                        params: parameters(&definition, comp_size(&p))?,
                        source_processing: definition["sourceProcessing"] == true,
                        backdrop: definition["backdrop"] == true,
                    },
                    parameters: map(&c["parameters"])?,
                    inputs: c.get("inputs").map(model),
                    open: c["open"] != false,
                    enabled: true,
                    enabled_animation: None,
                    index: None,
                }))
                .into()
            }
            "remove_effect" => {
                let id = target()?;
                data = json!({"id":id,"effect":c["effect"]});
                EffectCommand::Remove {
                    layer_id: id,
                    effect: required(&c, "effect")?,
                }
                .into()
            }
            "set_effect" => {
                let id = target()?;
                let patch = &c["patch"];
                let object = patch
                    .as_object()
                    .ok_or_else(|| Error::invalid("Effect patch must be an object"))?;
                if object
                    .keys()
                    .any(|k| !["enabled", "open", "index", "inputs"].contains(&k.as_str()))
                {
                    return Err(Error::invalid("Unsupported effect field"));
                }
                let layer = p.layer(&id).unwrap_or_default();
                let instance = ["fx", "audioFx"]
                    .into_iter()
                    .filter_map(|chain| layer[chain].as_array())
                    .flatten()
                    .find(|fx| fx["id"] == c["effect"] || fx["type"] == c["effect"])
                    .ok_or_else(|| Error::invalid("Effect not found"))?;
                data = json!({"id":id,"effectId":instance["id"]});
                EffectCommand::Set {
                    layer_id: id,
                    effect: required(&c, "effect")?,
                    patch: EffectPatch {
                        enabled: patch["enabled"].as_bool().or(patch["on"].as_bool()),
                        open: patch["open"].as_bool(),
                        index: patch
                            .get("index")
                            .map(|_| index(patch, "index"))
                            .transpose()?,
                        inputs: patch.get("inputs").map(model),
                        time,
                    },
                }
                .into()
            }
            "set_transition" => {
                let id = resolve(c.get("layer").unwrap_or(&c["target"]), &p, &batch.selection)?;
                let edge = match c["edge"].as_str() {
                    Some("in") => pm_kernel::commands::effects::Edge::In,
                    Some("out") => pm_kernel::commands::effects::Edge::Out,
                    _ => return Err(Error::invalid("Transition edge must be in or out")),
                };
                let transition = if c["transition"].is_null() {
                    None
                } else {
                    // `duration` was dropped and the default length used
                    // (w188): the transition object takes type, dur and p.
                    let fields = ["type", "dur", "p"];
                    if let Some(extra) = c["transition"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, _)| k.as_str())
                        .find(|k| !fields.contains(k))
                    {
                        let hint = nearest(extra, fields.into_iter().chain(["duration"]))
                            .map(|n| if n == "duration" { "dur" } else { n })
                            .map(|n| format!(" Did you mean {n}?"))
                            .unwrap_or_default();
                        return Err(Error::invalid(format!(
                            "set_transition's transition has no field {extra}.{hint} It takes {{type, dur?, p?}}; \
                             pairedWith on the command makes a dissolve between two clips that meet."
                        )));
                    }
                    let name = required(&c["transition"], "type")?;
                    let definition = definition(state, "transitions", &name)?;
                    Some(Box::new(pm_kernel::commands::effects::TransitionSpec {
                        definition: pm_kernel::commands::effects::TransitionDefinition {
                            transition_type: name,
                            params: parameters(&definition, comp_size(&p))?,
                        },
                        duration: c["transition"]
                            .get("dur")
                            .map(|_| number(&c["transition"], "dur", 0.5))
                            .transpose()?,
                        params: map(&c["transition"]["p"])?,
                    }))
                };
                data = json!({"id":id,"edge":c["edge"],"transition":c["transition"]["type"]});
                if let Some(peer) = c.get("pairedWith").filter(|v| !v.is_null()) {
                    let peer = resolve(peer, &p, &batch.selection)?;
                    let (left, right) = if edge == pm_kernel::commands::effects::Edge::Out {
                        (id, peer)
                    } else {
                        (peer, id)
                    };
                    EffectCommand::SetPairedTransition {
                        left,
                        right,
                        offset: c
                            .get("offset")
                            .map(|_| number(&c, "offset", 0.))
                            .transpose()?,
                        transition,
                    }
                } else {
                    EffectCommand::SetTransition {
                        layer_id: id,
                        edge,
                        transition,
                    }
                }
                .into()
            }
            "set_scene_parameter" => {
                let name = required(&c, "name")?;
                data = json!({"name":name,"value":c["value"]});
                CompCommand::SetSceneParameter {
                    name,
                    label: text(&c, "label"),
                    control: text(&c, "control"),
                    value: model(&c["value"]),
                    min: c.get("min").map(model),
                    max: c.get("max").map(model),
                    options: c.get("options").map(model),
                }
                .into()
            }
            "reply_comment" => {
                let id = required(&c, "comment")?;
                let message_id = pm_kernel::new_id("message");
                data = json!({"id":id,"messageId":message_id});
                CommentCommand::Reply {
                    files: vec![],
                    id,
                    message_id,
                    text: required(&c, "text")?,
                    author: comment_author(&c),
                    at: now_ms(),
                }
                .into()
            }
            "set_comment_status" => {
                let id = required(&c, "comment")?;
                let resolved = match c["status"].as_str() {
                    Some("resolved") => true,
                    Some("open") => false,
                    _ => return Err(Error::invalid("status must be \"resolved\" or \"open\"")),
                };
                data = json!({"id":id,"status":c["status"]});
                CommentCommand::SetResolved { id, resolved, author: comment_author(&c), at: now_ms() }.into()
            }
            "create_section" => {
                data = json!({"id":c["section"]["id"]});
                LibraryCommand::CreateSection {
                    section: model(&c["section"]),
                }
                .into()
            }
            "update_section" => {
                let section_id = required(&c, "sectionId")?;
                data = json!({"id":section_id});
                LibraryCommand::UpdateSection {
                    section_id,
                    layers: c["layers"]
                        .as_array()
                        .ok_or_else(|| Error::invalid("Section layers are required"))?
                        .iter()
                        .map(model)
                        .collect(),
                    thumb: c.get("thumb").map(model),
                    at: number(&c, "at", 0.)?,
                    version: c.get("version").map(model),
                }
                .into()
            }
            _ => return Err(Error::unavailable(format!("kernel command: {kind}"))),
        };
        let cmd_slice = std::slice::from_ref(&cmd);
        if let Some(gid) = gesture {
            scratch
                .update_gesture(gid, cmd_slice)
                .map_err(|e| Error::kernel(e.to_string()))?;
        } else {
            scratch
                .execute(cmd.clone(), Origin::Mcp)
                .map_err(Error::kernel)?;
        }
        let after = Doc::of(scratch);
        if kind == "group_layers" {
            batch.selection = vec![data["id"].as_str().unwrap().into()];
        }
        if kind == "ungroup_layers" {
            batch.selection = data["ids"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
        }
        if kind == "remove_effect" {
            let id = data["id"].as_str().unwrap();
            let count = |doc: &Doc| {
                doc.layer(id)
                    .and_then(|l| l["fx"].as_array().map(Vec::len))
                    .unwrap_or(0)
            };
            data = json!({"id":id,"removed":count(&p)-count(&after)});
        }
        if kind == "set_easing" {
            let ids: HashSet<&str> = c["keyframes"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let count = p.root().map_or(0, |root| {
                pm_kernel::model::count_layer_keys(root, &|i| ids.contains(i))
            });
            let curve = if c["curve"].is_string() {
                crate::catalog::catalog()["easePresets"][c["curve"].as_str().unwrap()].clone()
            } else {
                c["curve"].clone()
            };
            data = json!({"keyframes":count,"curve":curve});
        }
        if kind == "simplify_keyframes" {
            // The layers in scope only: none, for a whole-project simplify.
            let scope: Option<HashSet<String>> = match c["scope"].as_str() {
                Some("layers") => Some(
                    targets(&c, &p, &batch.selection)
                        .unwrap_or_default()
                        .into_iter()
                        .collect(),
                ),
                Some("properties") => Some(
                    c["properties"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|r| r["layerId"].as_str().map(str::to_owned))
                        .collect(),
                ),
                _ => None,
            };
            let before = tracks(&p, scope.as_ref())?;
            let after_tracks = tracks(&after, scope.as_ref())?;
            let wanted = |id: &str, path: &str| -> bool {
                match c["scope"].as_str() {
                    Some("properties") => c["properties"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["layerId"] == id && r["path"] == path),
                    _ => scope.as_ref().is_none_or(|s| s.contains(id)),
                }
            };
            let (mut keys_before, mut keys_after, mut changed, mut skipped) = (0, 0, 0, 0);
            for (id, path, prop) in before.iter().filter(|(id, path, _)| wanted(id, path)) {
                let n = prop["kf"].as_array().map_or(0, Vec::len);
                let next = after_tracks
                    .iter()
                    .find(|(a, b, _)| a == id && b == path)
                    .map(|(_, _, p)| p)
                    .unwrap_or(prop);
                let m = next["kf"].as_array().map_or(0, Vec::len);
                keys_before += n;
                keys_after += m;
                if prop["kf"] != next["kf"] {
                    changed += 1;
                } else if n > 2 {
                    skipped += 1;
                }
            }
            data = json!({"keysBefore":keys_before,"keysAfter":keys_after,"propertiesChanged":changed,"propertiesSkipped":skipped});
        }

        let id = data["id"].as_str().unwrap_or("").to_owned();
        let layer = matches!(kind.as_str(), "add_captions" | "edit_captions" | "replace_keyframes")
            .then(|| after.layer(&id)).flatten();
        let layer = layer.as_ref();
        if kind == "add_layer" || kind == "add_captions" {
            data = if kind == "add_captions" {
                let l = layer.unwrap();
                json!({"id":l["id"],"name":l["name"],"cues":l["d"]["cues"].as_array().map_or(0,Vec::len)})
            } else if compact {
                json!({"id":id})
            } else {
                let l = after.layer(&id).unwrap();
                json!({"id":l["id"],"name":l["name"],"layer":l})
            };
            if c["select"] != false {
                batch.selection = vec![id.clone()];
            }
        }
        if kind == "edit_captions" {
            let cues = layer
                .and_then(|l| l["d"]["cues"].as_array())
                .ok_or_else(|| Error::kernel("Caption edit did not publish its cue list"))?;
            data["cues"] = json!(cues.len());
            if c["op"] == "merge" {
                let ids = caption_target_ids(&c)?;
                data["cue"] = cues
                    .iter()
                    .find(|cue| {
                        cue["id"]
                            .as_str()
                            .is_some_and(|id| ids.iter().any(|wanted| wanted == id))
                    })
                    .map(|cue| cue["id"].clone())
                    .unwrap_or(Value::Null);
            }
        }
        if kind == "replace_keyframes" {
            let path = c["path"].as_str().unwrap();
            let props = crate::views::properties(layer.unwrap());
            let count = props
                .iter()
                .find(|(k, _)| k == path)
                .and_then(|(_, v)| v["kf"].as_array())
                .map_or(0, Vec::len);
            data["keyframes"] = json!(count);
        }
        if kind == "update_section" {
            data["versions"] = json!(
                after.root_field("library")["sections"]
                    .as_array()
                    .and_then(|a| a.iter().find(|s| s["id"] == id))
                    .and_then(|s| s["versions"].as_array())
                    .map_or(0, Vec::len)
            );
        }
        if !batch.selection.is_empty() {
            let existing = after.layer_ids();
            batch.selection.retain(|id| existing.contains(id.as_str()));
        }
        if mode.is_some() {
            let new_id = match kind.as_str() {
                "create_section" | "add_composition" | "duplicate_composition" => {
                    data["id"].as_str()
                }
                "add_effect" => data["effectId"].as_str(),
                _ => None,
            };
            if let Some(id) = new_id {
                other_ids.push(id.to_owned());
            }
        }
        let mut result = if compact {
            // Keep the command for in-app presence, not for the wire reply.
            activity.push((c, data["id"].as_str().map(str::to_owned)));
            if let Some(data) = data.as_object_mut() {
                for key in ["value", "expression", "cue"] {
                    data.remove(key);
                }
            }
            json!({"data":data})
        } else {
            batch.descriptions.push(describe(&c));
            json!({"command":c,"data":data})
        };
        if mode.is_some() {
            result["index"] = json!(command_index);
            result["ok"] = json!(true);
        }
        batch.results.push(result);
        batch.commands.push(cmd);
        Ok(())
    };
    for (index, command) in cleaned.enumerate() {
        if mode.is_none_or(|mode| mode.atomic) {
            plan(scratch, &mut batch, index, command?)?;
            continue;
        }
        let prior = scratch.snapshot();
        let selection = batch.selection.clone();
        if let Err(error) = command.and_then(|c| plan(scratch, &mut batch, index, c)) {
            if scratch.revision() != prior.revision {
                *scratch = DocumentStore::scratch(&prior);
                if let Some(state) = state {
                    scratch.set_runtime_state(state.clone(), None);
                }
            }
            batch.selection = selection;
            batch.results.push(json!({"index":index,"ok":false,"message":error.message}));
        }
    }
    let (mut new_ids, changed_layer_ids) = before.map_or_else(
        || (Vec::new(), Vec::new()),
        |before| layer_delta(&before, &Doc::of(scratch)),
    );
    for id in other_ids {
        if !new_ids.contains(&id) {
            new_ids.push(id);
        }
    }
    Ok(Edits { batch, new_ids, changed_layer_ids, activity })
}

fn layer_delta(before: &Doc, after: &Doc) -> (Vec<String>, Vec<String>) {
    let ordered = |doc: &Doc| doc.layers()
        .filter_map(|layer| Some((text_of(layer.get("id"))?.to_owned(), layer.rev())))
        .collect::<Vec<_>>();
    let previous = ordered(before);
    let next = ordered(after);
    let old: std::collections::HashMap<_, _> = previous.iter().map(|(id, rev)| (id.as_str(), *rev)).collect();
    let new: HashSet<_> = next.iter().map(|(id, _)| id.as_str()).collect();
    let mut changed = Vec::new();
    let mut added = Vec::new();
    let mut old_order = previous.iter().filter(|(id, _)| new.contains(id.as_str())).map(|(id, _)| id);
    for (id, rev) in &next {
        match old.get(id.as_str()) {
            None => {
                added.push(id.clone());
                changed.push(id.clone());
            }
            Some(old_rev) if old_order.next() != Some(id) || old_rev != rev => changed.push(id.clone()),
            _ => (),
        }
    }
    changed.extend(previous.into_iter().filter_map(|(id, _)| (!new.contains(id.as_str())).then_some(id)));
    (added, changed)
}
pub fn describe(c: &Value) -> String {
    let kind = c["type"].as_str().unwrap_or("");
    let label = match kind {
        "set_property" => "Set property",
        "replace_keyframes" => "Animate",
        "simplify_keyframes" => "Simplify Keyframes",
        "set_easing" => "Set easing",
        "set_expression" => "Set expression",
        "set_content" => "Edit content",
        "edit_vector" => "Edit vector",
        "add_svg" => "Draw SVG",
        "edit_mask" => "Edit mask",
        "edit_timing" => "Edit timing",
        "set_media_ext" => "Change media",
        "add_captions" => "Add Captions",
        "edit_captions" => "Edit Captions",
        "set_layer" => "Edit layer",
        "set_composition" => "Edit composition",
        "add_composition" => "New Composition",
        "duplicate_composition" => "Duplicate Composition",
        "rename_composition" => "Rename Composition",
        "delete_composition" => "Delete Composition",
        "open_composition" => "Open Composition",
        "add_layer" => "Add layer",
        "delete_layers" => "Delete",
        "reorder_layer" => "Reorder layer",
        "add_effect" => "Add effect",
        "remove_effect" => "Remove effect",
        "set_effect" => "Edit effect",
        "set_scene_parameter" => "Set scene control",
        "reply_comment" => "Reply to comment",
        "set_comment_status" => "Update comment",
        "create_section" => "Create section",
        "update_section" => "Update section",
        _ => kind,
    };
    let target = c
        .get("target")
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string())
        })
        .or_else(|| {
            c["targets"]
                .as_array()
                .map(|a| format!("{} layers", a.len()))
        })
        .or_else(|| text(c, "name"))
        .unwrap_or_default();
    let detail = text(c, "path")
        .or_else(|| text(c, "layerType"))
        .or_else(|| text(c, "effect"))
        .unwrap_or_else(|| {
            c["patch"]
                .as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        });
    [label.to_owned(), target, detail]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
        .chars()
        .take(150)
        .collect()
}

fn caption_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => pm_model::json::number_to_js_string(n.as_f64().unwrap_or(f64::NAN)),
        Value::Object(_) => "[object Object]".into(),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    caption_text(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
    }
}
fn reserve_insert_ids(command: &mut Value, project: &Doc, layer: &str) {
    let existing = project
        .layer(layer)
        .as_ref()
        .and_then(|l| l["d"]["cues"].as_array())
        .map(|c| {
            c.iter()
                .filter_map(|c| c["id"].as_str().map(str::to_owned))
                .collect::<std::collections::HashSet<_>>()
        })
        .unwrap_or_default();
    for cue in command
        .get_mut("cues")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if cue["id"].as_str().is_some_and(|id| existing.contains(id)) {
            cue["id"] = json!(pm_kernel::new_id("cue"));
        }
    }
}
fn caption_ids(command: &mut Value) {
    let mut seen = std::collections::HashSet::new();
    for cue in command
        .get_mut("cues")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if !cue.is_object() {
            continue;
        }
        let id = cue["id"].as_str().unwrap_or("");
        if id.is_empty() || !seen.insert(id.to_owned()) {
            let id = pm_kernel::new_id("cue");
            seen.insert(id.clone());
            cue["id"] = json!(id);
        }
    }
}
fn caption_target_ids(command: &Value) -> Result<Vec<String>> {
    command
        .get("ids")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_array()
                .ok_or_else(|| Error::invalid("Caption ids must be an array"))?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| Error::invalid("Caption ids must be strings"))
                })
                .collect()
        })
        .unwrap_or(Ok(vec![]))
}
fn caption_source(command: &mut Value, offset_cues: bool) -> Result<CueSource> {
    if let Some(text) = command.get("text").filter(|v| !v.is_null()) {
        let text = text
            .as_str()
            .ok_or_else(|| Error::invalid("Caption text must be a string"))?
            .to_owned();
        let format = match command["format"].as_str() {
            Some("srt") => CaptionFormat::Srt,
            Some("vtt") => CaptionFormat::Vtt,
            None | Some("auto") | Some("text") => CaptionFormat::Text,
            _ => return Err(Error::invalid("Unknown caption format")),
        };
        let input = CueSource::Text {
            text,
            format,
            offset: number(command, "offset", 0.)?,
        };
        let mut cues = json_value(
            &pm_kernel::commands::captions::materialize_source(&input).map_err(Error::kernel)?,
        );
        for cue in cues.as_array_mut().into_iter().flatten() {
            cue["id"] = json!(pm_kernel::new_id("cue"));
        }
        command["cues"] = cues.clone();
        return Ok(CueSource::Cues(model(&cues)));
    }
    caption_ids(command);
    let mut cues = command["cues"].clone();
    if offset_cues {
        let offset = number(command, "offset", 0.)?;
        for cue in cues.as_array_mut().into_iter().flatten() {
            for key in ["start", "end"] {
                if let Some(value) = cue.get_mut(key) {
                    *value = json!(
                        value.as_f64().ok_or_else(|| Error::invalid(
                            "Caption times must be finite numbers"
                        ))? + offset
                    );
                }
            }
            for word in cue
                .get_mut("words")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                for key in ["start", "end"] {
                    if let Some(value) = word.get_mut(key) {
                        *value = json!(
                            value.as_f64().ok_or_else(|| Error::invalid(
                                "Caption word times must be finite numbers"
                            ))? + offset
                        );
                    }
                }
            }
        }
    }
    Ok(CueSource::Cues(model(&cues)))
}

/// The registry an effect type is defined in: audio effects (`audio.*`) have
/// their own.
fn effect_registry(kind: &str) -> &'static str {
    if pm_kernel::commands::effects::chain_for_type(kind) == pm_kernel::commands::effects::AUDIO_FX {
        pm_kernel::state::AUDIO_EFFECTS
    } else {
        "effects"
    }
}

fn definition(
    state: Option<&pm_kernel::state::StateSnapshot>,
    registry: &str,
    id: &str,
) -> Result<Value> {
    let Some(state) = state else {
        return Err(Error::unavailable(format!(
            "{registry} runtime definition: {id}"
        )));
    };
    match state.provider(registry, id) {
        Some(r) => Ok(json_value(&r.definition)),
        None => Err(Error::invalid(unknown_definition(state, registry, id))),
    }
}
/// What to say when an id names no registered effect or transition: the
/// closest ids, then every id a call may use, so the next call is right.
fn unknown_definition(state: &pm_kernel::state::StateSnapshot, registry: &str, id: &str) -> String {
    let fold = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
    };
    let mut known: Vec<(String, String)> = Vec::new();
    for entry in state.registries.get(registry).into_iter().flatten() {
        let definition = json_value(&entry.definition);
        let label = definition["label"].as_str().unwrap_or_default().to_owned();
        match known.iter_mut().find(|(known, _)| *known == entry.id) {
            Some(row) => row.1 = label,
            None => known.push((entry.id.clone(), label)),
        }
    }
    let want = fold(id);
    let close = known
        .iter()
        .filter(|(known, label)| {
            let (known, label) = (fold(known), fold(label));
            want.len() > 2
                && (known.contains(&want)
                    || want.contains(&known)
                    || label.contains(&want)
                    || want.contains(&label))
        })
        .map(|(id, _)| id.as_str())
        .collect::<Vec<_>>();
    let kind = registry.trim_end_matches('s');
    let mut message = format!("Unknown {kind} \"{id}\".");
    if !close.is_empty() {
        message += &format!(" Did you mean {}?", close.join(" or "));
    }
    let all = known
        .iter()
        .map(|(id, label)| format!("{id} ({label})"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{message} Use one of these {registry} ids: {all}.")
}
/// The open composition's size, for defaults a definition sizes from it.
fn comp_size(p: &Doc) -> (f64, f64) {
    (
        p.comp_field("w").as_f64().filter(|w| *w > 0.0).unwrap_or(1920.0),
        p.comp_field("h").as_f64().filter(|h| *h > 0.0).unwrap_or(1080.0),
    )
}
/// A definition's parameters with their defaults resolved: a `defaultFrom`
/// default is the composition's width or height times its factor, as the
/// Effects panel resolves it for a full-frame layer.
fn parameters(
    definition: &Value,
    (width, height): (f64, f64),
) -> Result<Vec<pm_kernel::commands::effects::ParamDefinition>> {
    definition["params"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .map(|p| {
            let default = match p.get("defaultFrom") {
                None => model(&p["def"]),
                Some(from) => {
                    let factor = from["factor"]
                        .as_f64()
                        .filter(|f| f.is_finite())
                        .ok_or_else(|| Error::unavailable("runtime-resolved parameter defaults"))?;
                    match from["dimension"].as_str() {
                        Some("width") => model(&json!(width * factor)),
                        Some("height") => model(&json!(height * factor)),
                        _ => return Err(Error::unavailable("runtime-resolved parameter defaults")),
                    }
                }
            };
            let kind = p["type"].as_str().unwrap_or("number").to_owned();
            Ok(pm_kernel::commands::effects::ParamDefinition {
                key: required(p, "k")?,
                reference: kind == "layer" || kind == "texture",
                kind,
                default,
                min: p["min"].as_f64(),
                max: p["max"].as_f64(),
            })
        })
        .collect()
}
/// A value an agent writes to a grading effect's parameter (one whose
/// definition says `grade: true`): within the range its control offers, one
/// of its options, whole where it steps by one. A channel's value and each
/// key are checked. Other effects keep main's free values.
/// Content is open (extensions keep their own keys there), so only the
/// usual names from other tools that mean one of a layer's own keys are
/// refused, with the key to use: `fontSize` on a text layer was stored and
/// never drawn (w188). So is an object for a text layer's words that isn't
/// their channel.
fn check_content_keys(kind: &str, content: &Value) -> Result<()> {
    const TEXT: &[(&str, &str)] = &[
        ("fontSize", "size"),
        ("fontWeight", "weight"),
        ("fontFamily", "font"),
        ("fontStyle", "italic"),
        ("textAlign", "align"),
        ("lineHeight", "leading"),
        ("letterSpacing", "tracking"),
        ("fill", "color"),
        ("fillColor", "color"),
        ("textColor", "color"),
        ("strokeWidth", "stroke"),
    ];
    const SHAPE: &[(&str, &str)] = &[
        ("width", "w"),
        ("height", "h"),
        ("cornerRadius", "radius"),
        ("fill", "color"),
        ("fillColor", "color"),
        ("strokeWidth", "stroke"),
    ];
    let aliases = match kind {
        "text" => {
            let words = content["text"].as_object();
            if words.is_some_and(|o| !["v", "kf", "expr"].iter().any(|k| o.contains_key(*k))) {
                return Err(Error::invalid("A text layer's text is its words, a string."));
            }
            TEXT
        }
        "shape" => {
            crate::vector_commands::check_shape(content)?;
            SHAPE
        }
        _ => return Ok(()),
    };
    let wrong = content
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, _)| aliases.iter().find(|(alias, _)| alias == k))
        .map(|(alias, key)| format!("{key}, not {alias}"))
        .collect::<Vec<_>>();
    if wrong.is_empty() {
        return Ok(());
    }
    Err(Error::invalid(format!(
        "A {kind} layer's content takes {}.",
        wrong.join("; ")
    )))
}
/// An effect parameter the effect doesn't have is refused with the ones it
/// has, so a guessed name never applies as a silent default.
fn check_parameter_name(definition: &Value, effect: &str, key: &str) -> Result<()> {
    let Some(params) = definition["params"].as_array() else {
        return Ok(());
    };
    let names = params.iter().filter_map(|p| p["k"].as_str());
    if names.clone().any(|k| k == key) {
        return Ok(());
    }
    let hint = nearest(key, names.clone())
        .map(|n| format!(" Did you mean {n}?"))
        .unwrap_or_default();
    Err(Error::invalid(format!(
        "{effect} has no parameter {key}.{hint} Its parameters: {}.",
        names.collect::<Vec<_>>().join(", ")
    )))
}
fn check_grade_value(definition: &Value, key: &str, value: &Value) -> Result<()> {
    if definition["grade"] != true {
        return Ok(());
    }
    let Some(param) = definition["params"]
        .as_array()
        .and_then(|params| params.iter().find(|p| p["k"] == key))
    else {
        return Ok(());
    };
    if let Some(channel) = value.as_object().filter(|o| o.contains_key("v")) {
        check_grade_value(definition, key, &channel["v"])?;
        for k in channel
            .get("kf")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            check_grade_value(definition, key, &k["v"])?;
        }
        return Ok(());
    }
    let label = param["label"].as_str().unwrap_or(key);
    let Some(options) = param["options"].as_array() else {
        if param["type"].as_str().is_some_and(|t| t != "number") {
            return Ok(());
        }
        let n = value
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| Error::invalid(format!("{label} takes a number, not {value}.")))?;
        let (min, max) = (param["min"].as_f64(), param["max"].as_f64());
        if min.is_some_and(|m| n < m) || max.is_some_and(|m| n > m) || n.abs() > f64::from(f32::MAX)
        {
            let range = match (min, max) {
                (Some(a), Some(b)) => format!("from {a} to {b}"),
                (Some(a), None) => format!("from {a}"),
                (None, Some(b)) => format!("up to {b}"),
                (None, None) => "a finite number".into(),
            };
            return Err(Error::invalid(format!(
                "{label} takes values {range}, not {n}."
            )));
        }
        if param["step"].as_f64() == Some(1.) && n.fract() != 0. {
            let range = match (min, max) {
                (Some(a), Some(b)) => format!(" from {a} to {b}"),
                _ => String::new(),
            };
            let default = param["def"]
                .as_f64()
                .map(|d| format!(" (default {d})"))
                .unwrap_or_default();
            return Err(Error::invalid(format!(
                "{label} takes a whole number{range}{default}, not {n}."
            )));
        }
        return Ok(());
    };
    if options
        .iter()
        .any(|o| o["v"] == *value || o["v"].as_f64().is_some_and(|v| Some(v) == value.as_f64()))
    {
        return Ok(());
    }
    let names: Vec<String> = options
        .iter()
        .map(|o| format!("{} ({})", o["v"], o["label"].as_str().unwrap_or("")))
        .collect();
    Err(Error::invalid(format!(
        "{label} takes one of {}, not {value}.",
        names.join(", ")
    )))
}

/// The registered definition of the effect a property `path` ("<effect id>.
/// <key>") of `layer` belongs to, and the key; None for any other property.
fn effect_parameter(
    state: Option<&pm_kernel::state::StateSnapshot>,
    doc: &Doc,
    layer_id: &str,
    path: &str,
) -> Option<(Value, String)> {
    let (effect, key) = path.split_once('.')?;
    let layer = doc.layer_node(layer_id)?;
    let instance = ["fx", "audioFx"].into_iter().find_map(|chain| {
        let Some(NodeKind::Array(fx)) = layer.get(chain).map(Node::kind) else {
            return None;
        };
        fx.iter().find(|fx| text_of(fx.get("id")) == Some(effect))
    })?;
    let kind = text_of(instance.get("type"))?;
    let definition = definition(state, effect_registry(kind), kind).ok()?;
    Some((definition, key.to_owned()))
}

/// Each animatable property of the layers (those in `only`, or all) as
/// `(layer id, property key, property)`. Only those layers are converted.
fn tracks(project: &Doc, only: Option<&HashSet<String>>) -> Result<Vec<(String, String, Value)>> {
    let mut store = DocumentStore::scratch(&project.0);
    let mut out = vec![];
    let comps = match project.root().and_then(|r| r.get("comps")).map(Node::kind) {
        Some(NodeKind::Object(comps)) => comps
            .iter()
            .filter_map(|(id, comp)| Some((id.as_str()?.to_owned(), comp)))
            .collect::<Vec<_>>(),
        _ => vec![],
    };
    for (comp, value) in comps {
        let layers = match value.get("layers").map(Node::kind) {
            Some(NodeKind::Array(layers)) => layers.as_slice(),
            _ => &[],
        };
        for (index, node) in layers.iter().enumerate() {
            let id = node.get("id").and_then(|id| match id.kind() {
                NodeKind::String(s) => s.as_str(),
                _ => None,
            });
            if only.is_some_and(|only| !id.is_some_and(|id| only.contains(id))) {
                continue;
            }
            let layer = &json_value(&node.to_value());
            let entries = json_value(
                &store
                    .queries()
                    .query(&model(
                        &json!({"op":"allProps","comp":comp,"layer":index,"t":0}),
                    ))
                    .map_err(Error::kernel)?,
            );
            for entry in entries.as_array().unwrap_or(&vec![]) {
                let mut prop = layer;
                let mut valid = true;
                if let Some(value) = entry["path"].get("value") {
                    prop = value;
                } else {
                    for part in entry["path"].as_array().unwrap_or(&vec![]) {
                        let next = if let Some(k) = part.as_str() {
                            prop.get(k)
                        } else {
                            prop.get(part.as_u64().unwrap_or(0) as usize)
                        };
                        if let Some(next) = next {
                            prop = next
                        } else {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid {
                    out.push((
                        layer["id"].as_str().unwrap_or("").into(),
                        entry["key"].as_str().unwrap_or("").into(),
                        prop.clone(),
                    ));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    #[test]
    fn smart_group_commands_round_trip_through_planner() {
        let project = json!({"id":"P","name":"Plan","compId":"C","compName":"Main","w":320,"h":180,
            "fps":30,"dur":4,"bg":"#000000","assets":{},"comps":{},
            "layers":[{"id":"t","type":"text","name":"Title","from":0,"dur":2,"on":true,
                "d":{"text":"Headline"},"p":{"opacity":{"v":100,"kf":[],"expr":null}}}]});
        let commands = super::clean_commands(&[
            json!({"type":"group_layers","targets":["t"],"name":"Intro","smartControls":[{"layer":"t","path":"c.text","label":"Title"}]}),
            json!({"type":"set_smart_controls","target":"$selection","controls":[{"layer":"t","path":"opacity","label":"Visibility"}]}),
            json!({"type":"stretch_smart_group","target":"$selection","factor":1.5}),
        ]).unwrap();
        let batch =
            super::plan_cleaned_with_definitions(&project, &[], &commands, 0., None).unwrap();
        assert_eq!(batch.commands.len(), 3);
        assert_eq!(batch.results[0]["data"]["id"], batch.selection[0]);
    }

    #[test]
    fn label_color_patch_validates_names_hex_and_reset() {
        assert_eq!(super::layer_patch(&json!({"labelColor":"teal"}), 0.).unwrap().label_color,
            Some(Some("teal".into())));
        assert_eq!(super::layer_patch(&json!({"labelColor":"#12AB34"}), 0.).unwrap().label_color,
            Some(Some("#12AB34".into())));
        assert_eq!(super::layer_patch(&json!({"labelColor":null}), 0.).unwrap().label_color, Some(None));
        assert!(super::layer_patch(&json!({"labelColor":"rgb(1,2,3)"}), 0.).is_err());
    }

    #[test]
    fn retired_marker_commands_are_rejected_before_planning() {
        for kind in ["add_marker", "remove_marker"] {
            assert!(super::clean_commands(&[json!({"type":kind})]).is_err());
        }
    }

    /// Planning on the published snapshot gives what planning on the whole
    /// project's JSON gave: names, indexes and $selection resolve the same
    /// after each command, and results read the same layers.
    #[test]
    fn planning_on_the_snapshot_matches_planning_on_project_json() {
        let layer = |id: &str, name: &str| {
            json!({"id":id,"type":"shape","name":name,"from":0,"dur":2,"on":true,
                "p":{"opacity":{"v":100,"kf":[],"expr":null}}})
        };
        let project = json!({"id":"P","name":"Plan","compId":"C","compName":"Main","w":320,"h":180,
            "fps":30,"dur":4,"bg":"#000000","assets":{},"comps":{},
            "layers":[layer("a","Title"),layer("b","Logo"),layer("c","Back")]});
        let commands: Vec<Value> = vec![
            json!({"type":"set_property","target":"title","path":"opacity","value":50}),
            json!({"type":"set_layer","target":2,"patch":{"name":"Mark"}}),
            json!({"type":"add_layer","id":"n1","layerType":"solid","name":"New"}),
            json!({"type":"set_layer","target":"$selection","patch":{"name":"Picked"}}),
            json!({"type":"delete_layers","targets":["mark"]}),
        ];
        let cleaned = super::clean_commands(&commands).unwrap();
        let store = pm_kernel::DocumentStore::new_untitled(crate::model(&project));
        let from_json =
            super::plan_cleaned_with_definitions(&project, &["c".into()], &cleaned, 0., None)
                .unwrap();
        let from_snapshot =
            super::plan_snapshot(&store.snapshot(), &["c".into()], &cleaned, 0., None).unwrap();
        assert_eq!(from_snapshot.results, from_json.results);
        assert_eq!(from_snapshot.descriptions, from_json.descriptions);
        assert_eq!(from_snapshot.selection, from_json.selection);
        assert_eq!(from_snapshot.selection, ["n1"]);
        let data = |i: usize| &from_snapshot.results[i]["data"];
        assert_eq!(data(0)["id"], "a", "by name, any case");
        assert_eq!(data(1)["id"], "b", "by 1-based index");
        assert_eq!(data(2)["layer"]["name"], "New", "the added layer as JSON");
        assert_eq!(data(3)["id"], "n1", "$selection follows the add");
        assert_eq!(data(4)["ids"], json!(["b"]), "by the name set earlier");
    }
}
