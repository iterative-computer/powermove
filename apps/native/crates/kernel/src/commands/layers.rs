//! Layer records: fields and switches, creation, deletion, duplication,
//! paste, and stack order.
//!
//! Ports `setLayer`, `addLayer`, `deleteLayers`, `reorderLayer` and the
//! `delete_layers` lock policy of `legacy/core/editing.ts`, `PM.mkLayer`,
//! `PM.cloneLayer` and `PM.removeLayers` of `legacy/core/model.ts`, and the
//! stacking shortcuts of `ui/shortcuts.ts`.

use std::collections::HashSet;

use pm_model::patch::PathPart;
use pm_model::{Map, Op, Value};

use super::hierarchy::Hierarchy;
use super::properties::{self, SetProperty};
use super::values::{self, property};
use super::{Cx, channels, new_id};
use crate::error::CommandError;

#[path = "svg_import.rs"]
mod svg_import;
pub use svg_import::{SvgBlock, SvgLayer};

/// Blend modes (`PM.BLENDS`).
/// What a sounding layer carries (`audioRole`).
pub const AUDIO_ROLES: [&str; 3] = ["dialogue", "music", "effects"];
pub const BLEND_MODES: [&str; 9] = [
    "normal",
    "add",
    "screen",
    "multiply",
    "overlay",
    "softlight",
    "difference",
    "lighten",
    "darken",
];

/// Layer types (`TYPE_META`).
pub const LAYER_TYPES: [&str; 13] = [
    "solid",
    "text",
    "shape",
    "image",
    "video",
    "audio",
    "adjustment",
    "shader",
    "extension",
    "null",
    "precomp",
    "group",
    "captions",
];

/// A reparent request: the new parent (or none) and the time whose pose is
/// kept (`preserveParentPose(PM, layer, parent, PM.time)`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParentChange {
    pub parent: Option<String>,
    /// The playhead (composition seconds).
    pub time: f64,
}

/// Where a layer's effects run (`effectSpace`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectSpace {
    Composition,
    Source,
}

/// The editable fields of `set_layer` (`LAYER_FIELDS`). `None` leaves a
/// field alone. Build with struct-update syntax:
/// `LayerPatch { solo: Some(true), ..Default::default() }`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerPatch {
    /// Trimmed; blank keeps the old name.
    pub name: Option<String>,
    /// `from` (start on the timeline, seconds). Finite.
    pub from: Option<f64>,
    /// `dur`, at least one frame. Finite.
    pub duration: Option<f64>,
    /// `on`.
    pub visible: Option<bool>,
    /// `lock` (a bare unlock is allowed on a locked layer for humans).
    pub locked: Option<bool>,
    pub shy: Option<bool>,
    pub solo: Option<bool>,
    /// One of [`BLEND_MODES`]; keys `l.blend` when it is animated. Audio
    /// layers only accept `normal`.
    pub blend: Option<String>,
    /// `mblur`; keys `l.mblur` when animated. Audio layers refuse `true`.
    pub motion_blur: Option<bool>,
    /// Reparent keeping the world pose (and 3D aim). Refuses self, a layer
    /// that cannot be a parent, a cycle; audio layers cannot have parents.
    pub parent: Option<ParentChange>,
    /// Track matte source (`matteSource`, `Some(None)` removes it); refuses
    /// a cycle; sets `matteMode` to alpha when the layer had none.
    pub matte_source: Option<Option<String>>,
    /// Label color.
    pub color: Option<String>,
    /// Optional user-assigned timeline label; Some(None) restores the type colour.
    pub label_color: Option<Option<String>>,
    /// Timeline disclosure (`collapsed`).
    pub collapsed: Option<bool>,
    /// What a sounding layer carries (`audioRole`): one of [`AUDIO_ROLES`];
    /// `Some(None)` clears it. The Audio panel's quick fixes follow it.
    pub audio_role: Option<Option<String>>,
    /// The 3D switch. Models, lights and cameras are always 3D; audio and
    /// adjustment layers cannot be.
    pub three_d: Option<bool>,
    /// Scale link (`scaleLinked`).
    pub scale_linked: Option<bool>,
    /// Separate Dimensions (`separateDimensions`).
    pub separate_dimensions: Option<bool>,
    /// Pre-comp layers only (`continuousRaster`).
    pub continuous_raster: Option<bool>,
    /// Effect processing space; `source` requires a 2D content layer whose
    /// effects all support source processing.
    pub effect_space: Option<EffectSpace>,
    /// The playhead: where an animated blend mode or motion blur switch is
    /// keyed (`PM.time` in the old command).
    pub time: f64,
}

/// `add_layer`: a new layer from `PM.mkLayer(type)` defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct AddLayer {
    /// The new layer's id (make one with [`super::new_id`]`("L")`); refused
    /// when taken (`Layer id already exists: id`).
    pub id: String,
    /// One of [`LAYER_TYPES`] (`Unknown layer type: x`).
    pub layer_type: String,
    /// Target composition (`None`: the open one).
    pub comp: Option<String>,
    /// Default: the type's label.
    pub name: Option<String>,
    /// Start; default: the playhead snapped to a frame.
    pub from: Option<f64>,
    /// Default: to the end of the composition (at least 0.1 s).
    pub duration: Option<f64>,
    /// Merged over the type's default content (`d`).
    pub content: Map,
    /// Static values of existing channels (`{ "opacity": 50 }`).
    pub properties: Map,
    pub color: Option<String>,
    /// Stack index (0 = top, the default), clamped.
    pub index: Option<usize>,
    pub parent: Option<String>,
    pub blend: Option<String>,
    pub motion_blur: Option<bool>,
    pub visible: Option<bool>,
    pub shy: Option<bool>,
    pub collapsed: Option<bool>,
    /// The Tracks timeline's lane for it (`track`); `None`: none chosen,
    /// the timeline packs it where it fits.
    pub track: Option<u32>,
    /// The playhead (for the default `from`).
    pub time: f64,
}

/// One record of [`LayerCommand::InsertBlock`]: a layer built as `add` would
/// build it, in the group `group` (a group record earlier in the block).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockLayer {
    pub add: AddLayer,
    pub group: Option<String>,
    pub locked: bool,
}

/// Stacking shortcuts (Cmd+[ / Cmd+] and their Shift variants).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restack {
    Forward,
    Backward,
    Front,
    Back,
}

/// Layer commands. Undo labels are on [`LayerCommand::label`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum LayerCommand {
    /// `set_layer` (`setLayer`): any of [`LayerPatch`]'s fields. Locked layers
    /// refuse everything but a human's bare unlock. Label: the field's name
    /// ("Rename Layer", "Hide Layer", "Solo Layer", "Set Parent", ...), else
    /// "Edit Layer".
    Set { layer_id: String, patch: LayerPatch },
    /// `add_layer` (`addLayer`). Label "Add Layer". The caller selects the
    /// new layer (the old command did unless `select: false`).
    Add(Box<AddLayer>),
    /// `delete_layers`: the layers and everything inside the groups among
    /// them; children parented to a deleted layer are unparented while
    /// preserving their world pose. Locked layers are skipped (all locked:
    /// `All targeted layers are locked`; a group with locked contents:
    /// `Unlock the group and its contents before deleting`). Label "Delete
    /// Layers".
    Delete { layer_ids: Vec<String> },
    /// Same as [`LayerCommand::Delete`], evaluating surviving parented
    /// children's world pose at `time` (the playhead) before unparenting.
    DeleteAt { layer_ids: Vec<String>, time: f64 },
    /// Cmd+D (`duplicate`: `pasteLayers` of the selection in place): copies
    /// (`PM.cloneLayer`: numbered names, fresh key ids) inserted above the
    /// topmost one, links between copies remapped. Any locked layer refuses.
    /// `new_ids` pairs with `layer_ids` (same length). Label "Duplicate".
    Duplicate {
        layer_ids: Vec<String>,
        new_ids: Vec<String>,
    },
    /// Cmd+V layers (`pasteLayers`): clipboard records cloned
    /// (`PM.cloneLayer`), ids from `new_ids` (same length); parents, groups,
    /// mattes and effect layer inputs follow the copies or stay when they
    /// name a layer of the target composition. Inserted at `index` (the
    /// topmost selected row; default the top). With `time` (the playhead)
    /// the block keeps its relative timing and starts there (its earliest
    /// non-group layer). `foreign`: the layers come from another document,
    /// where an id outside the pasted set names unrelated content, so those
    /// bindings are cleared instead of kept. Label "Paste".
    Paste {
        comp: Option<String>,
        layers: Vec<Value>,
        new_ids: Vec<String>,
        index: Option<usize>,
        time: Option<f64>,
        foreign: bool,
    },
    /// Figma paste (`PM.proj.layers.unshift(...plan.layers)`): layers built
    /// like [`LayerCommand::Add`] at the top of the open composition, in
    /// this stack order, with their group membership and lock; names and
    /// group-local transforms stay exactly as given. Label `label`.
    InsertBlock {
        label: String,
        layers: Vec<BlockLayer>,
    },
    /// Place or refresh a parsed editable SVG block in one transaction.
    Svg(Box<SvgBlock>),
    UseSvgImage {
        layer: String,
        image: String,
        time: f64,
    },
    /// `reorder_layer` (`reorderLayer`): moves the layer (with a group's
    /// members) to `index`, entering or leaving the destination's group.
    /// `Unlock the destination before moving layers`. Entering or leaving a
    /// group keeps the world pose at `time` (the playhead). Label "Reorder
    /// Layer".
    Reorder {
        layer_id: String,
        index: usize,
        time: f64,
    },
    /// Bring Forward / Send Backward / Bring to Front / Send to Back
    /// (`orderLayers`): unlocked layers step past neighbours that are neither
    /// selected nor locked (locked layers are barriers). Label "Bring
    /// forward", "Send backward", "Bring to front", "Send to back".
    Restack { layer_ids: Vec<String>, to: Restack },
    /// `transform_layers`: a generated tool's higher-order edit, compiled to
    /// primitive commands (`PM.Capabilities.compile`) over the open
    /// composition. `selection` is the selected layer ids in pick order.
    TransformLayers {
        transform: Value,
        state: Value,
        selection: Vec<String>,
        time: f64,
    },
}

