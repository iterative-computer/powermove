//! Effects and transitions.
//!
//! Ports `addEffect`, `removeEffect`, `setEffect` and `setTransition` of
//! `legacy/core/editing.ts`, `PM.mkEffect` (`legacy/gl/shaders.ts`),
//! `PM.mkTransition` (`legacy/gl/transitions.ts`), the effect stack of the
//! inspector (`extensions/inspector/EffectsSection.svelte`: toggle, reset,
//! remove, reorder, Option+↑/↓) and the effect clipboard
//! (`extensions/inspector/effect-clipboard.ts`).
//!
//! The core holds no effect registry: callers pass the definition (from the
//! effect registry) so `add_effect` can build the instance exactly
//! as `PM.mkEffect` did.

use pm_model::{Map, Value};

use super::{Cx, keyframes, layers, new_id, properties, track, values};
use crate::error::CommandError;
use crate::model::LayerLoc;

/// One parameter of an effect or transition definition.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDefinition {
    /// The key (`k`).
    pub key: String,
    /// `number`, `color`, `toggle`, `select`, `point`, `layer`, `texture`, ...
    pub kind: String,
    /// The default (`def`, already resolved for the layer when it has a
    /// `defaultFrom`).
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// A layer/texture reference input (stored in `inputs`, not `p`).
    pub reference: bool,
}

/// What `PM.mkEffect` needs from the registry.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectDefinition {
    /// `type` (`blur`, `glow`, ...).
    pub effect_type: String,
    pub version: u32,
    pub label: String,
    pub params: Vec<ParamDefinition>,
    /// Supports source-owner processing (`sourceProcessing`).
    pub source_processing: bool,
    /// Reads the backdrop (refuses source processing).
    pub backdrop: bool,
}

/// What `PM.mkTransition` needs.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionDefinition {
    pub transition_type: String,
    pub params: Vec<ParamDefinition>,
}

/// `add_effect`.
#[derive(Clone, Debug, PartialEq)]
pub struct AddEffect {
    pub layer_id: String,
    /// The instance id (make one with [`super::new_id`]`("f")`).
    pub effect_id: String,
    pub definition: EffectDefinition,
    /// Parameter values by key: a plain value sets `v`; a whole channel
    /// `{ v, kf, expr }` (effect paste) keeps its animation with fresh key
    /// ids. Unknown keys are ignored, as before.
    pub parameters: Map,
    /// Layer inputs by key (`validateEffectInputs`).
    pub inputs: Option<Value>,
    /// Expanded in the inspector (default true).
    pub open: bool,
    /// `on` (default true).
    pub enabled: bool,
    /// An animated `on` channel (effect paste).
    pub enabled_animation: Option<Value>,
    /// Stack position (default: the end).
    pub index: Option<usize>,
}

/// The editable fields of `set_effect`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectPatch {
    /// `on` (keys `<id>.$enabled` when animated).
    pub enabled: Option<bool>,
    /// Inspector disclosure.
    pub open: Option<bool>,
    /// Stack index, clamped.
    pub index: Option<usize>,
    /// Merged over the existing inputs.
    pub inputs: Option<Value>,
    /// The playhead: where an animated Enabled switch is keyed.
    pub time: f64,
}

/// In or out transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    In,
    Out,
}

/// `set_transition`'s transition.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    pub definition: TransitionDefinition,
    /// Seconds, 0.02–600 (default 0.5).
    pub duration: Option<f64>,
    /// Static values by key; colors `#RRGGBB`, toggles booleans, else finite
    /// numbers. The same type keeps its existing channels (keys survive).
    pub params: Map,
}

