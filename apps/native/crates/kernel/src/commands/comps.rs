//! Compositions and project-level settings.
//!
//! Ports `setComposition` and `setSceneParameter` of
//! `legacy/core/editing.ts`, the work-area commands of the timeline (B, N,
//! the ruler menu), `PM.Comps` (`legacy/core/compositions.ts`: create,
//! duplicate, delete, pre-compose) and the composition settings sheet
//! (`legacy/ui/project-settings.ts`).

use std::collections::HashSet;

use pm_eval::parenting::ParentSpace;
use pm_model::{Map, Value};

use super::{Cx, layers, track, values};
use crate::error::CommandError;

/// In the project's `exportDefaults`: `true` once the person chose the
/// export frame rate (in the Export sheet or Settings ▸ Project). Without
/// it the Export sheet opens on the composition's own rate. Old readers
/// drop the key on read (v1 rebuilds `exportDefaults` from its known keys).
pub const EXPORT_RATE_CHOSEN: &str = "fpsChosen";

/// The editable fields of `set_composition` (`None` leaves a field alone).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompPatch {
    /// Trimmed; blank keeps the old name.
    pub name: Option<String>,
    /// `w`, rounded, at least 16.
    pub width: Option<f64>,
    /// `h`, rounded, at least 16.
    pub height: Option<f64>,
    /// Rounded, 1–240.
    pub fps: Option<f64>,
    /// At least 0.1 s; resets the work area to the whole composition unless
    /// `work_area` is also given.
    pub duration: Option<f64>,
    /// `bg` (`#RRGGBB`); also replaces `backgroundFill` with a solid fill.
    pub background: Option<String>,
    /// `backgroundFill` (`PM.normalizeFill`); `bg` follows its first stop.
    pub background_fill: Option<Value>,
    /// 0–2.
    pub shutter: Option<f64>,
    /// `[start, end]`, start ≥ 0, end ≤ duration, end after start.
    pub work_area: Option<(f64, f64)>,
    /// 8, 16 or 32.
    pub color_depth: Option<u32>,
    /// Master gain, 0–4.
    pub audio_gain: Option<f64>,
    /// The master limiter's true-peak ceiling in dBFS (`audioLimit`,
    /// −24–0): the mix's last stage holds peaks under it, so a loudness
    /// target is reachable. `Some(None)` turns it off.
    pub audio_limit: Option<Option<f64>>,
    /// The master bus effect chain (`audioFx`), replaced whole: audio
    /// effect entries (`{id, type: "audio.*", on, p}`) with unique ids, in
    /// processing order. An empty array clears it.
    pub audio_fx: Option<Value>,
    /// HDR working light (`color.mode`). Turning it on moves the project to
    /// 32-bit float, where BT.2020 colours survive Rec.709 working primaries.
    pub hdr: Option<bool>,
    /// The HDR mastering display peak in cd/m² (`color.masteringPeak`).
    pub mastering_peak: Option<f64>,
    /// The project's Output: SDR Rec. 709, HDR PQ or HDR HLG (`color.mode`
    /// and `color.hdrTransfer`). An HDR choice moves the project to 32-bit
    /// float as `hdr` does; it wins over `hdr` when both are given.
    pub output: Option<ProjectOutput>,
    /// The project's `exportDefaults` (v1 `ExportDefaults`): what the Export
    /// sheet opens with, edited in Settings ▸ Project.
    pub export_defaults: Option<Value>,
}

pub use pm_protocol::color::ProjectOutput;

/// How Pre-compose treats the selection (`PM.Comps.precompose`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecomposeMode {
    /// Move all attributes into the new composition.
    MoveAll,
    /// Leave all attributes (one layer: its transform and effects stay on
    /// the pre-comp layer).
    LeaveAttributes,
}

/// A new composition's settings (defaults from the open composition).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewComp {
    pub name: Option<String>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub fps: Option<f64>,
    pub duration: Option<f64>,
    pub background: Option<String>,
}

/// Composition commands. `comp: None` is the open composition.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CompCommand {
    /// Open a composition by id. Hosts use Call::OpenComposition for navigation
    /// without an undo entry; here it shares its transaction's undo step, for
    /// an edit that creates the composition it opens.
    Open { comp_id: String },
    /// `set_composition` (`setComposition`) on the open composition (`name`
    /// and `colorDepth` are the project's, as in the old command). Label
    /// "Composition Settings".
    Set { patch: Box<CompPatch> },
    /// The Composition Settings sheet and the Project panel's rename
    /// (`PM.Comps.setSettings`/`writeSettings`) on any composition: a
    /// unique name (pre-comp layers still showing the old name follow it),
    /// size (users' `d.w`/`d.h` follow), frame rate 1–240, duration (the
    /// work area is kept inside), background `#RRGGBB`. Label "Composition
    /// Settings".
    Settings { comp_id: String, settings: NewComp },
    /// B / N / the ruler menu: one or both work-area edges (composition
    /// seconds), clamped to the composition and kept at least one frame
    /// apart. Label "Set Work Area".
    SetWorkArea {
        comp: Option<String>,
        start: Option<f64>,
        end: Option<f64>,
    },
    /// Reset Work Area to the entire composition. Label "Reset Work Area".
    ResetWorkArea { comp: Option<String> },
    /// `set_scene_parameter` (`setSceneParameter`): a project parameter
    /// (`params[name]`) shown by generated controls. Label "Set Parameter".
    SetSceneParameter {
        name: String,
        label: Option<String>,
        control: Option<String>,
        value: Value,
        min: Option<Value>,
        max: Option<Value>,
        options: Option<Value>,
    },
    /// New Composition (Cmd+N, `blankComp`): an empty composition `comp_id`
    /// with the open one's settings as defaults and a unique name (`Comp
    /// n`). It does not open it (the shell switches compositions). Label
    /// "New Composition".
    Create { comp_id: String, settings: NewComp },
    /// Register a complete composition copied from another project.
    AddCopy { comp_id: String, composition: Value },
    /// Duplicate Composition (`PM.Comps.duplicate`): a copy under `new_id`
    /// named `<name> 2` (unique), layers cloned with fresh layer and key ids
    /// and their links remapped. Label "Duplicate Composition".
    Duplicate { comp_id: String, new_id: String },
    /// Delete Composition (`PM.Comps.remove`): pre-comp layers that use it go
    /// with it (children parented to them are unparented), as in After
    /// Effects; the last composition cannot be deleted; deleting the open
    /// one opens `fallback` (default: the first other composition). Label
    /// "Delete Composition".
    Delete {
        comp_id: String,
        fallback: Option<String>,
    },
    /// Release a pre-comp into a group retaining its id, rig and attributes.
    /// Cloned children keep their picture and are clipped to its time span.
    ReleasePrecomp { layer_id: String },
    /// Pre-compose (Cmd+Shift+C): moves the layers into a new composition
    /// `new_comp_id` and replaces them with one pre-comp layer
    /// `precomp_layer_id`, keeping every rendered pixel (`PM.Comps.precompose`).
    /// Leave attributes takes one source layer; it keeps its id and turns
    /// into the pre-comp layer. `adjust_duration` fits the new composition to
    /// the moved layers. A host opens the composition afterwards.
    Precompose {
        layer_ids: Vec<String>,
        new_comp_id: String,
        precomp_layer_id: String,
        name: Option<String>,
        mode: PrecomposeMode,
        adjust_duration: bool,
        size_to_selection: bool,
        time: f64,
    },
}