impl LayerCommand {
    pub fn label(&self) -> String {
        match self {
            LayerCommand::Set { patch, .. } => patch_label(patch),
            LayerCommand::Add(_) => "Add Layer",
            LayerCommand::Delete { .. } | LayerCommand::DeleteAt { .. } => "Delete Layers",
            LayerCommand::Duplicate { .. } => "Duplicate",
            LayerCommand::Paste { .. } => "Paste",
            LayerCommand::InsertBlock { label, .. } => return label.clone(),
            LayerCommand::UseSvgImage { .. } => "Use SVG as Image",
            LayerCommand::Svg(block) => {
                if block.update.is_some() {
                    "Update from File"
                } else {
                    "Import SVG"
                }
            }
            LayerCommand::Reorder { .. } => "Reorder Layer",
            LayerCommand::Restack { to, .. } => match to {
                Restack::Forward => "Bring forward",
                Restack::Backward => "Send backward",
                Restack::Front => "Bring to front",
                Restack::Back => "Send to back",
            },
            LayerCommand::TransformLayers { .. } => "Transform Layers",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        match self {
            LayerCommand::Set { layer_id, patch } => set_layer(cx, layer_id, patch),
            LayerCommand::Add(c) => add_layer(cx, c),
            LayerCommand::Delete { layer_ids } => delete_layers(cx, layer_ids, 0.0),
            LayerCommand::DeleteAt { layer_ids, time } => delete_layers(cx, layer_ids, *time),
            LayerCommand::Duplicate { layer_ids, new_ids } => duplicate(cx, layer_ids, new_ids),
            LayerCommand::Paste {
                comp,
                layers,
                new_ids,
                index,
                time,
                foreign,
            } => paste(cx, comp.as_deref(), layers, new_ids, *index, *time, *foreign),
            LayerCommand::InsertBlock { layers, .. } => insert_block(cx, layers),
            LayerCommand::Svg(block) => svg_import::apply(cx, block),
            LayerCommand::UseSvgImage { layer, image, time } => {
                svg_import::flatten(cx, layer, image, *time)
            }
            LayerCommand::Reorder {
                layer_id,
                index,
                time,
            } => reorder(cx, layer_id, *index, *time),
            LayerCommand::Restack { layer_ids, to } => restack(cx, layer_ids, *to),
            LayerCommand::TransformLayers {
                transform,
                state,
                selection,
                time,
            } => super::capabilities::run(cx, transform, state, selection, *time),
        }
    }
}

/// `TYPE_META[type].transform !== false`.
pub(crate) fn transformable(layer_type: &str) -> bool {
    layer_type != "audio"
}

/// `TYPE_META[type].effects !== false`.
pub(crate) fn has_effects(layer_type: &str) -> bool {
    layer_type != "audio"
}

fn type_label(t: &str) -> &'static str {
    match t {
        "solid" => "Solid",
        "text" => "Text",
        "shape" => "Shape",
        "image" => "Image",
        "video" => "Video",
        "audio" => "Audio",
        "adjustment" => "Adjustment",
        "shader" => "Shader",
        "extension" => "Extension",
        "null" => "Null",
        "group" => "Group",
        "precomp" => "Precomp",
        "captions" => "Captions",
        _ => "Layer",
    }
}

fn type_color(t: &str) -> &'static str {
    match t {
        "solid" | "audio" => "#4C8DFF",
        "text" => "#E8E2CF",
        "shape" => "#6C7BE8",
        "image" => "#A9A9AE",
        "video" => "#3B62E8",
        "adjustment" => "#A78BFA",
        "shader" => "#FF6B1A",
        "extension" => "#9B8CFF",
        "null" => "#6a6a70",
        "group" | "precomp" => "#3FCF8E",
        "captions" => "#F2C14E",
        _ => "#A9A9AE",
    }
}

/// `CHANNELS_3D` (`legacy/core/space-3d.ts`).
pub(crate) const CHANNELS_3D: [(&str, f64); 11] = [
    ("perspective", 50.0),
    ("position.z", 0.0),
    ("anchor.z", 0.0),
    ("scale.z", 100.0),
    ("rotation.x", 0.0),
    ("rotation.y", 0.0),
    ("orientation.x", 0.0),
    ("orientation.y", 0.0),
    ("orientation.z", 0.0),
    ("dofBlur", 0.0),
    ("dofFocus", 0.0),
];

const PLANAR_CHANNELS: [(&str, f64); 9] = [
    ("anchor.x", 0.0),
    ("anchor.y", 0.0),
    ("position.x", 0.0),
    ("position.y", 0.0),
    ("scale.x", 100.0),
    ("scale.y", 100.0),
    ("rotation", 0.0),
    ("opacity", 100.0),
    ("skew", 0.0),
];

fn n(x: f64) -> Value {
    Value::Number(x)
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(*k, v.clone());
    }
    Value::Object(m)
}

/// What a content channel a layer does not store stands at: a clip's own
/// sound is at unity, and text has no outline until it is given one.
pub fn content_default(field: &str) -> Option<Value> {
    match field {
        "audioGain" => Some(n(1.0)),
        "stroke" => Some(n(0.0)),
        "strokeColor" => Some(values::s("#000000")),
        _ => None,
    }
}

/// `PM.mkLayer(type, opts, comp)` for the types the core can build without
/// a registry (extension and shader layers need their owning definitions).
pub(crate) fn make_layer(
    layer_type: &str,
    id: &str,
    name: Option<&str>,
    comp: (f64, f64, f64),
    content: &Map,
    properties: &Map,
) -> Result<Value, CommandError> {
    let (w, h, dur) = comp;
    if layer_type == "extension"
        && let Some(result) = super::scene3d::make_known_layer(id, name, comp, content, properties)
    {
        return result;
    }
    let mut p = Map::new();
    if transformable(layer_type) {
        for (k, v) in CHANNELS_3D {
            p.insert(k, property(n(v)));
        }
        for (k, default) in PLANAR_CHANNELS {
            let v = match k {
                "position.x" => w / 2.0,
                "position.y" => h / 2.0,
                _ => default,
            };
            p.insert(k, property(n(v)));
        }
    }
    let label = name
        .filter(|s| !s.is_empty())
        .unwrap_or(type_label(layer_type));
    let mut l = Map::new();
    l.insert("id", values::s(id));
    l.insert("type", values::s(layer_type));
    l.insert("name", values::s(label));
    l.insert("from", n(0.0));
    l.insert("dur", n(dur));
    l.insert("on", Value::Bool(true));
    l.insert("lock", Value::Bool(false));
    l.insert("shy", Value::Bool(false));
    l.insert("collapsed", Value::Bool(true));
    l.insert("color", values::s(type_color(layer_type)));
    l.insert("blend", values::s("normal"));
    l.insert("mblur", Value::Bool(false));
    l.insert("parent", Value::Null);
    l.insert("fx", Value::Array(Vec::new()));
    l.insert("transitionIn", Value::Null);
    l.insert("transitionOut", Value::Null);
    l.insert("masks", Value::Array(Vec::new()));
    l.insert("locked_intent", Value::Object(Map::new()));
    let set_p = |p: &mut Map, k: &str, v: f64| {
        if let Some(ch) = p.get_mut(k).and_then(Value::as_object_mut) {
            ch.insert("v", n(v));
        }
    };
    let d = match layer_type {
        "shader" => obj(&[
            ("code", values::s(super::shader::TEMPLATE)),
            ("w", n(w)),
            ("h", n(h)),
            ("uniforms", Value::Object(Map::new())),
        ]),
        "extension" => obj(&[
            ("definition", values::s("")),
            ("version", n(1.)),
            ("w", n(w)),
            ("h", n(h)),
            ("params", Value::Object(Map::new())),
            ("data", Value::Object(Map::new())),
        ]),
        "captions" => super::captions::initial_content(content, h)?,
        "solid" => obj(&[
            ("color", values::s("#1b1b1f")),
            ("w", n(w)),
            ("h", n(h)),
            ("radius", n(0.0)),
        ]),
        "shape" => obj(&[
            ("shape", values::s("rect")),
            ("color", values::s("#E8E2CF")),
            ("w", n(480.0)),
            ("h", n(480.0)),
            ("radius", n(24.0)),
            ("stroke", n(0.0)),
            ("strokeColor", values::s("#ffffff")),
            ("points", n(5.0)),
        ]),
        "text" => obj(&[
            ("text", values::s("Powermove")),
            ("boxWidth", property(n(0.0))),
            ("boxHeight", property(n(0.0))),
            ("font", values::s(&pm_text::new_text::family())),
            ("weight", n(600.0)),
            ("size", n(128.0)),
            ("tracking", n(-2.0)),
            ("leading", n(1.1)),
            ("color", values::s("#F2F2F2")),
            ("align", values::s("center")),
            ("italic", Value::Bool(false)),
        ]),
        "image" => obj(&[
            ("asset", Value::Null),
            ("fit", values::s("cover")),
            ("w", n(1920.0)),
            ("h", n(1080.0)),
        ]),
        "video" => obj(&[
            ("asset", Value::Null),
            ("fit", values::s("cover")),
            ("trim", n(0.0)),
            ("speed", n(1.0)),
            ("embeddedAudio", Value::Bool(false)),
            ("w", n(1920.0)),
            ("h", n(1080.0)),
        ]),
        "audio" => {
            l.insert("color", values::s("#4C8DFF"));
            obj(&[
                ("asset", Value::Null),
                ("gain", n(1.0)),
                ("trim", n(0.0)),
                ("fadeIn", n(0.0)),
                ("fadeOut", n(0.0)),
            ])
        }
        "null" => {
            set_p(&mut p, "anchor.x", 50.0);
            set_p(&mut p, "anchor.y", 50.0);
            set_p(&mut p, "opacity", 0.0);
            obj(&[
                ("color", values::s("#6A6A70")),
                ("w", n(100.0)),
                ("h", n(100.0)),
                ("radius", n(0.0)),
            ])
        }
        "adjustment" => {
            set_p(&mut p, "position.x", 0.0);
            set_p(&mut p, "position.y", 0.0);
            Value::Object(Map::new())
        }
        "group" => {
            set_p(&mut p, "position.x", 0.0);
            set_p(&mut p, "position.y", 0.0);
            l.insert("scaleLinked", Value::Bool(true));
            Value::Object(Map::new())
        }
        "precomp" => obj(&[("comp", Value::Null), ("w", n(w)), ("h", n(h))]),
        other => {
            return Err(CommandError::Invalid(format!(
                "Unknown layer type: {other}"
            )));
        }
    };
    let mut d = d;
    if layer_type != "captions" {
        for (k, v) in content.iter() {
            // A font without a name is none given.
            if layer_type == "text" && k == "font" && v.as_str() == Some("") {
                continue;
            }
            values::obj(&mut d).insert(k.clone(), v.clone());
        }
    }
    for (k, v) in properties.iter() {
        if let Some(ch) = p.get_key_mut(k).and_then(Value::as_object_mut) {
            ch.insert("v", v.clone());
        }
    }
    if matches!(
        layer_type,
        "solid" | "adjustment" | "shader" | "extension" | "precomp"
    ) {
        set_p(&mut p, "position.x", 0.0);
        set_p(&mut p, "position.y", 0.0);
    }
    l.insert("p", Value::Object(p));
    l.insert("d", d);
    let mut layer = Value::Object(l);
    if layer_type == "shader" {
        super::shader::sync(&mut layer);
        super::shader::validate_handles(&layer)?;
    }
    Ok(layer)
}