/// Effect commands. Layers whose type has no effects refuse
/// (`<Type> layers do not support visual effects`).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum EffectCommand {
    /// A render-only overlap, persisted as reciprocal v1 edge objects.
    SetPairedTransition {
        left: String,
        right: String,
        offset: Option<f64>,
        transition: Option<Box<TransitionSpec>>,
    },
    /// `add_effect` (`addEffect`). Label "Add Effect".
    Add(Box<AddEffect>),
    /// `remove_effect` (`removeEffect`): by id, or every effect of a type.
    /// `Effect not found: x`. Label "Remove Effect".
    Remove { layer_id: String, effect: String },
    /// `set_effect` (`setEffect`): toggle, disclosure, reorder, inputs.
    /// Label "Toggle Effect" / "Reorder Effect" / "Edit Effect".
    Set {
        layer_id: String,
        effect: String,
        patch: EffectPatch,
    },
    /// Duplicate effects in place (each copy right after its original, fresh
    /// key ids, ids from `new_ids`). Label "Duplicate Effect".
    Duplicate {
        layer_id: String,
        effect_ids: Vec<String>,
        new_ids: Vec<String>,
    },
    /// `set_transition` (`setTransition`): `None` removes the edge's
    /// transition. Label "Set Transition" / "Remove Transition".
    SetTransition {
        layer_id: String,
        edge: Edge,
        transition: Option<Box<TransitionSpec>>,
    },
}

impl EffectCommand {
    pub fn label(&self) -> String {
        match self {
            EffectCommand::SetPairedTransition { transition, .. } => {
                if transition.is_some() {
                    "Set Transition"
                } else {
                    "Remove Transition"
                }
            }
            EffectCommand::Add(_) => "Add Effect",
            EffectCommand::Remove { .. } => "Remove Effect",
            EffectCommand::Set { patch, .. } => match patch {
                EffectPatch {
                    enabled: Some(_),
                    open: None,
                    index: None,
                    inputs: None,
                    ..
                } => "Toggle Effect",
                EffectPatch {
                    enabled: None,
                    open: None,
                    index: Some(_),
                    inputs: None,
                    ..
                } => "Reorder Effect",
                _ => "Edit Effect",
            },
            EffectCommand::Duplicate { .. } => "Duplicate Effect",
            EffectCommand::SetTransition {
                transition: Some(_),
                ..
            } => "Set Transition",
            EffectCommand::SetTransition { .. } => "Remove Transition",
        }
        .to_owned()
    }

    pub(super) fn plan(&self, cx: &mut Cx<'_>) -> Result<(), CommandError> {
        match self {
            EffectCommand::SetPairedTransition {
                left,
                right,
                offset,
                transition,
            } => {
                super::transition_edges::apply_pair(cx, left, right, transition.as_deref(), *offset)
            }
            EffectCommand::Add(c) => add_effect(cx, c),
            EffectCommand::Remove { layer_id, effect } => remove_effect(cx, layer_id, effect),
            EffectCommand::Set {
                layer_id,
                effect,
                patch,
            } => set_effect(cx, layer_id, effect, patch),
            EffectCommand::Duplicate {
                layer_id,
                effect_ids,
                new_ids,
            } => duplicate(cx, layer_id, effect_ids, new_ids),
            EffectCommand::SetTransition {
                layer_id,
                edge,
                transition,
            } => {
                unlink_transition_peer(cx, layer_id, *edge, None)?;
                set_transition(cx, layer_id, *edge, transition.as_deref())
            }
        }
    }
}

/// Audio effects (`audio.*` types, `pm_fx_defs::audio`) live in a layer's
/// `audioFx` chain; every other effect in `fx`.
pub const AUDIO_FX: &str = "audioFx";

/// The chain an effect type belongs to.
pub fn chain_for_type(effect_type: &str) -> &'static str {
    if effect_type.starts_with("audio.") {
        AUDIO_FX
    } else {
        "fx"
    }
}

/// `add_effect` of an audio effect (`pm_fx_defs::audio`): its definition,
/// `parameters` over the defaults, and `inputs` (a compressor's
/// `sidechain`). Properties' Add Audio Effect and the Audio panel's quick
/// fixes add effects this way, as `pm.audio.effects.add` does.
pub fn add_audio_effect(
    layer_id: &str,
    effect_type: &str,
    parameters: Map,
    inputs: Option<Value>,
) -> Option<AddEffect> {
    let def = pm_fx_defs::audio::definition_of(effect_type)?;
    let params = def
        .params
        .iter()
        .map(|p| ParamDefinition {
            key: p.k.clone(),
            kind: p.kind.clone().unwrap_or_else(|| "number".into()),
            default: pm_model::json::parse(&p.def.to_string()).unwrap_or(Value::Null),
            min: p.min.as_ref().and_then(serde_json::Number::as_f64),
            max: p.max.as_ref().and_then(serde_json::Number::as_f64),
            reference: p.is_reference(),
        })
        .collect();
    Some(AddEffect {
        layer_id: layer_id.into(),
        effect_id: super::new_id("f"),
        definition: EffectDefinition {
            effect_type: def.id.clone(),
            version: 1,
            label: def.label.clone(),
            params,
            source_processing: false,
            backdrop: false,
        },
        parameters,
        inputs,
        open: true,
        enabled: true,
        enabled_animation: None,
        index: None,
    })
}