impl CompCommand {
    pub fn label(&self) -> String {
        match self {
            CompCommand::Open { .. } => "Open Composition",
            CompCommand::Set { .. } | CompCommand::Settings { .. } => "Composition Settings",
            CompCommand::SetWorkArea { .. } => "Set Work Area",
            CompCommand::ResetWorkArea { .. } => "Reset Work Area",
            CompCommand::SetSceneParameter { .. } => "Set Parameter",
            CompCommand::Create { .. } => "New Composition",
            CompCommand::AddCopy { .. } => "Paste",
            CompCommand::Duplicate { .. } => "Duplicate Composition",
            CompCommand::Delete { .. } => "Delete Composition",
            CompCommand::ReleasePrecomp { .. } => "Release Pre-comp",
            CompCommand::Precompose { .. } => "Pre-compose",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        match self {
            CompCommand::AddCopy { comp_id, composition } => {
                let path = vec!["comps".into(), comp_id.as_str().into()];
                if cx.lookup(&path).is_some() || values::text(composition, "id") != Some(comp_id) {
                    return Err(CommandError::Invalid(format!("Invalid copied composition: {comp_id}")));
                }
                if cx.lookup(&path[..1]).is_none() {
                    cx.set(vec!["comps".into()], Value::Object(Map::new()))?;
                }
                cx.set(path, composition.clone())
            }
            CompCommand::Open { comp_id } => {
                cx.comp_node(Some(comp_id))?;
                cx.set(vec!["compId".into()], values::s(comp_id))
            }
            CompCommand::Set { patch } => set_composition(cx, patch),
            CompCommand::Settings { comp_id, settings } => write_settings(cx, comp_id, settings),
            CompCommand::SetWorkArea { comp, start, end } => {
                set_work_area(cx, comp.as_deref(), *start, *end)
            }
            CompCommand::ResetWorkArea { comp } => {
                let dur = cx.duration(comp.as_deref());
                let mut path = cx.comp_path(comp.as_deref());
                path.push("work".into());
                cx.set(path, Value::Array(vec![n(0.0), n(dur)]))
            }
            CompCommand::SetSceneParameter {
                name,
                label,
                control,
                value,
                min,
                max,
                options,
            } => set_scene_parameter(cx, name, label, control, value, min, max, options),
            CompCommand::Create { comp_id, settings } => create(cx, comp_id, settings),
            CompCommand::Duplicate { comp_id, new_id } => duplicate(cx, comp_id, new_id),
            CompCommand::Delete { comp_id, fallback } => delete(cx, comp_id, fallback.as_deref()),
            CompCommand::ReleasePrecomp { layer_id } => release_precomp(cx, layer_id),
            CompCommand::Precompose {
                layer_ids,
                new_comp_id,
                precomp_layer_id,
                name,
                mode,
                adjust_duration,
                size_to_selection,
                time,
            } => super::precompose::precompose(
                cx,
                &super::precompose::Request {
                    ids: layer_ids,
                    comp_id: new_comp_id,
                    layer_id: precomp_layer_id,
                    name: name.as_deref(),
                    mode: *mode,
                    adjust_duration: *adjust_duration,
                    size_to_selection: *size_to_selection,
                    time: *time,
                },
            ),
        }
    }
}

fn n(x: f64) -> Value {
    Value::Number(x)
}

fn hex_color(s: &str) -> bool {
    let h = s.strip_prefix('#').unwrap_or("");
    (h.len() == 6 || h.len() == 8) && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `PM.normalizeFill(value, fallback)`.
pub(crate) fn normalize_fill(value: &Value, fallback: &str) -> Value {
    let color = |v: Option<&Value>| match v.and_then(Value::as_str) {
        Some(c) if hex_color(c) => values::s(&c.to_uppercase()),
        _ => values::s(fallback),
    };
    let raw = if value.as_object().is_some() {
        value.clone()
    } else {
        Value::Object(Map::new())
    };
    let kind = match values::text(&raw, "type") {
        Some(t @ ("solid" | "linear" | "radial" | "none")) => t.to_owned(),
        _ => "solid".to_owned(),
    };
    let mut stops: Vec<(f64, Value)> = raw
        .get("stops")
        .and_then(Value::as_array)
        .map(|a| a.iter().take(8).cloned().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(i, stop)| {
            let id = match values::text(&stop, "id") {
                Some(id) if !id.is_empty() => id.to_owned(),
                _ => format!("stop-{}", i + 1),
            };
            let pos = stop.get("position").map(track::js_number).unwrap_or(0.0);
            let pos = values::clamp(if pos.is_nan() { 0.0 } else { pos }, 0.0, 100.0);
            let mut m = Map::new();
            m.insert("id", values::s(&id));
            m.insert("color", color(stop.get("color")));
            m.insert("position", n(pos));
            (pos, Value::Object(m))
        })
        .collect();
    stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut stops: Vec<Value> = stops.into_iter().map(|(_, v)| v).collect();
    if stops.is_empty() {
        let c = raw.get("color").filter(|c| c.is_truthy()).cloned();
        let mut m = Map::new();
        m.insert("id", values::s("stop-1"));
        m.insert(
            "color",
            match c {
                Some(c) => color(Some(&c)),
                None => color(Some(&values::s(fallback))),
            },
        );
        m.insert("position", n(0.0));
        stops.push(Value::Object(m));
    }
    let plain = kind == "solid" || kind == "none";
    if !plain && stops.len() < 2 {
        let mut m = Map::new();
        m.insert("id", values::s("stop-2"));
        m.insert("color", stops[0].get("color").cloned().unwrap_or_default());
        m.insert("position", n(100.0));
        stops.push(Value::Object(m));
    }
    if plain {
        let mut first = stops[0].clone();
        values::obj(&mut first).insert("position", n(0.0));
        stops = vec![first];
    }
    let angle = raw.get("angle").map(track::js_number).unwrap_or(0.0);
    let mut m = Map::new();
    m.insert("type", values::s(&kind));
    m.insert(
        "angle",
        n(values::clamp(
            if angle.is_nan() { 0.0 } else { angle },
            -180.0,
            180.0,
        )),
    );
    m.insert("stops", Value::Array(stops));
    Value::Object(m)
}

/// `setComposition(command)` on the open composition.
fn set_composition(cx: &mut Cx<'_>, p: &CompPatch) -> Result<(), CommandError> {
    let comp = cx.comp_path(None);
    let at = |k: &str| {
        let mut path = comp.clone();
        path.push(k.into());
        path
    };
    if let Some(depth) = p.color_depth {
        if ![8, 16, 32].contains(&depth) {
            return Err(CommandError::Invalid(
                "Color depth must be 8, 16, or 32".into(),
            ));
        }
        cx.set(vec!["colorDepth".into()], n(f64::from(depth)))?;
    }
    if p.hdr.is_some() || p.mastering_peak.is_some() || p.output.is_some() {
        if cx.lookup(&["color".into()]).is_none() {
            cx.set(vec!["color".into()], Value::Object(Map::new()))?;
        }
        let color = |key: &str| vec!["color".into(), key.into()];
        if let Some(output) = p.output.filter(|o| o.hdr()) {
            cx.set(
                color("hdrTransfer"),
                values::s(match output {
                    ProjectOutput::Hlg => "hlg",
                    _ => "pq",
                }),
            )?;
        }
        if let Some(hdr) = p.output.map(|o| o.hdr()).or(p.hdr) {
            cx.set(
                color("mode"),
                values::s(if hdr { "hdr" } else { "standard" }),
            )?;
            if hdr && p.color_depth.is_none() {
                cx.set(vec!["colorDepth".into()], n(32.0))?;
            }
        }
        if let Some(peak) = p.mastering_peak {
            if !(400.0..=10000.0).contains(&peak) {
                return Err(CommandError::Invalid(
                    "Mastering peak must be 400 to 10000 nits".into(),
                ));
            }
            cx.set(color("masteringPeak"), n(peak))?;
        }
    }
    if let Some(defaults) = &p.export_defaults {
        if !matches!(defaults, Value::Object(_)) {
            return Err(CommandError::Invalid(
                "Export defaults must be an object".into(),
            ));
        }
        cx.set(vec!["exportDefaults".into()], defaults.clone())?;
    }
    if let Some(name) = &p.name {
        let t = values::js_trim(name);
        if !t.is_empty() {
            cx.set(vec!["name".into()], values::s(t))?;
        }
    }
    if let Some(w) = p.width {
        cx.set(
            at("w"),
            n(16f64.max(values::js_round(values::finite(w, "width")?))),
        )?;
    }
    if let Some(h) = p.height {
        cx.set(
            at("h"),
            n(16f64.max(values::js_round(values::finite(h, "height")?))),
        )?;
    }
    if let Some(fps) = p.fps {
        let previous = cx.fps(None);
        let next = values::clamp(values::finite(fps, "fps")?, 1.0, 240.0);
        cx.set(at("fps"), n(next))?;
        // The export frame rate follows the composition's while nobody chose
        // it (v1 kept the rate the project was created with: a 24 fps
        // project exported at 30).
        let defaults = cx.value_at(&["exportDefaults".into()]);
        if p.export_defaults.is_none()
            && let Some(Value::Object(d)) = &defaults
            && d.get(EXPORT_RATE_CHOSEN).and_then(Value::as_bool) != Some(true)
            && d.get("fps")
                .and_then(Value::as_f64)
                .is_some_and(|f| (f - previous).abs() < 1e-9)
        {
            cx.set(vec!["exportDefaults".into(), "fps".into()], n(next))?;
        }
    }
    if let Some(d) = p.duration {
        let dur = 0.1f64.max(values::finite(d, "duration")?);
        cx.set(at("dur"), n(dur))?;
        if p.work_area.is_none() {
            cx.set(at("work"), Value::Array(vec![n(0.0), n(dur)]))?;
        }
    }
    if let Some(bg) = &p.background {
        cx.set(at("bg"), values::s(bg))?;
        let mut solid = Map::new();
        solid.insert("type", values::s("solid"));
        solid.insert("color", values::s(bg));
        cx.set(
            at("backgroundFill"),
            normalize_fill(&Value::Object(solid), bg),
        )?;
    }
    if let Some(fill) = &p.background_fill {
        let bg = cx
            .lookup(&at("bg"))
            .and_then(crate::model::str_of)
            .unwrap_or("#000000")
            .to_owned();
        let normalized = normalize_fill(fill, &bg);
        let first = normalized
            .get("stops")
            .and_then(Value::as_array)
            .and_then(|s| s.first())
            .and_then(|s| s.get("color"))
            .cloned()
            .unwrap_or_default();
        cx.set(at("backgroundFill"), normalized)?;
        cx.set(at("bg"), first)?;
    }
    if let Some(s) = p.shutter {
        cx.set(
            at("shutter"),
            n(values::clamp(values::finite(s, "shutter")?, 0.0, 2.0)),
        )?;
    }
    if let Some(g) = p.audio_gain {
        cx.set(
            at("audioGain"),
            n(values::clamp(values::finite(g, "audio gain")?, 0.0, 4.0)),
        )?;
    }
    match p.audio_limit {
        Some(Some(db)) => cx.set(
            at("audioLimit"),
            n(values::clamp(values::finite(db, "audio limit")?, -24.0, 0.0)),
        )?,
        Some(None) if cx.lookup(&at("audioLimit")).is_some() => cx.remove(at("audioLimit"))?,
        _ => {}
    }
    if let Some(chain) = &p.audio_fx {
        check_master_chain(chain)?;
        if chain.as_array().is_some_and(|a| a.is_empty()) {
            if cx.lookup(&at("audioFx")).is_some() {
                cx.remove(at("audioFx"))?;
            }
        } else {
            cx.set(at("audioFx"), chain.clone())?;
        }
    }
    if let Some((start, end)) = p.work_area {
        let dur = cx.duration(None);
        let start = values::finite(start, "work area start")?.max(0.0);
        let end = dur.min(values::finite(end, "work area end")?);
        if end <= start {
            return Err(CommandError::Invalid(
                "workArea end must be after its start".into(),
            ));
        }
        cx.set(at("work"), Value::Array(vec![n(start), n(end)]))?;
    }
    Ok(())
}

/// Every composition id.
pub(super) fn comp_ids(cx: &Cx<'_>) -> Vec<String> {
    match cx.root().get("comps").map(pm_model::Node::kind) {
        Some(pm_model::NodeKind::Object(map)) => map
            .keys()
            .filter_map(|k| k.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn comp_name(cx: &Cx<'_>, id: &str) -> String {
    cx.comp_node(Some(id))
        .ok()
        .and_then(|c| c.get("name"))
        .and_then(crate::model::str_of)
        .unwrap_or_default()
        .to_owned()
}

/// `uniqueName(base, except)`.
pub(super) fn unique_name(cx: &Cx<'_>, base: &str, except: Option<&str>) -> String {
    let taken: HashSet<String> = comp_ids(cx)
        .into_iter()
        .filter(|id| Some(id.as_str()) != except)
        .map(|id| comp_name(cx, &id))
        .collect();
    if !taken.contains(base) {
        return base.to_owned();
    }
    let stem = strip_number(base);
    (2..)
        .map(|n| format!("{stem} {n}"))
        .find(|c| !taken.contains(c))
        .expect("unbounded")
}

/// `/\s+\d+$/` removed.
fn strip_number(s: &str) -> &str {
    let t = s.trim_end_matches(|c: char| c.is_ascii_digit());
    if t.len() < s.len() && t.ends_with(char::is_whitespace) {
        t.trim_end()
    } else {
        s
    }
}

/// Pre-comp layers that show `comp_id`, as (composition, layer id).
fn users(cx: &Cx<'_>, comp_id: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in comp_ids(cx) {
        for l in cx.layers(Some(&c)) {
            if values::text(&l, "type") == Some("precomp")
                && l.get("d")
                    .and_then(|d| d.get("comp"))
                    .and_then(Value::as_str)
                    == Some(comp_id)
            {
                out.push((
                    c.clone(),
                    values::text(&l, "id").unwrap_or_default().to_owned(),
                ));
            }
        }
    }
    out
}

/// `writeSettings(id, patch)`.
fn write_settings(cx: &mut Cx<'_>, comp_id: &str, s: &NewComp) -> Result<(), CommandError> {
    let node = cx.comp_node(Some(comp_id))?.to_value();
    let mut path = cx.comp_path(Some(comp_id));
    let at = |path: &mut Vec<pm_model::PathPart>, k: &str| {
        let mut p = path.clone();
        p.push(k.into());
        p
    };
    if let Some(name) = s
        .name
        .as_deref()
        .map(values::js_trim)
        .filter(|n| !n.is_empty())
    {
        let previous = values::text(&node, "name").unwrap_or_default().to_owned();
        let unique = unique_name(cx, name, Some(comp_id));
        cx.set(at(&mut path, "name"), values::s(&unique))?;
        for (c, l) in users(cx, comp_id) {
            let loc = cx.find(&l)?;
            if loc.comp_id.as_deref() == Some(c.as_str()) {
                let layer = cx.layer_node(&loc)?.to_value();
                if values::text(&layer, "name") == Some(previous.as_str()) {
                    let mut p = loc.path();
                    p.push("name".into());
                    cx.set(p, values::s(&unique))?;
                }
            }
        }
    }
    if let Some(w) = s.width {
        cx.set(at(&mut path, "w"), n(16f64.max(values::js_round(w))))?;
    }
    if let Some(h) = s.height {
        cx.set(at(&mut path, "h"), n(16f64.max(values::js_round(h))))?;
    }
    if let Some(fps) = s.fps {
        cx.set(at(&mut path, "fps"), n(values::clamp(fps, 1.0, 240.0)))?;
    }
    if let Some(d) = s.duration {
        let fps = cx.fps(Some(comp_id));
        let dur = (1.0 / fps).max(d);
        cx.set(at(&mut path, "dur"), n(dur))?;
        let work = node.get("work").and_then(Value::as_array).cloned();
        let (w0, w1) = match work.as_deref() {
            Some([a, b, ..]) => (track::js_number(a), track::js_number(b)),
            _ => (0.0, dur),
        };
        let (mut a, mut b) = (w0.min(dur), w1.max(0.0).min(dur));
        if b <= a {
            (a, b) = (0.0, dur);
        }
        cx.set(at(&mut path, "work"), Value::Array(vec![n(a), n(b)]))?;
    }
    if let Some(bg) = s.background.as_deref().filter(|b| {
        let h = b.strip_prefix('#').unwrap_or("");
        h.len() == 6 && h.bytes().all(|c| c.is_ascii_hexdigit())
    }) {
        let bg = bg.to_uppercase();
        cx.set(at(&mut path, "bg"), values::s(&bg))?;
        let mut solid = Map::new();
        solid.insert("type", values::s("solid"));
        solid.insert("color", values::s(&bg));
        cx.set(
            at(&mut path, "backgroundFill"),
            normalize_fill(&Value::Object(solid), &bg),
        )?;
    }
    if s.width.is_some() || s.height.is_some() {
        let comp = cx.comp_node(Some(comp_id))?.to_value();
        for (_, l) in users(cx, comp_id) {
            let loc = cx.find(&l)?;
            for k in ["w", "h"] {
                let mut p = loc.path();
                p.extend(["d".into(), k.into()]);
                cx.set(p, comp.get(k).cloned().unwrap_or_default())?;
            }
        }
    }
    Ok(())
}

/// B / N / the ruler menu.
fn set_work_area(
    cx: &mut Cx<'_>,
    comp: Option<&str>,
    start: Option<f64>,
    end: Option<f64>,
) -> Result<(), CommandError> {
    let dur = cx.duration(comp);
    let frame = 1.0 / cx.fps(comp);
    let mut path = cx.comp_path(comp);
    path.push("work".into());
    let current = cx.value_at(&path);
    let (w0, w1) = match current
        .as_ref()
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([a, b, ..]) => (track::js_number(a), track::js_number(b)),
        _ => (0.0, dur),
    };
    let clamp = |t: f64| values::clamp(t, 0.0, dur);
    let (a, b) = match (start, end) {
        (Some(s), Some(e)) => {
            let (s, e) = (
                clamp(values::finite(s, "work area start")?),
                clamp(values::finite(e, "work area end")?),
            );
            if e - s < frame - 1e-9 {
                return Err(CommandError::Invalid(
                    "workArea end must be after its start".into(),
                ));
            }
            (s, e)
        }
        (Some(s), None) => {
            let s = clamp(values::finite(s, "work area start")?).min((w1 - frame).max(0.0));
            (s, w1.max(s + frame).min(dur))
        }
        (None, Some(e)) => {
            let e = clamp(values::finite(e, "work area end")?).max((w0 + frame).min(dur));
            (w0.min(e - frame).max(0.0), e)
        }
        (None, None) => return Ok(()),
    };
    cx.set(path, Value::Array(vec![n(a), n(b)]))
}

#[allow(clippy::too_many_arguments)]
fn set_scene_parameter(
    cx: &mut Cx<'_>,
    name: &str,
    label: &Option<String>,
    control: &Option<String>,
    value: &Value,
    min: &Option<Value>,
    max: &Option<Value>,
    options: &Option<Value>,
) -> Result<(), CommandError> {
    let name = values::js_trim(name);
    if name.is_empty() {
        return Err(CommandError::Invalid(
            "Scene parameter name is required".into(),
        ));
    }
    let path = vec!["params".into(), name.into()];
    let mut current = cx
        .value_at(&path)
        .filter(|v| v.as_object().is_some())
        .unwrap_or_else(|| {
            let mut m = Map::new();
            m.insert("name", values::s(name));
            m.insert(
                "label",
                values::s(label.as_deref().filter(|l| !l.is_empty()).unwrap_or(name)),
            );
            m.insert(
                "control",
                values::s(
                    control
                        .as_deref()
                        .filter(|c| !c.is_empty())
                        .unwrap_or("num"),
                ),
            );
            Value::Object(m)
        });
    let pick = |given: &Option<String>, existing: Option<&str>, fallback: &str| -> Value {
        values::s(
            given
                .as_deref()
                .filter(|g| !g.is_empty())
                .or(existing.filter(|e| !e.is_empty()))
                .unwrap_or(fallback),
        )
    };
    let label_v = pick(label, values::text(&current, "label"), name);
    let control_v = pick(control, values::text(&current, "control"), "num");
    let m = values::obj(&mut current);
    m.insert("label", label_v);
    m.insert("control", control_v);
    m.insert("value", value.clone());
    if let Some(v) = min.as_ref().filter(|v| !v.is_null()) {
        m.insert("min", v.clone());
    }
    if let Some(v) = max.as_ref().filter(|v| !v.is_null()) {
        m.insert("max", v.clone());
    }
    match options.as_ref().filter(|v| !v.is_null()) {
        Some(o) => {
            m.insert("options", o.clone());
        }
        None => {
            if m.get("options").is_none() {
                m.insert("options", Value::Array(Vec::new()));
            }
        }
    }
    if cx.lookup(&["params".into()]).is_none() {
        cx.set(vec!["params".into()], Value::Object(Map::new()))?;
    }
    cx.replace(path, current)
}

/// `blankComp(settings)` + `create`.
pub(super) fn create(cx: &mut Cx<'_>, comp_id: &str, s: &NewComp) -> Result<(), CommandError> {
    let invalid = |message: &str| Err(CommandError::Invalid(message.into()));
    let outside = |v: Option<f64>, min: f64, max: f64| v.is_some_and(|v| !(min..=max).contains(&v));
    if comp_id.is_empty() {
        return invalid("A composition needs an id.");
    }
    if outside(s.width, 16.0, 16384.0) || outside(s.height, 16.0, 16384.0) {
        return invalid("A composition is 16 to 16384 pixels wide and high.");
    }
    if outside(s.fps, 1.0, 240.0) {
        return invalid("A composition's frame rate is 1 to 240 frames per second.");
    }
    if outside(s.duration, 1.0 / s.fps.unwrap_or(240.0), f64::MAX) {
        return invalid("A composition lasts at least one frame.");
    }
    if s.background.as_deref().is_some_and(|bg| !hex_color(bg)) {
        return invalid("A composition's background is a #RRGGBB colour.");
    }
    if comp_ids(cx).iter().any(|c| c == comp_id) {
        return Err(CommandError::Invalid(format!(
            "Composition id already exists: {comp_id}"
        )));
    }
    let base = cx.comp_node(None).map(|c| c.to_value()).unwrap_or_default();
    let w = values::js_round(s.width.or(values::num(&base, "w")).unwrap_or(1920.0));
    let h = values::js_round(s.height.or(values::num(&base, "h")).unwrap_or(1080.0));
    let fps = s.fps.or(values::num(&base, "fps")).unwrap_or(30.0);
    let dur = s.duration.or(values::num(&base, "dur")).unwrap_or(10.0);
    let bg = s.background.clone().unwrap_or_else(|| "#000000".into());
    let name = match s
        .name
        .as_deref()
        .map(values::js_trim)
        .filter(|n| !n.is_empty())
    {
        Some(n) => n.to_owned(),
        None => {
            let taken: HashSet<String> = comp_ids(cx).iter().map(|id| comp_name(cx, id)).collect();
            (1..)
                .map(|n| format!("Comp {n}"))
                .find(|c| !taken.contains(c))
                .expect("unbounded")
        }
    };
    let name = unique_name(cx, &name, None);
    let mut solid = Map::new();
    solid.insert("type", values::s("solid"));
    solid.insert("color", values::s(&bg));
    let mut m = Map::new();
    m.insert("id", values::s(comp_id));
    m.insert("name", values::s(&name));
    m.insert("w", n(w));
    m.insert("h", n(h));
    m.insert("fps", n(fps));
    m.insert("dur", n(dur));
    m.insert("bg", values::s(&bg));
    m.insert("backgroundFill", normalize_fill(&Value::Object(solid), &bg));
    m.insert("layers", Value::Array(Vec::new()));
    m.insert("comps", Value::Object(Map::new()));
    m.insert("work", Value::Array(vec![n(0.0), n(dur)]));
    m.insert("shutter", base.get("shutter").cloned().unwrap_or(n(0.5)));
    cx.set(vec!["comps".into(), comp_id.into()], Value::Object(m))
}

/// `PM.Comps.duplicate(id)`.
pub(super) fn duplicate(cx: &mut Cx<'_>, comp_id: &str, new_id: &str) -> Result<(), CommandError> {
    let mut copy = cx.comp_node(Some(comp_id))?.to_value();
    if comp_ids(cx).iter().any(|c| c == new_id) {
        return Err(CommandError::Invalid(format!(
            "Composition id already exists: {new_id}"
        )));
    }
    let name = values::text(&copy, "name").unwrap_or_default().to_owned();
    let name = unique_name(cx, &format!("{} 2", strip_number(&name)), None);
    let layers = cx.layers(Some(comp_id));
    let copies = clone_layers(&layers);
    let m = values::obj(&mut copy);
    m.insert("id", values::s(new_id));
    m.insert("name", values::s(&name));
    m.insert("layers", Value::Array(copies));
    m.insert("comps", Value::Object(Map::new()));
    cx.set(vec!["comps".into(), new_id.into()], copy)
}

/// `cloneLayers`: preserve names, renew keys and remap links among the copies.
fn clone_layers(layers: &[Value]) -> Vec<Value> {
    let ids: Vec<(String, String)> = layers
        .iter()
        .map(|l| {
            (
                values::text(l, "id").unwrap_or_default().to_owned(),
                new_id_for("L"),
            )
        })
        .collect();
    let map = |id: Option<&str>| {
        id.and_then(|id| ids.iter().find(|(s, _)| s == id).map(|(_, n)| n.clone()))
    };
    // A/V pairs among the copies get links of their own.
    let mut links: Vec<(String, String)> = vec![];
    for l in layers {
        if let Some(link) = l.get("editLink").and_then(|k| values::text(k, "id"))
            && !links.iter().any(|(old, _)| old == link)
        {
            links.push((link.to_owned(), new_id_for("link")));
        }
    }
    layers
        .iter()
        .zip(&ids)
        .map(|(l, (_, nid))| {
            let mut c = layers::clone_layer(l, nid, layers);
            super::groups::remap_controls(&mut c, |target| map(Some(target)));
            let m = values::obj(&mut c);
            m.insert("name", l.get("name").cloned().unwrap_or_default());
            for f in ["parent", "group", "matteSource"] {
                if m.get(f).is_some_and(Value::is_truthy) {
                    let v = map(m.get(f).and_then(Value::as_str))
                        .map(|s| values::s(&s))
                        .unwrap_or(Value::Null);
                    m.insert(f, v);
                }
            }
            // A crossfade pairs the copies, never a clip of the original.
            for edge in ["transitionIn", "transitionOut"] {
                if let Some(t) = m.get_mut(edge).filter(|t| t.as_object().is_some()) {
                    match map(values::text(t, "paired")) {
                        Some(peer) => {
                            values::obj(t).insert("paired", values::s(&peer));
                        }
                        None if values::text(t, "paired").is_some() => {
                            *t = Value::Null;
                        }
                        None => {}
                    }
                }
            }
            if let Some(link) = m.get_mut("editLink").filter(|k| k.as_object().is_some()) {
                let fresh = values::text(link, "id")
                    .and_then(|id| links.iter().find(|(old, _)| old == id))
                    .map(|(_, new)| new.clone());
                if let Some(fresh) = fresh {
                    values::obj(link).insert("id", values::s(&fresh));
                }
            }
            if let Some(fx) = m.get_mut("fx").and_then(Value::as_array_mut) {
                for e in fx {
                    if let Some(inputs) = e
                        .as_object_mut()
                        .and_then(|e| e.get_mut("inputs"))
                        .and_then(Value::as_object_mut)
                    {
                        for (_, r) in inputs.iter_mut() {
                            if let Some(t) = map(values::text(r, "layerId")) {
                                values::obj(r).insert("layerId", values::s(&t));
                            }
                        }
                    }
                }
            }
            c
        })
        .collect()
}

/// `PM.Comps.release`: the carrier retains the pre-comp's identity and rig.
fn release_precomp(cx: &mut Cx<'_>, layer_id: &str) -> Result<(), CommandError> {
    use super::{channels, timing};
    let (loc, layer) = cx.layer(layer_id)?;
    let invalid = |message: &str| CommandError::Invalid(message.into());
    if values::text(&layer, "type") != Some("precomp") {
        return Err(invalid("Select a pre-comp layer to release"));
    }
    let sub_id = layer.get("d").and_then(|d| values::text(d, "comp"));
    let sub = sub_id
        .and_then(|id| cx.comp_node(Some(id)).ok())
        .ok_or_else(|| invalid("This pre-comp’s composition is missing"))?
        .to_value();
    cx.check_lock(&loc, layer_id)
        .map_err(|_| invalid("Unlock the pre-comp before releasing it"))?;
    if layer.get("threeD").is_some_and(Value::is_truthy) {
        return Err(invalid("Turn off 3D on the pre-comp before releasing it"));
    }
    if values::text(&layer, "effectSpace") == Some("source") {
        return Err(invalid(
            "Set Effect Space to Composition before releasing this pre-comp",
        ));
    }
    let speed = layer.get("d").and_then(|d| d.get("speed"));
    let variable_speed = speed.is_some_and(|s| {
        values::is_property(s)
            && (s
                .get("kf")
                .and_then(Value::as_array)
                .is_some_and(|k| !k.is_empty())
                || s.get("expr").is_some_and(Value::is_truthy))
    });
    let speed_value = speed
        .and_then(|s| {
            if values::is_property(s) {
                s.get("v")
            } else {
                Some(s)
            }
        })
        .filter(|s| !s.is_null())
        .map(track::js_number)
        .unwrap_or(1.);
    if variable_speed || speed_value != 1. {
        return Err(invalid(
            "Remove time remapping and speed changes before releasing this pre-comp",
        ));
    }
    let start = values::num(&layer, "from").unwrap_or(0.);
    let end = start + values::num(&layer, "dur").unwrap_or(0.);
    let node = pm_model::Node::from_value(layer.clone(), 0);
    let (remap, source_start) = cx.kernel(loc.comp_id.as_deref(), |edit| {
        edit.read_with(&node, |scope, layer| {
            let remap = layer.get("d").and_then(|d| d.get("timeRemap"));
            let enabled = scope
                .evaluated(layer, remap, start, "c.timeRemap")?
                .truthy();
            // Admission requires unit, static speed. At local time zero the
            // source timestamp is exactly evaluated trim, including its keys.
            let trim = layer.get("d").and_then(|d| d.get("trim"));
            let trim = scope.evaluated(layer, trim, start, "c.trim")?;
            let source_start = if trim.truthy() { trim.to_number() } else { 0. };
            Ok((enabled, source_start))
        })
    })?;
    if !source_start.is_finite() {
        return Err(invalid(
            "The pre-comp source start must be finite before releasing it",
        ));
    }
    if remap {
        return Err(invalid(
            "Remove time remapping and speed changes before releasing this pre-comp",
        ));
    }
    let children = sub
        .get("layers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if children.iter().any(|child| {
        matches!(
            child.get("d").and_then(|d| values::text(d, "definition")),
            Some("powermove.3d.camera" | "powermove.3d.light")
        )
    }) {
        return Err(invalid(
            "This pre-comp has its own camera or lights. Open it to work on its 3D scene.",
        ));
    }
    let comp = cx.comp_node(loc.comp_id.as_deref())?.to_value();
    let (w, h, dur) = (
        values::num(&comp, "w").unwrap_or(1.),
        values::num(&comp, "h").unwrap_or(1.),
        cx.duration(loc.comp_id.as_deref()),
    );
    let mut group = layers::make_layer(
        "group",
        layer_id,
        values::text(&layer, "name"),
        (w, h, dur),
        &Map::new(),
        &Map::new(),
    )?;
    for key in [
        "id",
        "from",
        "dur",
        "on",
        "shy",
        "solo",
        "color",
        "blend",
        "mblur",
        "parent",
        "parentSpace",
        "group",
        "groupSpace",
        "p",
        "fx",
        "masks",
        "matteSource",
        "matteMode",
        "transitionIn",
        "transitionOut",
        "track",
    ] {
        if let Some(value) = layer.get(key) {
            values::obj(&mut group).insert(key, value.clone());
        }
    }
    values::obj(&mut group).insert("collapsed", Value::Bool(false));
    let offset = start - source_start;
    let mut copies = clone_layers(&children);
    // The pre-comp's transform, which the group takes over, is in pixels.
    let nodes: Vec<_> = copies
        .iter()
        .map(|l| pm_model::Node::from_value(l.clone(), 0))
        .collect();
    let in_scene: HashSet<String> = nodes
        .iter()
        .filter(|l| ParentSpace::placing(&nodes, l) == ParentSpace::Scene)
        .filter_map(|l| {
            l.get("id")
                .and_then(crate::model::str_of)
                .map(str::to_owned)
        })
        .collect();
    let in_scene = |l: &Value| values::text(l, "id").is_some_and(|id| in_scene.contains(id));
    for copy in &mut copies {
        if !copy.get("group").is_some_and(Value::is_truthy) {
            let scene = in_scene(copy);
            let m = values::obj(copy);
            m.insert("group", values::s(layer_id));
            if scene {
                m.insert(
                    ParentSpace::GROUP_KEY,
                    values::s(ParentSpace::Pixels.name()),
                );
            }
        }
        let old_from = values::num(copy, "from").unwrap_or(0.) + offset;
        values::obj(copy).insert("from", n(old_from));
        if values::text(copy, "type") == Some("group") {
            continue;
        }
        let from = old_from.max(start);
        let to = (old_from + values::num(copy, "dur").unwrap_or(0.)).min(end);
        if to <= from {
            values::obj(copy).insert("on", Value::Bool(false));
            continue;
        }
        if from > old_from {
            let source = copy.clone();
            timing::start_patch(copy, &source, from);
            for (_, path) in channels::all(copy) {
                if let Some(keys) = channels::get_mut(copy, &path)
                    .and_then(Value::as_object_mut)
                    .and_then(|prop| prop.get_mut("kf"))
                    .and_then(Value::as_array_mut)
                {
                    for key in keys {
                        let t = values::num(key, "t").unwrap_or(0.);
                        values::obj(key).insert("t", n(t - (from - old_from)));
                    }
                }
            }
            values::obj(copy).insert("from", n(from));
        }
        values::obj(copy).insert("dur", n(to - from));
    }
    let mut host = cx.layers(loc.comp_id.as_deref());
    let index = host
        .iter()
        .position(|l| values::text(l, "id") == Some(layer_id))
        .ok_or_else(|| invalid("Select a pre-comp layer to release"))?;
    host.splice(index..=index, std::iter::once(group).chain(copies));
    layers::write_layers(
        cx,
        loc.comp_id.as_deref(),
        layers::normalize_group_stack(host),
    )
}

pub(super) fn new_id_for(prefix: &str) -> String {
    super::new_id(prefix)
}

/// `PM.Comps.remove(id)`.
fn delete(cx: &mut Cx<'_>, comp_id: &str, fallback: Option<&str>) -> Result<(), CommandError> {
    cx.comp_node(Some(comp_id))?;
    let all = comp_ids(cx);
    if all.len() <= 1 {
        return Err(CommandError::Invalid(
            "The last composition cannot be deleted".into(),
        ));
    }
    if cx.comp_id(None).as_deref() == Some(comp_id) {
        let next = fallback
            .filter(|f| *f != comp_id && all.iter().any(|c| c == f))
            .map(str::to_owned)
            .or_else(|| all.iter().find(|c| *c != comp_id).cloned())
            .expect("another composition");
        cx.set(vec!["compId".into()], values::s(&next))?;
    }
    for c in all.iter().filter(|c| *c != comp_id) {
        let layers = cx.layers(Some(c));
        let doomed: HashSet<String> = layers
            .iter()
            .filter(|l| {
                values::text(l, "type") == Some("precomp")
                    && l.get("d")
                        .and_then(|d| d.get("comp"))
                        .and_then(Value::as_str)
                        == Some(comp_id)
            })
            .filter_map(|l| values::text(l, "id").map(str::to_owned))
            .collect();
        if doomed.is_empty() {
            continue;
        }
        let next: Vec<Value> = layers
            .into_iter()
            .filter(|l| !values::text(l, "id").is_some_and(|i| doomed.contains(i)))
            .map(|mut l| {
                if values::text(&l, "parent").is_some_and(|p| doomed.contains(p)) {
                    values::obj(&mut l).insert("parent", Value::Null);
                }
                l
            })
            .collect();
        layers::write_layers(cx, Some(c), next)?;
    }
    cx.remove(vec!["comps".into(), comp_id.into()])
}

/// A master chain: an array of audio effect entries with unique ids.
fn check_master_chain(chain: &Value) -> Result<(), CommandError> {
    let invalid = |m: String| Err(CommandError::Invalid(m));
    let Some(entries) = chain.as_array() else {
        return invalid("audioFx must be an array of audio effects".into());
    };
    let mut ids = std::collections::HashSet::new();
    for e in entries {
        let id = e.get("id").and_then(Value::as_str).unwrap_or_default();
        let ty = e.get("type").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() || !ids.insert(id.to_owned()) {
            return invalid(format!("audioFx effect ids must be unique and not empty: {id:?}"));
        }
        if super::effects::chain_for_type(ty) != super::effects::AUDIO_FX {
            return invalid(format!("The master bus takes audio effects (audio.*), not {ty:?}"));
        }
        if e.get("p").is_some_and(|p| p.as_object().is_none()) {
            return invalid(format!("audioFx effect {id}: p must be an object"));
        }
    }
    Ok(())
}