pub(crate) fn make_caption_layer(
    id: &str,
    name: Option<&str>,
    comp: (f64, f64, f64),
) -> Result<Value, CommandError> {
    make_layer("captions", id, name, comp, &Map::new(), &Map::new())
}

const FORBIDDEN_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

/// `safePatch(value, label)`.
pub(crate) fn safe_patch(m: &Map, label: &str) -> Result<(), CommandError> {
    for (k, _) in m.iter() {
        let k = k.to_string_lossy();
        if FORBIDDEN_KEYS.contains(&k.as_str()) {
            return Err(CommandError::Invalid(format!("Unsafe {label} key: {k}")));
        }
    }
    Ok(())
}

/// `PM.normalizeGroupStack()`: every group directly above its members.
pub(crate) fn normalize_group_stack(layers: Vec<Value>) -> Vec<Value> {
    let mut children: std::collections::HashMap<Option<String>, Vec<usize>> =
        std::collections::HashMap::with_capacity(layers.len() / 4 + 1);
    for (i, l) in layers.iter().enumerate() {
        let parent = values::text(l, "group")
            .filter(|g| !g.is_empty())
            .map(str::to_owned);
        children.entry(parent).or_default().push(i);
    }
    let mut seen = HashSet::with_capacity(layers.len());
    let mut order = Vec::with_capacity(layers.len());
    fn visit(
        parent: Option<&str>,
        layers: &[Value],
        children: &std::collections::HashMap<Option<String>, Vec<usize>>,
        seen: &mut HashSet<String>,
        order: &mut Vec<usize>,
    ) {
        let Some(list) = children.get(&parent.map(str::to_owned)) else {
            return;
        };
        for &i in list {
            let id = values::text(&layers[i], "id")
                .unwrap_or_default()
                .to_owned();
            if !seen.insert(id.clone()) {
                continue;
            }
            order.push(i);
            if values::text(&layers[i], "type") == Some("group") {
                visit(Some(&id), layers, children, seen, order);
            }
        }
    }
    visit(None, &layers, &children, &mut seen, &mut order);
    let mut slots: Vec<Option<Value>> = layers.into_iter().map(Some).collect();
    let mut out: Vec<Value> = Vec::with_capacity(slots.len());
    for i in order {
        if let Some(layer) = slots[i].take() {
            out.push(layer);
        }
    }
    for mut layer in slots.into_iter().flatten() {
        values::obj(&mut layer).insert("group", Value::Null);
        out.push(layer);
    }
    out
}

/// Writes a composition's new layer list: records that changed are
/// patched, new ones inserted, missing ones deleted, then the order set.
pub(crate) fn write_layers(
    cx: &mut Cx<'_>,
    comp: Option<&str>,
    next: Vec<Value>,
) -> Result<(), CommandError> {
    let path = cx.layers_path(comp);
    cx.replace(path, Value::Array(next))
}

/// Stacks a composition's layers in the order of `layers` (heads or whole
/// layers, the same set): one `Order` operation, nothing rewritten.
pub(crate) fn write_order(
    cx: &mut Cx<'_>,
    comp: Option<&str>,
    layers: &[Value],
) -> Result<(), CommandError> {
    let ids: Vec<String> = layers
        .iter()
        .filter_map(|l| values::text(l, "id").map(str::to_owned))
        .collect();
    cx.order_layers(comp, &ids)
}

/// `layers[index].<field>` of a composition.
pub(crate) fn layer_field(
    cx: &Cx<'_>,
    comp: Option<&str>,
    index: usize,
    field: &str,
) -> Vec<PathPart> {
    let mut path = cx.layers_path(comp);
    path.extend([PathPart::Index(index as f64), field.into()]);
    path
}

/// `PM.wouldCycle(L, parentId)`.
pub(crate) fn would_cycle(layers: &[Value], layer: &Value, parent_id: &str) -> bool {
    let id = values::text(layer, "id").unwrap_or_default();
    if parent_id == id {
        return true;
    }
    let tree = Hierarchy::of_values(layers);
    let inside = |l: &Value, group: &str| {
        tree.ancestors_of(l)
            .into_iter()
            .any(|g| tree.id(g) == Some(group))
    };
    if inside(layer, parent_id) {
        return true;
    }
    let find = |pid: &str| tree.index_of(pid).map(|i| &layers[i]);
    let mut cur = find(parent_id);
    let mut guard = 0;
    let is_group = values::text(layer, "type") == Some("group");
    while let Some(c) = cur {
        guard += 1;
        if guard > 256 {
            break;
        }
        if values::text(c, "id") == Some(id) {
            return true;
        }
        if is_group && inside(c, id) {
            return true;
        }
        cur = values::text(c, "parent")
            .filter(|p| !p.is_empty())
            .and_then(find);
    }
    false
}

/// `validMatteSource(layers, layer, id)`.
pub(crate) fn valid_matte_source(layers: &[Value], layer: &Value, id: Option<&str>) -> bool {
    let mut seen: Vec<String> = values::text(layer, "id")
        .map(str::to_owned)
        .into_iter()
        .collect();
    let mut cursor = id.map(str::to_owned);
    while let Some(c) = cursor.filter(|c| !c.is_empty()) {
        if seen.contains(&c) {
            return false;
        }
        seen.push(c.clone());
        let Some(source) = layers
            .iter()
            .find(|l| values::text(l, "id") == Some(c.as_str()))
        else {
            return false;
        };
        if matches!(
            values::text(source, "type"),
            Some("audio" | "null" | "adjustment" | "group")
        ) {
            return false;
        }
        cursor = values::text(source, "matteSource").map(str::to_owned);
    }
    true
}

/// A switch that may be animated (`l.blend`, `l.mblur`): keyed like
/// `set_property` with hand edits overwritten, else the plain value.
fn set_switch(
    cx: &mut Cx<'_>,
    layer_id: &str,
    field: &str,
    value: Value,
    time: f64,
) -> Result<(), CommandError> {
    let (loc, layer) = cx.layer(layer_id)?;
    if layer.get(field).is_some_and(values::is_property) {
        let mut c = SetProperty::new(layer_id, format!("l.{field}"), value, time);
        c.preserve_hand_edits = false;
        properties::set_property(cx, &c)
    } else {
        let mut path = loc.path();
        path.push(field.into());
        cx.set(path, value)
    }
}

/// Plan a pure bar-move batch against one revision. Locations and inherited
/// group locks are resolved once, rather than scanning the layer stack for
/// every member. Mixed edits retain the sequential command planner.
pub(crate) fn plan_starts(
    root: &pm_model::Node,
    commands: &[super::Command],
) -> Option<Result<Vec<Op>, CommandError>> {
    use crate::model;
    use std::collections::HashMap;
    let mut requested = Vec::with_capacity(commands.len());
    let mut unique = HashSet::new();
    for command in commands {
        let super::Command::Layer(LayerCommand::Set { layer_id, patch }) = command else {
            return None;
        };
        let from = patch.from?;
        if *patch
            != (LayerPatch {
                from: Some(from),
                ..Default::default()
            })
            || !unique.insert(layer_id.as_str())
        {
            return None;
        }
        requested.push((layer_id.as_str(), from));
    }
    if requested.is_empty() {
        return None;
    }
    let locations = Cx::new(root, super::Origin::Interface).all_layers();
    let mut facts = HashMap::new();
    let mut visited_comps = HashSet::new();
    for loc in &locations {
        if !visited_comps.insert(loc.comp_id.clone()) {
            continue;
        }
        let comp = model::comp_node(root, loc.comp_id.as_deref())?;
        let layers: Vec<_> = model::layers_of(comp).collect();
        let mut by_id = HashMap::new();
        for (i, layer) in layers.iter().enumerate() {
            if let Some(id) = layer.get("id").and_then(model::str_of) {
                by_id.entry(id).or_insert(i);
            }
        }
        let mut locked = vec![None; layers.len()];
        for first in 0..layers.len() {
            let mut chain = Vec::new();
            let mut seen = HashSet::new();
            let mut at = Some(first);
            let mut inherited = false;
            while let Some(i) = at {
                if let Some(value) = locked[i] {
                    inherited |= value;
                    break;
                }
                if !seen.insert(i) {
                    inherited |= chain.iter().any(|i: &usize| {
                        layers[*i].get("lock").and_then(model::bool_of) == Some(true)
                    });
                    break;
                }
                chain.push(i);
                at = layers[i]
                    .get("group")
                    .and_then(model::str_of)
                    .and_then(|id| by_id.get(id))
                    .copied()
                    .filter(|i| layers[*i].get("type").and_then(model::str_of) == Some("group"));
            }
            for i in chain.into_iter().rev() {
                inherited |= layers[i].get("lock").and_then(model::bool_of) == Some(true);
                locked[i] = Some(inherited);
            }
        }
        for (index, layer) in layers.iter().enumerate() {
            if let Some(id) = layer.get("id").and_then(model::str_of) {
                facts.entry(id).or_insert((
                    model::LayerLoc {
                        comp_id: loc.comp_id.clone(),
                        index,
                    },
                    *layer,
                    locked[index].unwrap_or(false),
                ));
            }
        }
    }
    Some((|| {
        let mut ops = Vec::with_capacity(requested.len());
        for (id, from) in requested {
            let (loc, layer, locked) = facts
                .get(id)
                .ok_or_else(|| CommandError::LayerNotFound(id.to_owned()))?;
            if *locked {
                super::spine::check_lock(root, loc, layer, id)?;
            }
            let from = values::finite(from, "layer start")?;
            if layer
                .get("from")
                .is_some_and(|n| values::same(n, &Value::Number(from)))
            {
                continue;
            }
            let mut path = loc.path();
            path.push("from".into());
            ops.push(Op::Leaf(pm_model::Patch::set(path, Value::Number(from))));
        }
        Ok(ops)
    })())
}