/// Layers that sound: audio, a video's soundtrack, a precomposition's mix.
fn has_audio_effects(layer_type: &str) -> bool {
    matches!(layer_type, "audio" | "video" | "precomp")
}

/// The chain holding an effect (by id or type): `fx` first, then `audioFx`.
fn chain_of(layer: &Value, effect: &str) -> &'static str {
    if find_effect_in(layer, "fx", effect).is_none() && find_effect_in(layer, AUDIO_FX, effect).is_some() {
        AUDIO_FX
    } else {
        "fx"
    }
}

/// The layer, refusing types without effects of `chain`
/// (`<Type> layers do not support visual effects`).
fn effect_layer_for(cx: &Cx<'_>, layer_id: &str, chain: &str) -> Result<(LayerLoc, Value), CommandError> {
    let (loc, layer) = cx.layer_mut_checked(layer_id)?;
    let t = values::text(&layer, "type").unwrap_or_default();
    if chain == AUDIO_FX {
        if !has_audio_effects(t) {
            return Err(CommandError::Invalid(format!(
                "{} layers do not support audio effects",
                capitalized(t)
            )));
        }
        return Ok((loc, layer));
    }
    if !layers::has_effects(t) {
        return Err(CommandError::Invalid(format!(
            "{} layers do not support visual effects",
            capitalized(t)
        )));
    }
    Ok((loc, layer))
}

fn capitalized(t: &str) -> String {
    let mut c = t.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn fx_list<'a>(layer: &'a mut Value, chain: &str) -> &'a mut Vec<Value> {
    let m = values::obj(layer);
    if m.get(chain).and_then(Value::as_array).is_none() {
        m.insert(chain, Value::Array(Vec::new()));
    }
    m.get_mut(chain).and_then(Value::as_array_mut).expect("made")
}

fn fx_at<'a>(layer: &'a Value, chain: &str, i: usize) -> Option<&'a Value> {
    layer.get(chain)?.as_array()?.get(i)
}

/// `layer.fx.find(item => item.id === effect || item.type === effect)`.
fn find_effect_in(layer: &Value, chain: &str, effect: &str) -> Option<usize> {
    layer.get(chain)?.as_array()?.iter().position(|e| {
        values::text(e, "id") == Some(effect) || values::text(e, "type") == Some(effect)
    })
}

/// `emptyReference(type)`.
fn empty_reference(kind: &str) -> Value {
    let mut m = Map::new();
    match kind {
        "path" => {
            m.insert("kind", values::s("path"));
            m.insert("layerId", Value::Null);
            m.insert("pathId", Value::Null);
        }
        "asset" => {
            m.insert("kind", values::s("asset"));
            m.insert("assetId", Value::Null);
        }
        _ => {
            m.insert("layerId", Value::Null);
            m.insert("stage", values::s("source"));
        }
    }
    Value::Object(m)
}