/// Scalar strip movement retains the normal lock and finite-number rules,
/// while leaving all channel/key payloads in the immutable document.
pub(super) fn plan_start(
    root: &pm_model::Node,
    id: &str,
    from: f64,
) -> Result<Vec<Op>, CommandError> {
    let loc = crate::model::find_layer(root, id)
        .ok_or_else(|| CommandError::LayerNotFound(id.to_owned()))?;
    let layer = crate::model::layer_at(root, &loc)
        .ok_or_else(|| CommandError::LayerNotFound(id.to_owned()))?;
    super::spine::check_lock(root, &loc, layer, id)?;
    let from = values::finite(from, "layer start")?;
    if layer
        .get("from")
        .is_some_and(|n| values::same(n, &Value::Number(from)))
    {
        return Ok(vec![]);
    }
    let mut path = loc.path();
    path.push("from".into());
    Ok(vec![Op::Leaf(pm_model::Patch::set(
        path,
        Value::Number(from),
    ))])
}

/// `setLayer(command)` with `policyCommand`'s lock rule.
fn set_layer(cx: &mut Cx<'_>, layer_id: &str, p: &LayerPatch) -> Result<(), CommandError> {
    let (loc, layer) = cx.layer(layer_id)?;
    let unlock_only = cx.origin().can_unlock()
        && p.locked == Some(false)
        && *p
            == LayerPatch {
                locked: Some(false),
                time: p.time,
                ..LayerPatch::default()
            };
    if !unlock_only {
        cx.check_lock(&loc, layer_id)?;
    }
    let comp = loc.comp_id.clone();
    let fps = cx.fps(comp.as_deref());
    let layer_type = values::text(&layer, "type").unwrap_or_default().to_owned();
    if layer_type == "audio" {
        if matches!(
            &p.parent,
            Some(ParentChange {
                parent: Some(_),
                ..
            })
        ) {
            return Err(CommandError::Invalid(
                "Audio layers do not support parenting".into(),
            ));
        }
        if p.blend.as_deref().is_some_and(|b| b != "normal") {
            return Err(CommandError::Invalid(
                "Audio layers do not support blend modes".into(),
            ));
        }
        if p.motion_blur == Some(true) {
            return Err(CommandError::Invalid(
                "Audio layers do not support motion blur".into(),
            ));
        }
    }
    let at = |k: &str| {
        let mut path = loc.path();
        path.push(k.into());
        path
    };
    if let Some(name) = &p.name {
        let trimmed = values::js_trim(name);
        if !trimmed.is_empty() {
            cx.set(at("name"), values::s(trimmed))?;
        }
    }
    if let Some(from) = p.from {
        cx.set(at("from"), n(values::finite(from, "layer start")?))?;
    }
    if let Some(d) = p.duration {
        cx.set(
            at("dur"),
            n((1.0 / fps).max(values::finite(d, "layer duration")?)),
        )?;
    }
    for (field, v) in [
        ("on", p.visible),
        ("lock", p.locked),
        ("shy", p.shy),
        ("solo", p.solo),
    ] {
        if let Some(v) = v {
            cx.set(at(field), Value::Bool(v))?;
        }
    }
    if let Some(blend) = &p.blend {
        if !BLEND_MODES.contains(&blend.as_str()) {
            return Err(CommandError::Invalid(format!(
                "Unknown blend mode: {blend}"
            )));
        }
        set_switch(cx, layer_id, "blend", values::s(blend), p.time)?;
    }
    if let Some(mb) = p.motion_blur {
        set_switch(cx, layer_id, "mblur", Value::Bool(mb), p.time)?;
    }
    if let Some(source) = &p.matte_source {
        let layers = cx.layers(comp.as_deref());
        let (_, now) = cx.layer(layer_id)?;
        if !valid_matte_source(&layers, &now, source.as_deref()) {
            return Err(CommandError::Invalid(
                "Invalid matte source or matte cycle".into(),
            ));
        }
        cx.set(
            at("matteSource"),
            source.as_deref().map(values::s).unwrap_or(Value::Null),
        )?;
        if !now.get("matteMode").is_some_and(Value::is_truthy) {
            cx.set(at("matteMode"), property(values::s("alpha")))?;
        }
    }
    if let Some(change) = &p.parent {
        set_parent(cx, layer_id, change)?;
    }
    if let Some(color) = &p.color {
        cx.set(at("color"), values::s(color))?;
    }
    if let Some(label) = &p.label_color {
        if let Some(label) = label {
            if !valid_label_color(label) {
                return Err(CommandError::Invalid("labelColor must be a label name or #rrggbb".into()));
            }
        }
        cx.set(at("labelColor"), label.as_ref().map_or(Value::Null, |s| values::s(s)))?;
    }
    if let Some(c) = p.collapsed {
        cx.set(at("collapsed"), Value::Bool(c))?;
    }
    if let Some(role) = &p.audio_role {
        if !matches!(layer_type.as_str(), "audio" | "video" | "precomp") {
            return Err(CommandError::Invalid("This layer has no sound".into()));
        }
        match role {
            Some(role) if !AUDIO_ROLES.contains(&role.as_str()) => {
                return Err(CommandError::Invalid(format!(
                    "Unknown audio role: {role} (dialogue, music or effects)"
                )));
            }
            Some(role) => cx.set(at("audioRole"), values::s(role))?,
            None => cx.set(at("audioRole"), Value::Null)?,
        }
    }
    if let Some(three_d) = p.three_d {
        if three_d && matches!(layer_type.as_str(), "audio" | "adjustment") {
            return Err(CommandError::Invalid(
                "This layer cannot be a 3D layer".into(),
            ));
        }
        if three_d {
            let mut transform = layer
                .get("p")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut initialized = false;
            for (path, default) in CHANNELS_3D.into_iter().chain(PLANAR_CHANNELS) {
                if !transform.contains_key(path) {
                    transform.insert(path, property(n(default)));
                    initialized = true;
                }
            }
            // Only the first interactive conversion of flat artwork. A disabled
            // switch on an existing 3D layer retains its authored pose.
            if cx.origin().is_human()
                && matches!(layer_type.as_str(), "text" | "shape")
                && layer.get("threeD").is_none()
                && !layer.get("followPath").is_some_and(Value::is_truthy)
                && !layer.get("parent").is_some_and(Value::is_truthy)
                && !layer.get("group").is_some_and(Value::is_truthy)
                && let Some(pose) = camera_facing_pose(cx, &loc, &transform, p.time)
            {
                for (key, value) in pose.channels() {
                    set_channel_number(&mut transform, key, value);
                }
                initialized = true;
            }
            if initialized {
                cx.replace(at("p"), Value::Object(transform))?;
            }
            // Source-space effects are available only in 2D. Keep the
            // existing effects and move their processing to the composition.
            if p.effect_space.is_none() && values::text(&layer, "effectSpace") == Some("source") {
                cx.set(at("effectSpace"), values::s("composition"))?;
            }
        }
        cx.set(at("threeD"), Value::Bool(three_d))?;
        // When enabling 3D on a group whose Z pivot is still untouched at 0,
        // center anchor.z and position.z on its 3D children's depth midpoint
        // (an exact identity transform when rotation.x/y == 0 and scale.z == 100)
        // so 3D rotation orbits cleanly around the group's children.
        if three_d && layer_type == "group" {
            let static_eq = |l: &Value, key: &str, expected: f64| -> bool {
                let Some(prop) = l.get("p").and_then(|p| p.get(key)) else {
                    return true;
                };
                if prop.get("expr").is_some_and(Value::is_truthy) {
                    return false;
                }
                if prop
                    .get("kf")
                    .and_then(Value::as_array)
                    .is_some_and(|k| !k.is_empty())
                {
                    return false;
                }
                prop.get("v")
                    .and_then(Value::as_f64)
                    .is_none_or(|v| (v - expected).abs() < 1e-6)
            };
            let untouched_z = static_eq(&layer, "anchor.z", 0.0)
                && static_eq(&layer, "position.z", 0.0)
                && static_eq(&layer, "rotation.x", 0.0)
                && static_eq(&layer, "rotation.y", 0.0)
                && static_eq(&layer, "orientation.x", 0.0)
                && static_eq(&layer, "orientation.y", 0.0)
                && static_eq(&layer, "scale.z", 100.0);
            if untouched_z {
                let has_text = super::groups::holds_text(cx, comp.as_deref(), layer_id);
                if (!has_text || cx.text.is_some())
                    && let Ok((loc_now, _)) = cx.layer(layer_id)
                {
                    let index = loc_now.index;
                    let mut measure = cx.measure(false)?;
                    let mut host = cx.group_host();
                    let z_center = cx.kernel(comp.as_deref(), |edit| {
                        edit.read(|s| {
                            let Some(g) = s.layers().get(index) else {
                                return Ok(None);
                            };
                            let b = s.group_bounds(g, 0.0, &mut *measure, &mut host)?;
                            Ok(b.and_then(|b| b.z).map(|(z0, z1)| (z0 + z1) / 2.0))
                        })
                    })?;
                    cx.check_fonts()?;
                    if let Some(cz) = z_center
                        && cz.is_finite()
                        && cz.abs() > 1e-6
                    {
                        for k in ["anchor.z", "position.z"] {
                            let mut p_path = at("p");
                            p_path.push(k.into());
                            p_path.push("v".into());
                            cx.set(p_path, Value::Number(cz))?;
                        }
                    }
                }
            }
        }
    }
    if let Some(c) = p.continuous_raster {
        if layer_type != "precomp" {
            return Err(CommandError::Invalid(
                "Only pre-comp layers can be continuously rasterized".into(),
            ));
        }
        cx.set(at("continuousRaster"), Value::Bool(c))?;
    }
    if let Some(space) = p.effect_space {
        cx.set(
            at("effectSpace"),
            values::s(match space {
                EffectSpace::Composition => "composition",
                EffectSpace::Source => "source",
            }),
        )?;
    }
    let (_, now) = cx.layer(layer_id)?;
    if values::text(&now, "effectSpace") == Some("source")
        && (values::flag(&now, "threeD")
            || matches!(
                layer_type.as_str(),
                "group" | "adjustment" | "audio" | "null"
            ))
    {
        return Err(CommandError::Invalid(
            "Source effects require a 2D content layer".into(),
        ));
    }
    if let Some(v) = p.scale_linked {
        cx.set(at("scaleLinked"), Value::Bool(v))?;
    }
    if let Some(v) = p.separate_dimensions {
        cx.set(at("separateDimensions"), Value::Bool(v))?;
    }
    Ok(())
}

/// The parent half of `setLayer`: checks, then `preserveParentPose` through
/// the engine's `pose::reparent` kernel, then `layer.parent`.
fn set_parent(cx: &mut Cx<'_>, layer_id: &str, change: &ParentChange) -> Result<(), CommandError> {
    let (loc, layer) = cx.layer(layer_id)?;
    let comp = loc.comp_id.clone();
    let layers = cx.layers(comp.as_deref());
    let parent_index = match &change.parent {
        None => None,
        Some(pid) => {
            let index = layers
                .iter()
                .position(|l| values::text(l, "id") == Some(pid.as_str()))
                .filter(|_| pid != layer_id)
                .ok_or_else(|| CommandError::Invalid("Invalid parent layer".into()))?;
            if !transformable(values::text(&layers[index], "type").unwrap_or_default()) {
                return Err(CommandError::Invalid(
                    "This layer cannot be a parent".into(),
                ));
            }
            if would_cycle(&layers, &layer, pid) {
                return Err(CommandError::Invalid(
                    "Parenting would create a cycle".into(),
                ));
            }
            Some(index)
        }
    };
    let current = values::text(&layer, "parent").filter(|p| !p.is_empty());
    if current == change.parent.as_deref() {
        return Ok(());
    }
    if let Some(pidx) = parent_index
        && is_studio_3d_layer(&layer)
        && values::text(&layers[pidx], "type") == Some("null")
    {
        let parent_layer = &layers[pidx];
        let parent_id = values::text(parent_layer, "id").unwrap_or_default();
        let (ploc, _) = cx.layer(parent_id)?;
        let mut transform = parent_layer
            .get("p")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut changed_p = false;
        for (path, default) in CHANNELS_3D.into_iter().chain(PLANAR_CHANNELS) {
            if !transform.contains_key(path) {
                transform.insert(path, property(n(default)));
                changed_p = true;
            }
        }
        // A null nobody has placed yet becomes a 3D null at the scene's
        // origin. One that has been moved or already carries layers stays in
        // pixels, where its gizmo and other children are, and the link
        // converts (`pose::link`).
        let (w, h) = comp_dimensions(cx, comp.as_deref());
        let in_scene = pm_eval::parenting::in_scene_units(cx.layer_node(&ploc)?);
        let unplaced = !in_scene && is_unplaced_null(parent_layer, &layers, w, h);
        if unplaced {
            set_channel_number(&mut transform, "position.x", 0.0);
            set_channel_number(&mut transform, "position.y", 0.0);
            set_channel_number(&mut transform, "position.z", 0.0);
            set_channel_number(&mut transform, "anchor.x", 0.0);
            set_channel_number(&mut transform, "anchor.y", 0.0);
            set_channel_number(&mut transform, "anchor.z", 0.0);
            changed_p = true;
        }
        if changed_p {
            let mut p_path = ploc.path();
            p_path.push("p".into());
            cx.replace(p_path, Value::Object(transform))?;
        }
        if !values::flag(parent_layer, "threeD") {
            let mut td_path = ploc.path();
            td_path.push("threeD".into());
            cx.set(td_path, Value::Bool(true))?;
        }
        let marked = parent_layer
            .get("d")
            .and_then(|d| d.get("studio3d"))
            .and_then(Value::as_bool)
            == Some(true);
        if marked != (in_scene || unplaced) {
            let mut d_path = ploc.path();
            d_path.push("d".into());
            d_path.push("studio3d".into());
            cx.set(d_path, Value::Bool(!marked))?;
        }
    }
    let time = values::finite(change.time, "time")?;
    let index = loc.index;
    cx.kernel(comp.as_deref(), |edit| {
        pm_edit::pose::link(edit, index, parent_index, time)
    })?;
    let mut path = loc.path();
    path.push("parent".into());
    cx.set(
        path,
        change
            .parent
            .as_deref()
            .map(values::s)
            .unwrap_or(Value::Null),
    )
}

fn comp_dimensions(cx: &Cx<'_>, comp: Option<&str>) -> (f64, f64) {
    let Ok(node) = cx.comp_node(comp) else {
        return (1920.0, 1080.0);
    };
    let w = node
        .get("w")
        .and_then(|v| v.to_value().as_f64())
        .unwrap_or(1920.0);
    let h = node
        .get("h")
        .and_then(|v| v.to_value().as_f64())
        .unwrap_or(1080.0);
    (w, h)
}

fn is_studio_3d_layer(layer: &Value) -> bool {
    layer
        .get("d")
        .and_then(|d| d.get("definition"))
        .and_then(Value::as_str)
        .is_some_and(|def| def.starts_with("powermove.3d."))
}

/// Lift the existing 2D artwork onto a plane through the shot's aim point.
/// The camera basis cancels its rotation, and the span at that depth keeps
/// every pixel in place. This is a one-time pose, never a camera constraint.
fn camera_facing_pose(
    cx: &Cx<'_>,
    loc: &crate::model::LayerLoc,
    transform: &Map,
    time: f64,
) -> Option<pm_eval::space3d::Pose3d> {
    use pm_eval::space3d::{inverse3d, multiply, pixel_to_scene, translation};
    for (key, default) in CHANNELS_3D.into_iter().chain(PLANAR_CHANNELS) {
        if key == "opacity" {
            continue;
        }
        let channel = transform.get(key)?;
        if channel.get("expr").is_some_and(Value::is_truthy)
            || channel
                .get("kf")
                .and_then(Value::as_array)
                .is_some_and(|keys| !keys.is_empty())
            || (CHANNELS_3D.iter().any(|(k, _)| *k == key)
                && channel.get("v")?.as_f64()? != default)
        {
            return None;
        }
    }
    let id = loc.comp_id.as_deref();
    let comp = pm_eval::Comp::at_node(cx.root(), cx.comp_node(id).ok()?, id.unwrap_or(""), 0);
    let layer = comp.layers().get(loc.index)?;
    let mut eval = super::scene3d::scene_evaluator();
    let mut scope = pm_eval::Scope::open(&mut eval, &comp);
    let camera = scope.active_camera_3d(time).ok()??;
    let (width, height) = comp_dimensions(cx, id);
    let [forward, right, up] = camera.basis();
    let [x, y, z] = camera.target;
    let span = if camera.ortho {
        camera.ortho_height
    } else {
        let [a, b, c] = camera.position;
        let distance = (x - a).hypot(y - b).hypot(z - c);
        2. * distance * (camera.fov.to_radians() / 2.).tan()
    };
    let unit = span / (height * camera.zoom);
    if !unit.is_finite() || unit <= 0. {
        return None;
    }
    let mut facing = translation(x, y, z);
    for (column, axis) in [right, up.map(|v| -v), forward].iter().enumerate() {
        for i in 0..3 {
            facing[4 * column + i] = axis[i] * unit;
        }
    }
    let centered = multiply(&facing, &translation(-width / 2., -height / 2., 0.));
    let to_pixels = inverse3d(&pixel_to_scene(width, height))?;
    let local = scope.local3d(layer, time).ok()?;
    let world = multiply(&multiply(&to_pixels, &centered), &local);
    let pose = scope.pose_values3d(layer, &world, time, None).ok()?;
    pose.channels()
        .iter()
        .all(|(_, v)| v.is_finite())
        .then_some(pose)
}

fn set_channel_number(transform: &mut Map, key: &str, value: f64) {
    if let Some(ch) = transform.get_mut(key).and_then(Value::as_object_mut) {
        ch.insert("v", n(value));
    } else {
        transform.insert(key, property(n(value)));
    }
}

/// True when a null still sits where it was made, at the middle of the frame
/// (`(w/2, h/2, 0)` with anchor `(50, 50, 0)`) or at the scene's origin (all
/// zero), has no keyframes or expressions on position/anchor, and has no
/// parent or children yet.
fn is_unplaced_null(layer: &Value, layers: &[Value], w: f64, h: f64) -> bool {
    let id = values::text(layer, "id").unwrap_or_default();
    if values::text(layer, "parent").is_some_and(|p| !p.is_empty()) {
        return false;
    }
    if layers
        .iter()
        .any(|other| values::text(other, "parent") == Some(id))
    {
        return false;
    }
    let Some(p) = layer.get("p") else {
        return false;
    };
    let check = |key: &str, expected: f64| -> bool {
        let Some(ch) = p.get(key) else {
            return expected == 0.0;
        };
        let val = ch.get("v").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let has_kf = ch
            .get("kf")
            .and_then(Value::as_array)
            .is_some_and(|kf| !kf.is_empty());
        let has_expr = ch
            .get("expr")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        !has_kf && !has_expr && (val - expected).abs() < 1e-6
    };
    let at = |x: f64, y: f64, anchor: f64| {
        check("position.x", x)
            && check("position.y", y)
            && check("position.z", 0.0)
            && check("anchor.x", anchor)
            && check("anchor.y", anchor)
            && check("anchor.z", 0.0)
    };
    at(w / 2.0, h / 2.0, 50.0) || at(0.0, 0.0, 0.0)
}