/// `validateEffectInputs(value)` (shape checks), then the keys against the
/// definition (`Unknown layer input: key`).
fn check_inputs(inputs: &Value, def: Option<&EffectDefinition>) -> Result<Map, CommandError> {
    let bad = |m: &str| CommandError::Invalid(m.to_owned());
    let map = inputs
        .as_object()
        .ok_or_else(|| bad("Effect inputs must be an object"))?;
    let id_ok = |v: Option<&Value>| match v {
        Some(Value::Null) => true,
        Some(Value::String(s)) => {
            let s = s.to_string_lossy();
            !s.trim().is_empty() && s.encode_utf16().count() <= 256
        }
        _ => false,
    };
    let mut out = Map::new();
    for (k, r) in map.iter() {
        let key = k.to_string_lossy();
        let key_ok = key.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && key.chars().all(|c| c.is_ascii_alphanumeric());
        if !key_ok || r.as_object().is_none() {
            return Err(bad("Invalid effect reference"));
        }
        let kind = values::text(r, "kind");
        let fields: Vec<String> = r
            .as_object()
            .map(|m| m.keys().map(|k| k.to_string_lossy()).collect())
            .unwrap_or_default();
        match kind {
            Some("path") => {
                let (l, p) = (r.get("layerId"), r.get("pathId"));
                if !id_ok(l)
                    || !id_ok(p)
                    || l.is_some_and(Value::is_null) != p.is_some_and(Value::is_null)
                    || fields
                        .iter()
                        .any(|f| !["kind", "layerId", "pathId"].contains(&f.as_str()))
                {
                    return Err(bad("Invalid path reference"));
                }
            }
            Some("asset") => {
                if !id_ok(r.get("assetId"))
                    || fields
                        .iter()
                        .any(|f| !["kind", "assetId"].contains(&f.as_str()))
                {
                    return Err(bad("Invalid asset reference"));
                }
            }
            _ => {
                if !id_ok(r.get("layerId")) {
                    return Err(bad("Invalid effect reference"));
                }
            }
        }
        if let Some(def) = def
            && !def.params.iter().any(|p| {
                p.key == key
                    && ((p.kind == "layer" && kind.is_none()) || Some(p.kind.as_str()) == kind)
            })
        {
            return Err(CommandError::Invalid(format!("Unknown layer input: {key}")));
        }
        out.insert(k.clone(), r.clone());
    }
    if out.len() > 4 {
        return Err(bad("At most four effect references are supported"));
    }
    Ok(out)
}

/// A pasted channel `{ v, kf, expr }` with fresh key ids.
fn fresh_channel(base: &Value, channel: &Value) -> Value {
    let mut out = base.clone();
    let m = values::obj(&mut out);
    m.insert("v", channel.get("v").cloned().unwrap_or(Value::Null));
    m.insert(
        "expr",
        match channel.get("expr") {
            Some(Value::String(s)) => Value::String(s.clone()),
            _ => Value::Null,
        },
    );
    let keys: Vec<Value> = channel
        .get("kf")
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .map(|k| {
                    let mut k = k.clone();
                    values::obj(&mut k).insert("i", values::s(&new_id("k")));
                    k
                })
                .collect()
        })
        .unwrap_or_default();
    m.insert("kf", Value::Array(keys));
    out
}

/// `PM.mkEffect(type, version, layer)`.
fn make_effect(id: &str, def: &EffectDefinition) -> Value {
    let mut p = Map::new();
    let mut inputs = Map::new();
    for param in &def.params {
        if param.reference {
            inputs.insert(param.key.as_str(), empty_reference(&param.kind));
        } else {
            p.insert(param.key.as_str(), values::property(param.default.clone()));
        }
    }
    let mut m = Map::new();
    m.insert("id", values::s(id));
    m.insert("type", values::s(&def.effect_type));
    m.insert("version", Value::Number(f64::from(def.version.max(1))));
    m.insert("on", Value::Bool(true));
    m.insert("p", Value::Object(p));
    if !inputs.is_empty() {
        m.insert("inputs", Value::Object(inputs));
    }
    Value::Object(m)
}