/// `addLayer(command)`.
fn add_layer(cx: &mut Cx<'_>, c: &AddLayer) -> Result<(), CommandError> {
    let mut layer = build_layer(cx, c)?;
    let layers = cx.layer_stack(c.comp.as_deref());
    if let Some(pid) = &c.parent {
        let parent = layers
            .iter()
            .find(|l| values::text(l, "id") == Some(pid.as_str()));
        let ok = parent.is_some_and(|p| {
            transformable(values::text(p, "type").unwrap_or_default())
                && !would_cycle(&layers, &layer, pid)
        });
        if !ok || pid == &c.id {
            return Err(CommandError::Invalid("Invalid parent layer".into()));
        }
        let parent = cx.find(pid)?;
        let space = pm_eval::parenting::ParentSpace::between(
            cx.comp_node(c.comp.as_deref())?
                .get("layers")
                .and_then(|l| pm_eval::node::array(Some(l)))
                .unwrap_or_default(),
            &pm_model::Node::from_value(layer.clone(), 0),
            cx.layer_node(&parent)?,
        );
        let m = values::obj(&mut layer);
        m.insert("parent", values::s(pid));
        if let Some(space) = space {
            m.insert(pm_eval::parenting::ParentSpace::KEY, values::s(space.name()));
        }
    }
    if let Some(track) = c.track {
        values::obj(&mut layer).insert("track", Value::Number(f64::from(track)));
    }
    let index = c.index.unwrap_or(0).min(layers.len());
    let default_text_mid_y = (c.layer_type == "text" && !c.properties.contains_key("anchor.y"))
        .then(|| {
            layer
                .get("d")
                .and_then(|d| d.get("size"))
                .and_then(|s| s.as_f64().or_else(|| s.get("v").and_then(Value::as_f64)))
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(128.0)
                / 2.0
        });
    cx.insert_layer(c.comp.as_deref(), index, layer)?;
    if let Some(fallback_mid_y) = default_text_mid_y {
        let loc = cx.find(&c.id)?;
        let idx = loc.index;
        let measured = if cx.text.is_some() {
            let mut measure = cx.measure(true)?;
            let mid = cx.kernel(loc.comp_id.as_deref(), |edit| {
                edit.read(|s| {
                    let l = &s.layers()[idx];
                    Ok(s
                        .bounds(l, c.time, &mut *measure, &mut pm_eval::bounds::NoHost)?
                        .map(|b| (b.y0 + b.y1) / 2.0))
                })
            })?;
            mid.filter(|v| v.is_finite())
        } else {
            None
        };
        let mid_y = measured.unwrap_or(fallback_mid_y);
        let mut path = loc.path();
        path.push("p".into());
        path.push("anchor.y".into());
        path.push("v".into());
        cx.set(path, Value::Number(mid_y))?;
    }
    Ok(())
}

/// The block's records at the top of the open composition, as one write.
fn insert_block(cx: &mut Cx<'_>, block: &[BlockLayer]) -> Result<(), CommandError> {
    let mut built: Vec<Value> = Vec::with_capacity(block.len());
    let mut groups: HashSet<&str> = HashSet::new();
    let mut ids: HashSet<&str> = HashSet::new();
    for record in block {
        let c = &record.add;
        if c.comp.is_some() || c.parent.is_some() || c.index.is_some() {
            return Err(CommandError::Invalid(
                "Block layers go to the top of the open composition, without parents".into(),
            ));
        }
        if !ids.insert(c.id.as_str()) {
            return Err(CommandError::Invalid(format!(
                "Layer id already exists: {}",
                c.id
            )));
        }
        let mut layer = build_layer(cx, c)?;
        let m = values::obj(&mut layer);
        match &record.group {
            Some(group) if !groups.contains(group.as_str()) => {
                return Err(CommandError::Invalid(format!(
                    "Unknown group layer: {group}"
                )));
            }
            Some(group) => m.insert("group", values::s(group)),
            None => m.insert("group", Value::Null),
        };
        m.insert("lock", Value::Bool(record.locked));
        if c.layer_type == "group" {
            groups.insert(c.id.as_str());
        }
        built.push(layer);
    }
    let comp = cx.comp_id(None);
    let mut layers = cx.layers(comp.as_deref());
    layers.splice(0..0, built);
    write_layers(cx, comp.as_deref(), normalize_group_stack(layers))
}

/// `PM.mkLayer` with an add command's options, not yet in a composition.
fn build_layer(cx: &mut Cx<'_>, c: &AddLayer) -> Result<Value, CommandError> {
    if !LAYER_TYPES.contains(&c.layer_type.as_str()) {
        return Err(CommandError::Invalid(format!(
            "Unknown layer type: {}",
            c.layer_type
        )));
    }
    safe_patch(&c.content, "content")?;
    safe_patch(&c.properties, "properties")?;
    if c.layer_type == "audio"
        && (c.parent.is_some()
            || c.blend.as_deref().is_some_and(|b| b != "normal")
            || c.motion_blur == Some(true))
    {
        return Err(CommandError::Invalid(
            "Audio layers do not support parenting, blend modes, or motion blur".into(),
        ));
    }
    if cx.all_layers().into_iter().any(|loc| {
        cx.layer_node(&loc)
            .ok()
            .and_then(|l| l.get("id"))
            .and_then(crate::model::str_of)
            == Some(c.id.as_str())
    }) {
        return Err(CommandError::Invalid(format!(
            "Layer id already exists: {}",
            c.id
        )));
    }
    let comp_node = cx.comp_node(c.comp.as_deref())?;
    let dim = |k: &str, d: f64| {
        comp_node
            .get(k)
            .and_then(crate::model::number_of)
            .unwrap_or(d)
    };
    let dims = (dim("w", 1920.0), dim("h", 1080.0), dim("dur", 5.0));
    let fps = cx.fps(c.comp.as_deref());
    let comp_dur = cx.duration(c.comp.as_deref());
    let mut layer = make_layer(
        &c.layer_type,
        &c.id,
        c.name.as_deref(),
        dims,
        &c.content,
        &c.properties,
    )?;
    if c.layer_type == "audio" {
        content_audio(&mut layer)?;
    }
    if c.layer_type == "extension" && !super::scene3d::is_known_layer(&layer) {
        let id = c
            .content
            .get("definition")
            .and_then(Value::as_str)
            .unwrap_or("");
        let definition = cx
            .state
            .and_then(|state| state.provider("layerTypes", id))
            .map(|r| &r.definition)
            .ok_or_else(|| {
                CommandError::Invalid(format!(
                    "Unknown extension layer definition: {}",
                    if id.is_empty() { "(missing)" } else { id }
                ))
            })?;
        let d = super::content::extension_initial(id, &c.content, definition, dims)?;
        let m = values::obj(&mut layer);
        m.insert("d", d);
        if c.name.as_ref().is_none_or(|s| s.is_empty())
            && let Some(label) = definition.get("label").filter(|v| v.is_truthy())
        {
            m.insert("name", label.clone());
        }
        if c.color.as_ref().is_none_or(|s| s.is_empty())
            && let Some(color) = definition.get("color").filter(|v| v.is_truthy())
        {
            m.insert("color", color.clone());
        }
    }
    let from = match c.from {
        Some(f) => values::finite(f, "layer start")?,
        None => values::snap(values::finite(c.time, "time")?, fps),
    };
    let dur = match c.duration {
        Some(d) => (1.0 / fps).max(values::finite(d, "layer duration")?),
        None => 0.1f64.max(comp_dur - from),
    };
    {
        let m = values::obj(&mut layer);
        m.insert("from", n(from));
        m.insert("dur", n(dur));
        if let Some(color) = &c.color {
            m.insert("color", values::s(color));
        }
        if let Some(b) = &c.blend {
            if !BLEND_MODES.contains(&b.as_str()) {
                return Err(CommandError::Invalid(format!("Unknown blend mode: {b}")));
            }
            m.insert("blend", values::s(b));
        }
        if let Some(v) = c.motion_blur {
            m.insert("mblur", Value::Bool(v));
        }
        if let Some(v) = c.visible {
            m.insert("on", Value::Bool(v));
        }
        if let Some(v) = c.shy {
            m.insert("shy", Value::Bool(v));
        }
        if let Some(v) = c.collapsed {
            m.insert("collapsed", Value::Bool(v));
        }
    }
    Ok(layer)
}

/// `setAudioContent(layer, patch)` for a new audio layer.
fn content_audio(layer: &mut Value) -> Result<(), CommandError> {
    let d = layer.get("d").cloned().unwrap_or_default();
    for (k, _) in d
        .as_object()
        .map(|m| m.iter().collect::<Vec<_>>())
        .unwrap_or_default()
    {
        let k = k.to_string_lossy();
        if !["asset", "trim", "gain", "fadeIn", "fadeOut"].contains(&k.as_str()) {
            return Err(CommandError::Invalid(format!(
                "Audio content field “{k}” is not editable"
            )));
        }
    }
    let number = |k: &str, fallback: f64, min: f64, max: f64| -> Result<Value, CommandError> {
        match d.get(k) {
            Some(v) if values::is_property(v) => Ok(v.clone()),
            Some(Value::Null) | None => Ok(n(values::clamp(fallback, min, max))),
            Some(v) => Ok(n(values::clamp(
                values::finite(super::track::js_number(v), k)?,
                min,
                max,
            ))),
        }
    };
    let asset = match d.get("asset") {
        Some(Value::String(s)) if !s.as_bytes().is_empty() => Value::String(s.clone()),
        Some(Value::Null) | None => Value::Null,
        _ => {
            return Err(CommandError::Invalid(
                "Audio source must be a media asset ID or null".into(),
            ));
        }
    };
    let nd = obj(&[
        ("asset", asset),
        ("trim", number("trim", 0.0, 0.0, f64::INFINITY)?),
        ("gain", number("gain", 1.0, 0.0, 4.0)?),
        ("fadeIn", number("fadeIn", 0.0, 0.0, f64::INFINITY)?),
        ("fadeOut", number("fadeOut", 0.0, 0.0, f64::INFINITY)?),
    ]);
    let m = values::obj(layer);
    m.insert("d", nd);
    m.insert("p", Value::Object(Map::new()));
    m.insert("fx", Value::Array(Vec::new()));
    m.insert("masks", Value::Array(Vec::new()));
    m.insert("parent", Value::Null);
    m.insert("blend", values::s("normal"));
    m.insert("mblur", Value::Bool(false));
    Ok(())
}

/// Resolve IDs per composition, expand groups once, then skip locked items.
/// Unlike Electron's group-wide rejection, editable targets still delete.
fn delete_layers(cx: &mut Cx<'_>, layer_ids: &[String], time: f64) -> Result<(), CommandError> {
    let time = values::finite(time, "time")?;
    let mut by_comp: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for id in layer_ids {
        let Ok(loc) = cx.find(id) else { continue };
        match by_comp.iter_mut().find(|(c, _)| *c == loc.comp_id) {
            Some((_, list)) => list.push(id.clone()),
            None => by_comp.push((loc.comp_id, vec![id.clone()])),
        }
    }
    if by_comp.is_empty() {
        return Err(CommandError::Invalid("No layers to delete".into()));
    }
    for (comp, ids) in by_comp {
        let layers = cx.layer_stack(comp.as_deref());
        let tree = cx.hierarchy(comp.as_deref());
        let base: HashSet<&str> = ids.iter().map(String::as_str).collect();
        // Normalize overlapping selections first. A protected selected group
        // protects its entire subtree, including separately selected children.
        let roots = (0..layers.len()).filter_map(|l| {
            tree.id(l)
                .filter(|id| base.contains(id) && !tree.inside(l, &base))
        });
        let mut gone = HashSet::new();
        for id in roots {
            let subtree = tree.expand_groups(&HashSet::from([id]));
            let protected = subtree
                .iter()
                .any(|id| tree.index_of(id).is_some_and(|l| tree.locked(l)));
            if !protected {
                gone.extend(subtree);
            }
        }
        if gone.is_empty() {
            continue;
        }
        // Survivors parented to a deleted layer are unparented first with their
        // world pose preserved at `time` (their indexes still hold), then each
        // deleted layer goes by id.
        let path = cx.layers_path(comp.as_deref());
        for (index, l) in layers.iter().enumerate() {
            let id = values::text(l, "id");
            if !id.is_some_and(|i| gone.contains(i))
                && values::text(l, "parent").is_some_and(|p| gone.contains(p))
            {
                let has_pose = transformable(values::text(l, "type").unwrap_or_default())
                    && cx
                        .layer_node(&crate::model::LayerLoc {
                            comp_id: comp.clone(),
                            index,
                        })
                        .ok()
                        .and_then(|node| node.get("p"))
                        .is_some_and(|p| {
                            ["position.x", "position.y", "scale.x", "scale.y", "rotation"]
                                .iter()
                                .all(|k| p.get(k).is_some())
                        });
                if has_pose {
                    cx.kernel(comp.as_deref(), |edit| {
                        pm_edit::pose::link(edit, index, None, time)
                    })?;
                }
                let mut at = path.clone();
                at.extend([PathPart::Index(index as f64), "parent".into()]);
                cx.set(at, Value::Null)?;
            }
        }
        for l in &layers {
            if let Some(id) = values::text(l, "id").filter(|i| gone.contains(*i)) {
                cx.write(Op::Delete {
                    path: path.clone(),
                    id: id.into(),
                })?;
            }
        }
        super::groups::prune_controls(cx, comp.as_deref())?;
    }
    Ok(())
}

/// `PM.cloneLayer(L)`: a deep copy with fresh key ids and a numbered name.
pub(crate) fn clone_layer(layer: &Value, id: &str, siblings: &[Value]) -> Value {
    let name = values::text(layer, "name").unwrap_or_default();
    let base = strip_number(name);
    let count = siblings
        .iter()
        .filter(|l| {
            values::text(l, "name")
                .unwrap_or_default()
                .starts_with(base)
        })
        .count();
    clone_layer_numbered(layer, id, count + 1)
}

/// Same as [`clone_layer`], using pre-collected sibling names so callers in
/// loops (like splitting a large group) never clone `layers`.
pub(crate) fn clone_layer_with_names(layer: &Value, id: &str, sibling_names: &[String]) -> Value {
    let name = values::text(layer, "name").unwrap_or_default();
    let base = strip_number(name);
    let count = sibling_names
        .iter()
        .filter(|n| n.starts_with(base))
        .count();
    clone_layer_numbered(layer, id, count + 1)
}

fn clone_layer_numbered(layer: &Value, id: &str, number: usize) -> Value {
    let mut c = layer.clone();
    let name = values::text(layer, "name").unwrap_or_default();
    let renamed = format!("{} {}", strip_number(name), number);
    let m = values::obj(&mut c);
    m.insert("id", values::s(id));
    m.insert("name", values::s(&renamed));
    // A copy is no piece of what its original was cut from.
    m.remove("cutFrom");
    renew_keys(&mut c);
    c
}

/// `name.replace(/ (\d+)$/, '')` (`all_digits`) or `/ \d+$/`: the same here.
pub(crate) fn strip_number(name: &str) -> &str {
    let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.len() < name.len() && trimmed.ends_with(' ') {
        &trimmed[..trimmed.len() - 1]
    } else {
        name
    }
}

/// Every key of every channel gets a fresh id (`renew` in `PM.cloneLayer`).
pub(crate) fn renew_keys(layer: &mut Value) {
    for (_, path) in channels::keyed(layer) {
        if let Some(prop) = channels::get_mut(layer, &path)
            && let Some(keys) = prop
                .as_object_mut()
                .and_then(|m| m.get_mut("kf"))
                .and_then(Value::as_array_mut)
        {
            for k in keys {
                values::obj(k).insert("i", values::s(&new_id("k")));
            }
        }
    }
}

fn duplicate(
    cx: &mut Cx<'_>,
    layer_ids: &[String],
    new_ids: &[String],
) -> Result<(), CommandError> {
    if layer_ids.len() != new_ids.len() {
        return Err(CommandError::Invalid(
            "new_ids must pair with layer_ids".into(),
        ));
    }
    let Some(first) = layer_ids.first() else {
        return Ok(());
    };
    let comp = cx.find(first)?.comp_id;
    let layers = cx.layer_nodes(comp.as_deref());
    let tree = cx.hierarchy(comp.as_deref());
    let mut explicit = std::collections::HashMap::with_capacity(layer_ids.len());
    let mut requested = HashSet::with_capacity(layer_ids.len());
    let mut used: HashSet<String> = (0..layers.len())
        .filter_map(|l| tree.id(l).map(str::to_owned))
        .collect();
    for (id, nid) in layer_ids.iter().zip(new_ids) {
        let l = tree
            .index_of(id)
            .ok_or_else(|| CommandError::LayerNotFound(id.clone()))?;
        super::spine::check_layer_lock(&layers[l], id, tree.locked(l))?;
        explicit.insert(id.as_str(), nid.as_str());
        requested.insert(id.as_str());
        used.insert(nid.clone());
    }
    // Expanding groups brings every descendant along in stack order, so
    // duplicating a group copies its entire subtree with remapped links.
    let expanded = tree.expand_groups(&requested);
    let mut selected = Vec::with_capacity(expanded.len());
    let mut ids = Vec::with_capacity(expanded.len());
    for id in &expanded {
        let Some(l) = tree.index_of(id) else {
            continue;
        };
        let next_id = if let Some(&nid) = explicit.get(id.as_str()) {
            nid.to_owned()
        } else {
            loop {
                let candidate = new_id("L");
                if used.insert(candidate.clone()) {
                    break candidate;
                }
            }
        };
        selected.push(layers[l].to_value());
        ids.push(next_id);
    }
    // The topmost layer with one of the copied ids.
    let index = expanded.iter().filter_map(|id| tree.index_of(id)).min();
    paste(cx, comp.as_deref(), &selected, &ids, index, None, false)
}