/// `addEffect(command)`.
fn add_effect(cx: &mut Cx<'_>, c: &AddEffect) -> Result<(), CommandError> {
    let chain = chain_for_type(&c.definition.effect_type);
    let (loc, mut layer) = effect_layer_for(cx, &c.layer_id, chain)?;
    layers::safe_patch(&c.parameters, "effect parameters")?;
    let fps = cx.fps(loc.comp_id.as_deref());
    let from = values::num(&layer, "from").unwrap_or(0.0);
    let mut fx = make_effect(&c.effect_id, &c.definition);
    {
        let m = values::obj(&mut fx);
        m.insert("open", Value::Bool(c.open));
        m.insert("on", Value::Bool(c.enabled));
        if let Some(saved) = c
            .enabled_animation
            .as_ref()
            .filter(|v| values::is_property(v))
        {
            let keys = keyframes::normalize_keyframes(
                saved
                    .get("kf")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|k| track::js_number(k.get("t").unwrap_or(&Value::Null)) >= -from)
                    .collect(),
                &Value::Bool(true),
            )
            .into_iter()
            .map(|mut k| {
                values::obj(&mut k).insert("i", values::s(&new_id("k")));
                k
            })
            .collect();
            let mut on = Map::new();
            on.insert(
                "v",
                Value::Bool(saved.get("v").and_then(Value::as_bool) != Some(false)),
            );
            on.insert(
                "expr",
                match saved.get("expr") {
                    Some(Value::String(s)) => Value::String(s.clone()),
                    _ => Value::Null,
                },
            );
            on.insert("kf", Value::Array(keys));
            m.insert("on", Value::Object(on));
        }
        let p = m.get_mut("p").and_then(Value::as_object_mut).expect("made");
        for (k, v) in c.parameters.iter() {
            let Some(base) = p.get_key(k).cloned() else {
                continue;
            };
            let next = if v.as_object().is_some_and(|o| o.contains_key("v")) {
                fresh_channel(&base, v)
            } else {
                let mut b = base;
                values::obj(&mut b).insert("v", v.clone());
                b
            };
            p.insert(k.clone(), next);
        }
    }
    let _ = fps;
    if let Some(inputs) = &c.inputs {
        let checked = check_inputs(inputs, Some(&c.definition))?;
        let m = values::obj(&mut fx);
        if m.get("inputs").and_then(Value::as_object).is_none() {
            m.insert("inputs", Value::Object(Map::new()));
        }
        let existing = m
            .get_mut("inputs")
            .and_then(Value::as_object_mut)
            .expect("made");
        for (k, v) in checked.iter() {
            existing.insert(k.clone(), v.clone());
        }
    }
    // Ids are unique across both chains: keys address `<id>.<param>`.
    if ["fx", AUDIO_FX].into_iter().any(|ch| {
        find_effect_in(&layer, ch, &c.effect_id)
            .and_then(|i| fx_at(&layer, ch, i))
            .is_some_and(|e| values::text(e, "id") == Some(c.effect_id.as_str()))
    }) {
        return Err(CommandError::Invalid(format!(
            "Effect id already exists: {}",
            c.effect_id
        )));
    }
    let list = fx_list(&mut layer, chain);
    let at = c.index.unwrap_or(list.len()).min(list.len());
    list.insert(at, fx);
    cx.put_layer(&loc, layer)
}

/// `removeEffect(command)`: by id, or every effect of a type.
fn remove_effect(cx: &mut Cx<'_>, layer_id: &str, effect: &str) -> Result<(), CommandError> {
    let chain = {
        let (_, layer) = cx.layer_mut_checked(layer_id)?;
        chain_of(&layer, effect)
    };
    let (loc, mut layer) = effect_layer_for(cx, layer_id, chain)?;
    let list = fx_list(&mut layer, chain);
    let before = list.len();
    list.retain(|e| {
        values::text(e, "id") != Some(effect) && values::text(e, "type") != Some(effect)
    });
    if list.len() == before {
        return Err(CommandError::EffectNotFound(effect.to_owned()));
    }
    cx.put_layer(&loc, layer)
}