/// `pasteLayers(PM, clipboard, { atPlayhead })`.
fn paste(
    cx: &mut Cx<'_>,
    comp: Option<&str>,
    clipboard: &[Value],
    new_ids: &[String],
    index: Option<usize>,
    time: Option<f64>,
    foreign: bool,
) -> Result<(), CommandError> {
    if clipboard.is_empty() {
        return Ok(());
    }
    if clipboard.len() != new_ids.len() {
        return Err(CommandError::Invalid(
            "new_ids must pair with layers".into(),
        ));
    }
    let comp = cx.comp_id(comp);
    let layers = cx.layers(comp.as_deref());
    let current: HashSet<String> = layers
        .iter()
        .filter_map(|l| values::text(l, "id").map(str::to_owned))
        .collect();
    for id in new_ids {
        if current.contains(id) || cx.find(id).is_ok() {
            return Err(CommandError::Invalid(format!(
                "Layer id already exists: {id}"
            )));
        }
    }
    let contents: Vec<&Value> = clipboard
        .iter()
        .filter(|l| values::text(l, "type") != Some("group"))
        .collect();
    let pool: Vec<&Value> = if contents.is_empty() {
        clipboard.iter().collect()
    } else {
        contents
    };
    let start = pool
        .iter()
        .map(|l| values::num(l, "from").unwrap_or(0.0))
        .fold(f64::INFINITY, f64::min);
    let offset = match time {
        Some(t) => values::finite(t, "time")? - start,
        None => 0.0,
    };
    let id_map: Vec<(String, String)> = clipboard
        .iter()
        .zip(new_ids)
        .map(|(s, n)| {
            (
                values::text(s, "id").unwrap_or_default().to_owned(),
                n.clone(),
            )
        })
        .collect();
    let mapped = |id: Option<&str>| -> Option<String> {
        let id = id?;
        id_map.iter().find(|(s, _)| s == id).map(|(_, n)| n.clone())
    };
    // Same document: a binding outside the pasted set stays when its layer
    // is in the target composition. From another document it names
    // unrelated content and is cleared.
    let kept = |id: &str| !foreign && current.contains(id);
    let mut pasted = Vec::with_capacity(clipboard.len());
    for (source, id) in clipboard.iter().zip(new_ids) {
        let mut clone = clone_layer(source, id, &layers);
        super::groups::remap_controls(&mut clone, |target| mapped(Some(target)));
        let from = values::num(source, "from").unwrap_or(0.0) + offset;
        let parent = values::text(source, "parent").filter(|p| !p.is_empty());
        let group = values::text(source, "group").filter(|g| !g.is_empty());
        let parent = mapped(parent).or_else(|| parent.filter(|p| kept(p)).map(str::to_owned));
        let group = mapped(group).or_else(|| group.filter(|g| kept(g)).map(str::to_owned));
        let matte = values::text(source, "matteSource")
            .and_then(|id| mapped(Some(id)).or_else(|| kept(id).then(|| id.to_owned())));
        let m = values::obj(&mut clone);
        m.insert("from", n(from));
        m.insert(
            "parent",
            parent.as_deref().map(values::s).unwrap_or(Value::Null),
        );
        m.insert(
            "group",
            group.as_deref().map(values::s).unwrap_or(Value::Null),
        );
        if let Some(matte) = matte {
            m.insert("matteSource", values::s(&matte));
        } else {
            m.remove("matteSource");
        }
        // `remapLayerInputs(clone, idMap)`.
        if let Some(fx) = m.get_mut("fx").and_then(Value::as_array_mut) {
            for e in fx {
                if let Some(inputs) = e
                    .as_object_mut()
                    .and_then(|e| e.get_mut("inputs"))
                    .and_then(Value::as_object_mut)
                {
                    for (_, r) in inputs.iter_mut() {
                        let Some(source) = values::text(r, "layerId").map(str::to_owned) else {
                            continue;
                        };
                        match mapped(Some(&source)) {
                            Some(target) => {
                                values::obj(r).insert("layerId", values::s(&target));
                            }
                            None if foreign => {
                                values::obj(r).insert("layerId", Value::Null);
                            }
                            None => {}
                        }
                    }
                }
            }
        }
        pasted.push(clone);
    }
    let at = index.unwrap_or(0).min(layers.len());
    let mut next = layers;
    next.splice(at..at, pasted);
    let next = normalize_group_stack(next);
    write_layers(cx, comp.as_deref(), next)
}

/// `reorderLayer(command)`.
fn reorder(cx: &mut Cx<'_>, layer_id: &str, index: usize, time: f64) -> Result<(), CommandError> {
    let loc = cx.find(layer_id)?;
    cx.check_lock(&loc, layer_id)?;
    let comp = loc.comp_id.clone();
    // Stacking reads ids, types, groups and locks only.
    let layers = cx.layer_stack(comp.as_deref());
    if layers.is_empty() {
        return Ok(());
    }
    let from = loc.index;
    let to = index.min(layers.len() - 1);
    if from == to {
        return Ok(());
    }
    let tree = cx.hierarchy(comp.as_deref());
    let ids: HashSet<&str> = [layer_id].into_iter().collect();
    let block_ids: HashSet<String> = tree.expand_groups(&ids).into_iter().collect();
    let target = &layers[to];
    let target_id = values::text(target, "id").unwrap_or_default().to_owned();
    if block_ids.contains(&target_id) {
        return Ok(());
    }
    if tree.locked(to) {
        return Err(CommandError::Invalid(
            "Unlock the destination before moving layers".into(),
        ));
    }
    let destination = if values::text(target, "type") == Some("group") {
        Some(target_id.clone())
    } else {
        values::text(target, "group")
            .filter(|g| !g.is_empty())
            .map(str::to_owned)
    };
    let layer = &layers[from];
    let current_group = values::text(layer, "group")
        .filter(|g| !g.is_empty())
        .map(str::to_owned);
    if current_group != destination {
        let target_index = destination.as_ref().and_then(|g| {
            layers
                .iter()
                .position(|l| values::text(l, "id") == Some(g.as_str()))
        });
        move_into_group(
            cx,
            comp.as_deref(),
            &[from],
            target_index,
            destination.as_deref(),
            time,
        )?;
    }
    let layers = cx.layer_stack(comp.as_deref());
    let block: Vec<Value> = layers
        .iter()
        .filter(|l| values::text(l, "id").is_some_and(|i| block_ids.contains(i)))
        .cloned()
        .collect();
    let mut remaining: Vec<Value> = layers
        .iter()
        .filter(|l| !values::text(l, "id").is_some_and(|i| block_ids.contains(i)))
        .cloned()
        .collect();
    let pos = remaining
        .iter()
        .position(|l| values::text(l, "id") == Some(target_id.as_str()))
        .map(|p| p + usize::from(to > from))
        .unwrap_or(0);
    remaining.splice(pos..pos, block);
    let next = normalize_group_stack(remaining);
    write_order(cx, comp.as_deref(), &next)
}

/// Sets `group` on layers (by index) keeping their world poses
/// (`PM.moveToGroup` without its checks), through `groups::move_to_group`.
pub(crate) fn move_into_group(
    cx: &mut Cx<'_>,
    comp: Option<&str>,
    roots: &[usize],
    target: Option<usize>,
    _group_id: Option<&str>,
    time: f64,
) -> Result<(), CommandError> {
    let roots = roots.to_vec();
    cx.kernel(comp, |edit| {
        pm_edit::groups::move_to_group(edit, &roots, target, time)
    })?;
    super::groups::prune_controls(cx, comp)
}

/// `orderLayers(PM, mode)`.
fn restack(cx: &mut Cx<'_>, layer_ids: &[String], to: Restack) -> Result<(), CommandError> {
    let Some(first) = layer_ids.first() else {
        return Ok(());
    };
    let comp = cx.find(first)?.comp_id;
    let mut layers = cx.layers(comp.as_deref());
    let selected: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let movable: HashSet<String> = layers
        .iter()
        .filter(|l| {
            values::text(l, "id").is_some_and(|i| selected.contains(i)) && !values::flag(l, "lock")
        })
        .filter_map(|l| values::text(l, "id").map(str::to_owned))
        .collect();
    if movable.is_empty() {
        return Ok(());
    }
    let step = |layers: &mut Vec<Value>, forward: bool| -> bool {
        let mut changed = false;
        let id = |l: &Value| values::text(l, "id").unwrap_or_default().to_owned();
        if forward {
            for i in 1..layers.len() {
                if !movable.contains(&id(&layers[i])) {
                    continue;
                }
                let prev = &layers[i - 1];
                if selected.contains(id(prev).as_str()) || values::flag(prev, "lock") {
                    continue;
                }
                layers.swap(i - 1, i);
                changed = true;
            }
        } else {
            for i in (0..layers.len().saturating_sub(1)).rev() {
                if !movable.contains(&id(&layers[i])) {
                    continue;
                }
                let next = &layers[i + 1];
                if selected.contains(id(next).as_str()) || values::flag(next, "lock") {
                    continue;
                }
                layers.swap(i, i + 1);
                changed = true;
            }
        }
        changed
    };
    match to {
        Restack::Forward => {
            step(&mut layers, true);
        }
        Restack::Backward => {
            step(&mut layers, false);
        }
        Restack::Front => while step(&mut layers, true) {},
        Restack::Back => while step(&mut layers, false) {},
    }
    write_layers(cx, comp.as_deref(), layers)
}

/// The eight named labels or a literal six-digit sRGB colour.
pub fn valid_label_color(s: &str) -> bool {
    matches!(s, "blue" | "violet" | "orange" | "red" | "yellow" | "green" | "teal" | "gray")
        || s.strip_prefix('#').is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn patch_label(p: &LayerPatch) -> &'static str {
    let fields = [
        p.name.is_some(),
        p.from.is_some(),
        p.duration.is_some(),
        p.visible.is_some(),
        p.locked.is_some(),
        p.shy.is_some(),
        p.solo.is_some(),
        p.blend.is_some(),
        p.motion_blur.is_some(),
        p.parent.is_some(),
        p.matte_source.is_some(),
        p.color.is_some(),
        p.label_color.is_some(),
        p.collapsed.is_some(),
        p.audio_role.is_some(),
        p.three_d.is_some(),
        p.scale_linked.is_some(),
        p.separate_dimensions.is_some(),
        p.continuous_raster.is_some(),
        p.effect_space.is_some(),
    ];
    if fields.iter().filter(|f| **f).count() != 1 {
        return "Edit Layer";
    }
    match p {
        LayerPatch { name: Some(_), .. } => "Rename Layer",
        LayerPatch { from: Some(_), .. } => "Move Layer",
        LayerPatch {
            duration: Some(_), ..
        } => "Change Duration",
        LayerPatch {
            visible: Some(true),
            ..
        } => "Show Layer",
        LayerPatch {
            visible: Some(false),
            ..
        } => "Hide Layer",
        LayerPatch {
            locked: Some(true), ..
        } => "Lock Layer",
        LayerPatch {
            locked: Some(false),
            ..
        } => "Unlock Layer",
        LayerPatch { shy: Some(_), .. } => "Toggle Shy",
        LayerPatch { solo: Some(_), .. } => "Toggle Solo",
        LayerPatch { blend: Some(_), .. } => "Change Blend Mode",
        LayerPatch {
            motion_blur: Some(_),
            ..
        } => "Toggle Motion Blur",
        LayerPatch {
            parent: Some(_), ..
        } => "Set Parent",
        LayerPatch {
            matte_source: Some(_),
            ..
        } => "Set Track Matte",
        LayerPatch { color: Some(_), .. } => "Change Label Color",
        LayerPatch { label_color: Some(_), .. } => "Change Label Color",
        LayerPatch {
            collapsed: Some(_), ..
        } => "Toggle Layer",
        LayerPatch {
            audio_role: Some(_),
            ..
        } => "Set Audio Role",
        LayerPatch {
            three_d: Some(_), ..
        } => "Toggle 3D Layer",
        LayerPatch {
            scale_linked: Some(_),
            ..
        } => "Toggle Scale Link",
        LayerPatch {
            separate_dimensions: Some(_),
            ..
        } => "Separate Dimensions",
        LayerPatch {
            continuous_raster: Some(_),
            ..
        } => "Toggle Continuous Rasterization",
        _ => "Change Effect Space",
    }
}