/// `setEffect(command)`.
fn set_effect(
    cx: &mut Cx<'_>,
    layer_id: &str,
    effect: &str,
    patch: &EffectPatch,
) -> Result<(), CommandError> {
    let chain = {
        let (_, layer) = cx.layer_mut_checked(layer_id)?;
        chain_of(&layer, effect)
    };
    let (loc, mut layer) = effect_layer_for(cx, layer_id, chain)?;
    let index = find_effect_in(&layer, chain, effect)
        .ok_or_else(|| CommandError::EffectNotFound(effect.to_owned()))?;
    let id = fx_at(&layer, chain, index)
        .and_then(|e| values::text(e, "id"))
        .unwrap_or_default()
        .to_owned();
    if let Some(inputs) = &patch.inputs {
        // The definition is the registry's; the shape is checked here.
        let checked = check_inputs(inputs, None)?;
        let fx = &mut fx_list(&mut layer, chain)[index];
        let m = values::obj(fx);
        if m.get("inputs").and_then(Value::as_object).is_none() {
            m.insert("inputs", Value::Object(Map::new()));
        }
        let existing = m
            .get_mut("inputs")
            .and_then(Value::as_object_mut)
            .expect("made");
        for (k, v) in checked.iter() {
            existing.insert(k.clone(), v.clone());
        }
    }
    if let Some(open) = patch.open {
        values::obj(&mut fx_list(&mut layer, chain)[index]).insert("open", Value::Bool(open));
    }
    if let Some(i) = patch.index {
        let list = fx_list(&mut layer, chain);
        let to = i.min(list.len().saturating_sub(1));
        if to != index {
            let e = list.remove(index);
            list.insert(to, e);
        }
    }
    let enabled = patch.enabled;
    let animated = layer
        .get(chain)
        .and_then(Value::as_array)
        .and_then(|l| {
            l.iter()
                .find(|e| values::text(e, "id") == Some(id.as_str()))
        })
        .and_then(|e| e.get("on"))
        .is_some_and(values::is_property);
    if let Some(on) = enabled.filter(|_| !animated) {
        let list = fx_list(&mut layer, chain);
        if let Some(e) = list
            .iter_mut()
            .find(|e| values::text(e, "id") == Some(id.as_str()))
        {
            values::obj(e).insert("on", Value::Bool(on));
        }
    }
    cx.put_layer(&loc, layer)?;
    if let Some(on) = enabled.filter(|_| animated) {
        let mut c =
            properties::SetProperty::new(layer_id, format!("{id}.$enabled"), on, patch.time);
        c.preserve_hand_edits = false;
        return properties::set_property(cx, &c);
    }
    Ok(())
}

/// Duplicate effects in place.
fn duplicate(
    cx: &mut Cx<'_>,
    layer_id: &str,
    effect_ids: &[String],
    new_ids: &[String],
) -> Result<(), CommandError> {
    if effect_ids.len() != new_ids.len() {
        return Err(CommandError::Invalid(
            "new_ids must pair with effect_ids".into(),
        ));
    }
    let chain = match effect_ids.first() {
        Some(first) => {
            let (_, layer) = cx.layer_mut_checked(layer_id)?;
            chain_of(&layer, first)
        }
        None => "fx",
    };
    let (loc, mut layer) = effect_layer_for(cx, layer_id, chain)?;
    for (id, new) in effect_ids.iter().zip(new_ids) {
        let list = fx_list(&mut layer, chain);
        let index = list
            .iter()
            .position(|e| values::text(e, "id") == Some(id.as_str()))
            .ok_or_else(|| CommandError::EffectNotFound(id.clone()))?;
        let mut copy = list[index].clone();
        values::obj(&mut copy).insert("id", values::s(new));
        renew_effect_keys(&mut copy);
        list.insert(index + 1, copy);
    }
    cx.put_layer(&loc, layer)
}

fn renew_effect_keys(fx: &mut Value) {
    let renew = |ch: &mut Value| {
        if let Some(keys) = ch
            .as_object_mut()
            .and_then(|m| m.get_mut("kf"))
            .and_then(Value::as_array_mut)
        {
            for k in keys {
                values::obj(k).insert("i", values::s(&new_id("k")));
            }
        }
    };
    if let Some(on) = fx.as_object_mut().and_then(|m| m.get_mut("on")) {
        renew(on);
    }
    if let Some(p) = fx
        .as_object_mut()
        .and_then(|m| m.get_mut("p"))
        .and_then(Value::as_object_mut)
    {
        for (_, ch) in p.iter_mut() {
            renew(ch);
        }
    }
}

/// Reset: parameters back to their defaults, inputs emptied.
fn is_hex_color(v: &Value) -> bool {
    v.as_str().is_some_and(|s| {
        let h = s.strip_prefix('#').unwrap_or("");
        (h.len() == 6 || h.len() == 8) && h.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// `setTransition(command)`.
/// A transition from the `transitions` registry (v1's transitions-basic,
/// and any an extension registers) as [`EffectCommand::SetTransition`]
/// takes it: its type and parameter definitions. `None` for an unknown id
/// or one whose defaults are resolved at runtime.
pub fn registered_transition(
    state: &crate::state::StateSnapshot,
    id: &str,
) -> Option<TransitionDefinition> {
    let registration = state.provider("transitions", id)?;
    let params = registration
        .definition
        .get("params")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| {
            if p.get("defaultFrom").is_some() {
                return None;
            }
            let kind = p.get("type").and_then(Value::as_str).unwrap_or("number").to_owned();
            Some(ParamDefinition {
                key: p.get("k")?.as_str()?.to_owned(),
                reference: kind == "layer" || kind == "texture",
                kind,
                default: p.get("def").cloned().unwrap_or(Value::Null),
                min: p.get("min").and_then(Value::as_f64),
                max: p.get("max").and_then(Value::as_f64),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(TransitionDefinition {
        transition_type: id.to_owned(),
        params,
    })
}

/// The transition `id` on `edge` of `layer_id` at `duration` (or v1's
/// 0.5 s), with its defaults: what a drop or Add from the Effects browser
/// and the default-transition command write.
pub fn add_transition(
    state: &crate::state::StateSnapshot,
    layer_id: &str,
    edge: Edge,
    id: &str,
    duration: Option<f64>,
) -> Result<EffectCommand, CommandError> {
    let definition = registered_transition(state, id)
        .ok_or_else(|| CommandError::Invalid(format!("Unknown transition: {id}")))?;
    Ok(EffectCommand::SetTransition {
        layer_id: layer_id.to_owned(),
        edge,
        transition: Some(Box::new(TransitionSpec {
            definition,
            duration,
            params: Map::new(),
        })),
    })
}

/// The transition of type `kind` already on `edge` of `layer_id`, at a new
/// `duration`: its stored parameters `params` keep their channels and keys
/// (the same type keeps what it has). A duration drag and Properties write it.
pub fn retime_transition(
    layer_id: &str,
    edge: Edge,
    kind: &str,
    params: &[String],
    duration: f64,
) -> EffectCommand {
    EffectCommand::SetTransition {
        layer_id: layer_id.to_owned(),
        edge,
        transition: Some(Box::new(TransitionSpec {
            definition: TransitionDefinition {
                transition_type: kind.to_owned(),
                params: params
                    .iter()
                    .map(|key| ParamDefinition {
                        key: key.clone(),
                        kind: "number".into(),
                        default: Value::Null,
                        min: None,
                        max: None,
                        reference: false,
                    })
                    .collect(),
            },
            duration: Some(duration),
            params: Map::new(),
        })),
    }
}

pub(super) fn unlink_transition_peer(
    cx: &mut Cx<'_>,
    id: &str,
    edge: Edge,
    keep: Option<&str>,
) -> Result<(), CommandError> {
    let (_, clip) = cx.layer_mut_checked(id)?;
    let (field, other) = if edge == Edge::In {
        ("transitionIn", "transitionOut")
    } else {
        ("transitionOut", "transitionIn")
    };
    let Some(peer) = clip
        .get(field)
        .and_then(|t| t.get("paired"))
        .and_then(Value::as_str)
    else {
        return Ok(());
    };
    if keep == Some(peer) {
        return Ok(());
    }
    if crate::model::find_layer(cx.root(), peer).is_none() {
        return Ok(());
    }
    let (loc, mut layer) = cx.layer_mut_checked(peer)?;
    if layer
        .get(other)
        .and_then(|t| t.get("paired"))
        .and_then(Value::as_str)
        == Some(id)
    {
        values::obj(&mut layer).insert(other, Value::Null);
        cx.put_layer(&loc, layer)?;
    }
    Ok(())
}

pub(super) fn set_transition(
    cx: &mut Cx<'_>,
    layer_id: &str,
    edge: Edge,
    transition: Option<&TransitionSpec>,
) -> Result<(), CommandError> {
    let (loc, mut layer) = cx.layer_mut_checked(layer_id)?;
    let field = match edge {
        Edge::In => "transitionIn",
        Edge::Out => "transitionOut",
    };
    let Some(spec) = transition else {
        values::obj(&mut layer).insert(field, Value::Null);
        return cx.put_layer(&loc, layer);
    };
    if values::text(&layer, "type") == Some("audio") {
        return Err(CommandError::Invalid(
            "Audio layers do not support visual transitions".into(),
        ));
    }
    let def = &spec.definition;
    if def.transition_type.is_empty() {
        return Err(CommandError::Invalid("Transition type is required".into()));
    }
    let duration = match spec.duration {
        None => 0.5,
        Some(d) => values::finite(d, "transition duration")?,
    };
    if !(0.02..=600.0).contains(&duration) {
        return Err(CommandError::Invalid(
            "Transition duration must be between 0.02 and 600 seconds".into(),
        ));
    }
    layers::safe_patch(&spec.params, "transition parameters")?;
    for (k, v) in spec.params.iter() {
        let key = k.to_string_lossy();
        let param =
            def.params.iter().find(|p| p.key == key).ok_or_else(|| {
                CommandError::Invalid(format!("Unknown transition parameter: {key}"))
            })?;
        let ok = match param.kind.as_str() {
            "color" => is_hex_color(v),
            "toggle" => v.as_bool().is_some(),
            _ => v.as_f64().is_some_and(f64::is_finite),
        };
        if !ok {
            let what = match param.kind.as_str() {
                "color" => "a hex color",
                "toggle" => "a boolean",
                _ => "a finite number",
            };
            return Err(CommandError::Invalid(format!(
                "Transition parameter “{key}” must be {what}"
            )));
        }
    }
    let mut p = Map::new();
    for param in &def.params {
        p.insert(param.key.as_str(), values::property(param.default.clone()));
    }
    let existing = layer.get(field).cloned().unwrap_or(Value::Null);
    if values::text(&existing, "type") == Some(def.transition_type.as_str())
        && !values::flag(&existing, "missing")
        && let Some(old) = existing.get("p").and_then(Value::as_object)
    {
        for param in &def.params {
            if let Some(ch) = old.get(&param.key).filter(|c| c.is_truthy()) {
                p.insert(param.key.as_str(), ch.clone());
            }
        }
    }
    for (k, v) in spec.params.iter() {
        if let Some(ch) = p.get_key_mut(k) {
            values::obj(ch).insert("v", v.clone());
        }
    }
    let mut t = Map::new();
    t.insert("type", values::s(&def.transition_type));
    t.insert("dur", Value::Number(duration));
    t.insert("p", Value::Object(p));
    values::obj(&mut layer).insert(field, Value::Object(t));
    cx.put_layer(&loc, layer)
}

/// Resolve a saved built-in against the file's saving version. Extension hosts
/// must supply the winning provider's own full history instead of calling this.
pub fn saved_builtin_definition(
    document: &pm_model::Document,
    id: &str,
    version: Option<&Value>,
    width: f64,
    height: f64,
) -> Result<EffectDefinition, CommandError> {
    let version = version
        .map(|v| serde_json::from_str::<serde_json::Value>(&pm_model::json::to_canonical_string(v)))
        .transpose()
        .map_err(|e| CommandError::Invalid(e.to_string()))?;
    let def = pm_fx_defs::catalog::definition_for_file(
        id,
        version.as_ref(),
        document.saving_app_version(),
    )
    .map_err(|e| CommandError::Invalid(e.to_string()))?;
    Ok(EffectDefinition {
        effect_type: def.id.clone(),
        version: pm_fx_defs::catalog::effect_version(def.metadata.get("version"))
            .map_err(|e| CommandError::Invalid(e.to_string()))? as u32,
        label: def.label.clone(),
        params: def
            .params
            .iter()
            .map(|p| ParamDefinition {
                key: p.k.clone(),
                kind: p.kind.clone().unwrap_or_else(|| "number".into()),
                default: pm_model::json::parse(
                    &pm_fx_defs::catalog::parameter_default(p, width, height).to_string(),
                )
                .expect("JSON default"),
                min: p.min.as_ref().and_then(|n| n.as_f64()),
                max: p.max.as_ref().and_then(|n| n.as_f64()),
                reference: p.is_reference(),
            })
            .collect(),
        source_processing: def
            .metadata
            .get("sourceProcessing")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        backdrop: def
            .metadata
            .get("backdrop")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}
