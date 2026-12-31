//! The live half of the script API: effect, transition, layer-type, property,
//! blend-mode and preset names as TypeScript unions, and each effect's typed
//! parameters, generated from the running app's registries (installed
//! extension effects included) and the catalog. The same data feeds
//! `pm.effects.list/describe`, `pm.help` and Aero's docs, so declarations,
//! docs and runtime can't disagree.
use pm_kernel::state::StateSnapshot;
use serde_json::{Map, Value, json};
use std::fmt::Write;

/// One line on what each built-in effect or transition does. An extension's
/// own `description` (or its label) is used for anything else.
const DESCRIPTIONS: &[(&str, &str)] = &[
    (
        "audio.voice",
        "Voice enhance: speech isolated from noise and room by the on-device model (rendered once per clip, cached), blended in by amount; dereverb trims the room.",
    ),
    (
        "audio.eq",
        "Parametric EQ: high pass, low shelf, four bells, high shelf, low pass; each section has its own switch.",
    ),
    (
        "audio.compressor",
        "Compressor; a sidechain layer ducks this sound under it.",
    ),
    ("audio.gate", "Noise gate: closes below the threshold, down by range."),
    ("audio.expander", "Gentle downward expander: lowers noise between words."),
    ("audio.deesser", "De-esser: tames sibilance above its frequency."),
    ("audio.limiter", "Look-ahead peak limiter holding the ceiling."),
    ("audio.dehum", "De-hum: notches 50 or 60 Hz mains hum and its harmonics."),
    ("audio.deplosive", "De-plosive: tames low pops from p and b."),
    ("audio.declick", "De-click: repairs short clicks and mouth noise."),
    ("audio.reverb", "Room reverb."),
    (
        "audio.channel",
        "Channels: mono, swap, one side, pan, or pick one channel of the media.",
    ),
    ("blur", "Gaussian blur; amount in px."),
    ("motionblurDir", "Directional blur along an angle."),
    ("sharpen", "Sharpen edges."),
    (
        "unsharpMask",
        "Unsharp mask sharpening with radius and threshold.",
    ),
    ("compoundBlur", "Blur driven by another layer's brightness."),
    ("glow", "Glow around bright areas."),
    ("vignette", "Darken (or lighten) the frame's edges."),
    ("shadow", "Drop shadow."),
    (
        "color",
        "Basic colour correction: brightness, contrast, saturation, hue, temperature, tint.",
    ),
    (
        "colorWheels",
        "Lift / gamma / gain / offset colour wheels with luma: primary grading and white balance.",
    ),
    ("colorCurves", "RGB, per-channel and hue/saturation curves."),
    (
        "applyColorLut",
        "Apply a .cube LUT (import the file first, or use pm.color.lut).",
    ),
    (
        "colorSpaceTransform",
        "Convert between colour spaces and transfer functions (log to Rec.709 and others).",
    ),
    ("colorProfileConverter", "Convert between colour profiles."),
    (
        "hdrCompander",
        "Compress HDR highlights into SDR range and back.",
    ),
    ("levels", "Input/output black, white and gamma levels."),
    ("levelsIndividual", "Levels per RGB channel."),
    ("exposure", "Exposure in stops, offset and gamma."),
    ("brightnessContrast", "Brightness and contrast."),
    ("colorBalanceHLS", "Hue, lightness and saturation balance."),
    ("channelMixer", "Mix colour channels into each other."),
    (
        "blackWhite",
        "Black and white conversion with per-colour weights and tint.",
    ),
    ("tint", "Map black and white to two colours."),
    ("duotone", "Two-colour duotone."),
    (
        "tritone",
        "Three-colour tone mapping (shadows, midtones, highlights).",
    ),
    ("posterize", "Reduce tonal levels."),
    ("invert", "Invert colours or a channel."),
    ("shiftChannels", "Swap or replace colour channels."),
    ("grain", "Film grain."),
    ("noise", "Animated noise."),
    ("pixelate", "Mosaic pixelation."),
    ("threshold", "Black and white threshold."),
    ("findEdges", "Edge detection."),
    ("texturize", "Emboss another layer's texture onto this one."),
    ("chroma", "Chromatic aberration (RGB split)."),
    ("displace", "Wave/noise displacement."),
    ("displacementMap", "Displace pixels by another layer."),
    ("gradient", "Colour ramp of 2 to 16 stops: linear, radial, angle, reflected, diamond, or mapped to the layer's brightness."),
    ("fill", "Fill the layer with a colour."),
    ("stroke", "Draw along a mask path."),
    ("setMatte", "Take this layer's alpha from another layer."),
    ("setChannels", "Take each channel from another layer."),
    ("solidComposite", "Composite over a solid colour."),
    ("arithmetic", "Per-channel arithmetic."),
    ("blend", "Blend with another layer."),
    ("calculations", "Combine channels of two layers."),
    (
        "channelCombiner",
        "Convert between channel models (RGB, HLS, YUV).",
    ),
    ("echo", "Time echo trails."),
    ("crossfade", "Dissolve between the clips."),
    ("wipe", "Wipe across in a direction."),
    ("slide", "Slide the clip in or out."),
    ("zoom", "Zoom in or out."),
];

/// The registry half of the declarations plus the data `pm.effects.list`,
/// `pm.transitions.list` and `pm.presets.list` read at run time.
#[derive(Clone)]
pub struct Registry {
    pub declarations: String,
    pub data: Value,
}

fn describe(id: &str, definition: &Value) -> String {
    definition["description"]
        .as_str()
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            DESCRIPTIONS
                .iter()
                .find(|(k, _)| *k == id)
                .map(|(_, d)| (*d).to_owned())
        })
        .unwrap_or_else(|| {
            format!(
                "{}.",
                definition["label"]
                    .as_str()
                    .unwrap_or(id)
                    .trim_end_matches('.')
            )
        })
}

/// The newest provider of each id in `registry` that `project` sees, in
/// registration order (later providers replace earlier ones).
pub fn entries(
    state: &StateSnapshot,
    registry: &str,
    project: Option<&str>,
) -> Vec<(String, Value, bool)> {
    let mut out: Vec<(String, Value, bool)> = vec![];
    let project = project.map(|id| state.owner(id));
    for entry in state
        .registries
        .get(registry)
        .into_iter()
        .flatten()
        .filter(|e| project.map_or(e.project.is_none(), |id| e.visible_to(id)))
    {
        let definition = crate::json_value(&entry.definition);
        let extension = !entry.token.starts_with("builtin.");
        match out.iter_mut().find(|(id, _, _)| *id == entry.id) {
            Some(slot) => *slot = (entry.id.clone(), definition, extension),
            None => out.push((entry.id.clone(), definition, extension)),
        }
    }
    out
}

fn quote(s: &str) -> String {
    Value::String(s.to_owned()).to_string()
}
fn union<'a>(values: impl IntoIterator<Item = &'a str>) -> String {
    let parts: Vec<String> = values.into_iter().map(quote).collect();
    if parts.is_empty() {
        "never".into()
    } else {
        parts.join(" | ")
    }
}
fn doc(text: &str) -> String {
    text.replace("*/", "*\\/")
}

/// A parameter's runtime description and its TypeScript type.
fn param(p: &Value) -> Option<(Value, String)> {
    let key = p["k"].as_str()?;
    let kind = p["type"].as_str().unwrap_or("number");
    let options: Vec<(Value, String)> = p["options"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| Some((o["v"].clone(), o["label"].as_str()?.to_owned())))
        .collect();
    let ty = match kind {
        "toggle" => "boolean".to_owned(),
        "color" => "Color".to_owned(),
        "layer" => "LayerId".to_owned(),
        "asset" => "MediaId".to_owned(),
        "path" => "{ layer: LayerId; path: string }".to_owned(),
        "gradientStops" => "readonly { position: number; color: readonly [number, number, number, number] }[]".to_owned(),
        _ if !options.is_empty() => options
            .iter()
            .map(|(v, _)| v.to_string())
            .collect::<Vec<_>>()
            .join(" | "),
        _ => "number".to_owned(),
    };
    let mut info = json!({"key": key, "label": p["label"], "type": kind, "default": p["def"]});
    for field in ["min", "max", "unit", "step"] {
        if !p[field].is_null() && p[field] != "" {
            info[field] = p[field].clone();
        }
    }
    if !options.is_empty() {
        info["options"] = json!(
            options
                .iter()
                .map(|(v, l)| json!({"value": v, "label": l}))
                .collect::<Vec<_>>()
        );
    }
    Some((info, ty))
}

/// `/** Label · unit · min–max · default */` for a parameter.
fn param_doc(info: &Value) -> String {
    let mut parts = vec![info["label"].as_str().unwrap_or("").to_owned()];
    if let Some(unit) = info["unit"].as_str().filter(|u| !u.is_empty()) {
        parts.push(unit.to_owned());
    }
    if let (Some(min), Some(max)) = (info["min"].as_f64(), info["max"].as_f64()) {
        parts.push(format!("{min}–{max}"));
    }
    if let Some(options) = info["options"].as_array() {
        parts.push(
            options
                .iter()
                .map(|o| format!("{} {}", o["value"], o["label"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if !info["default"].is_null() && info["default"] != "" {
        parts.push(format!("default {}", info["default"]));
    }
    doc(&parts.join(" · "))
}

/// `{ k?: T; … }` with JSDoc per key, and the runtime rows, for a definition.
fn params(definition: &Value, indent: &str) -> (String, Vec<Value>) {
    let mut ts = String::from("{");
    let mut rows = vec![];
    for p in definition["params"].as_array().into_iter().flatten() {
        let Some((info, ty)) = param(p) else { continue };
        let _ = write!(
            ts,
            "\n{indent}  /** {} */\n{indent}  {}?: {ty};",
            param_doc(&info),
            info["key"].as_str().unwrap()
        );
        rows.push(info);
    }
    if rows.is_empty() {
        ts.push_str(" [key: string]: never }");
    } else {
        let _ = write!(ts, "\n{indent}}}");
    }
    (ts, rows)
}

/// Generates the live declarations and data for `project` (or the app).
pub fn generate(state: &StateSnapshot, project: Option<&str>) -> Registry {
    let mut d = String::new();
    let _ = writeln!(d, "// #topic registry");
    let effects = entries(state, "effects", project);
    let transitions = entries(state, "transitions", project);
    let mut categories: Vec<String> = effects
        .iter()
        .map(|(_, def, _)| def["group"].as_str().unwrap_or("Other").to_owned())
        .collect();
    categories.sort();
    categories.dedup();
    let _ = writeln!(
        d,
        "/** Every installed effect (built-in and extension). pm.effects.list() describes them. */\ntype EffectId = {};",
        union(effects.iter().map(|(id, _, _)| id.as_str()))
    );
    let _ = writeln!(
        d,
        "type EffectCategory = {};",
        union(categories.iter().map(String::as_str))
    );
    let mut effect_rows = vec![];
    let _ = writeln!(
        d,
        "/** Each effect's parameters: label · unit · range · default. */\ninterface EffectParams {{"
    );
    for (id, def, extension) in &effects {
        let (ts, rows) = params(def, "  ");
        let description = describe(id, def);
        let _ = writeln!(
            d,
            "  /** {} ({}): {} */\n  {}: {ts};",
            doc(def["label"].as_str().unwrap_or(id)),
            doc(def["group"].as_str().unwrap_or("Other")),
            doc(&description),
            quote(id)
        );
        effect_rows.push(json!({"id": id, "label": def["label"].as_str().unwrap_or(id), "category": def["group"].as_str().unwrap_or("Other"),
            "description": description, "extension": extension, "params": rows}));
    }
    let _ = writeln!(d, "}}");
    let _ = writeln!(
        d,
        "/** Every installed transition. pm.transitions.list() describes them. */\ntype TransitionId = {};",
        union(transitions.iter().map(|(id, _, _)| id.as_str()))
    );
    // Audio effects (pm.audio.effects): their own registry and types.
    let audio = entries(state, pm_kernel::state::AUDIO_EFFECTS, project);
    let _ = writeln!(
        d,
        "/** Every audio effect. pm.audio.effects.list() describes them. */\ntype AudioEffectId = {};",
        union(audio.iter().map(|(id, _, _)| id.as_str()))
    );
    let mut audio_rows = vec![];
    let _ = writeln!(
        d,
        "/** Each audio effect's parameters: label · unit · range · default. */\ninterface AudioEffectParams {{"
    );
    for (id, def, extension) in &audio {
        let (ts, rows) = params(def, "  ");
        let description = describe(id, def);
        let group = def["audioGroup"].as_str().unwrap_or("Audio");
        let _ = writeln!(
            d,
            "  /** {} ({}): {} */\n  {}: {ts};",
            doc(def["label"].as_str().unwrap_or(id)),
            doc(group),
            doc(&description),
            quote(id)
        );
        audio_rows.push(json!({"id": id, "label": def["label"].as_str().unwrap_or(id), "category": group,
            "description": description, "extension": extension, "params": rows}));
    }
    let _ = writeln!(d, "}}");
    let mut transition_rows = vec![];
    let _ = writeln!(d, "interface TransitionParams {{");
    for (id, def, extension) in &transitions {
        let (ts, rows) = params(def, "  ");
        let description = describe(id, def);
        let _ = writeln!(d, "  /** {} */\n  {}: {ts};", doc(&description), quote(id));
        transition_rows.push(
            json!({"id": id, "label": def["label"].as_str().unwrap_or(id),
            "description": description, "extension": extension, "params": rows}),
        );
    }
    let _ = writeln!(d, "}}");
    let mut layer_types: Vec<String> = pm_kernel::commands::layers::LAYER_TYPES
        .iter()
        .map(|t| (*t).to_owned())
        .collect();
    for (id, _, _) in entries(state, "layerTypes", project) {
        if !layer_types.contains(&id) {
            layer_types.push(id);
        }
    }
    let _ = writeln!(
        d,
        "type LayerType = {};",
        union(layer_types.iter().map(String::as_str))
    );
    let _ = writeln!(
        d,
        "type BlendMode = {};",
        union(pm_kernel::commands::layers::BLEND_MODES)
    );
    let builtins = pm_fx_defs::builtins();
    let mut paths: Vec<&str> = builtins
        .layer_defaults
        .values()
        .flat_map(|channels| channels.keys().map(String::as_str))
        .filter(|path| !NOT_ANIMATABLE.contains(path))
        .chain(EXTRA_CHANNELS.iter().copied())
        .collect();
    paths.sort();
    paths.dedup();
    let _ = writeln!(
        d,
        "/** Layer properties: transform channels, and `c.` content channels of the layer's type (c.gain on audio clips, c.audioGain on a video clip's sound, c.color on solids, c.size on text…), and on 3D layers m.color, camera.fov, light.intensity, a model's own slider as code.name… */\ntype PropertyPath = {} | `${{\"m\" | \"code\" | \"camera\" | \"light\" | \"environment\" | \"world\" | \"fog\" | \"terrain\" | \"scatter\" | \"materialOptions\"}}.${{string}}`;",
        union(paths.iter().copied())
    );
    let catalog = crate::catalog::catalog();
    let captions: Vec<&str> = crate::catalog::spec("generate_captions")
        .and_then(|s| s["inputSchema"]["properties"]["style"]["enum"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let _ = writeln!(
        d,
        "type CaptionPreset = {};",
        union(captions.iter().copied())
    );
    let _ = writeln!(d, "{}", caption_style());
    let eases: Vec<&str> = catalog["easePresets"]
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .map(String::as_str)
        .collect();
    let _ = writeln!(d, "type EasePreset = {};", union(eases.iter().copied()));
    let _ = writeln!(
        d,
        "type VectorAction = {};",
        union(crate::vector_commands::ACTIONS.split(", "))
    );
    let mut presets: Vec<Value> = captions
        .iter()
        .map(|id| json!({"kind": "caption", "id": id, "description": caption_look(id)}))
        .collect();
    presets.extend(eases.iter().map(|id| {
        json!({"kind":"ease","id":id,"description":format!("cubic-bezier{}", catalog["easePresets"][*id])})
    }));
    Registry {
        declarations: d,
        data: json!({"effects": effect_rows, "audioEffects": audio_rows, "transitions": transition_rows, "presets": presets,
            "properties": paths, "layerTypes": layer_types,
            "captionStyleKeys": caption_styles()["default"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
            "compositionTools": crate::catalog::COMPOSITION_TOOLS}),
    }
}

/// Channels a layer gains when first set, so not in the type defaults: a
/// clip's own sound level (linear, 1 is unity; 0–4).
const EXTRA_CHANNELS: &[&str] = &["c.audioGain"];

/// Content channels that hold structure, not an animatable value.
const NOT_ANIMATABLE: &[&str] = &[
    "c.asset",
    "c.comp",
    "c.definition",
    "c.points",
    "c.shape",
    "c.version",
    "c.font",
    "c.embeddedAudio",
];
fn caption_styles() -> &'static Value {
    static STYLES: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    STYLES.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../../../engine/crates/pm-captions/src/styles.json"
        ))
        .expect("caption styles")
    })
}

/// Caption style keys with a closed set of values (the caption engine's own).
const CAPTION_CHOICES: &[(&str, &str)] = &[
    ("placement", r#""bottom" | "middle" | "top""#),
    ("align", r#""left" | "center" | "right""#),
    ("textCase", r#""original" | "upper" | "lower""#),
    ("wordAnimation", r#""none" | "pop" | "fade""#),
    ("preset", r#"CaptionPreset | "custom""#),
];

/// `interface CaptionStyle`: every key of the caption engine's default
/// style, typed from its value (colours as Color), defaults in JSDoc.
fn caption_style() -> String {
    let mut out = String::from(
        "/** Caption style overrides (with or without a preset); defaults shown. */\ninterface CaptionStyle {\n",
    );
    for (key, value) in caption_styles()["default"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let value = &match key.as_str() {
            "font" => Value::from(pm_text::new_text::family()),
            _ => value.clone(),
        };
        let ty = CAPTION_CHOICES
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, t)| (*t).to_owned())
            .unwrap_or_else(|| match value {
                Value::Bool(_) => "boolean".into(),
                Value::Number(_) => "number".into(),
                Value::String(s) if s.starts_with('#') => "Color".into(),
                _ => "string".into(),
            });
        let _ = writeln!(out, "  /** default {value} */\n  {key}?: {ty};");
    }
    out.push_str(
        "  /** Blur of a soft dark shadow under the words, px; default 0 (none). captions.place and generate add one where the picture behind is too light or busy for the text. */\n  shadow?: number;\n  /** Opacity of a dark plate behind the block, percent; default 0 (none). Added where even a shadow would not make the text readable. */\n  backplate?: number;\n",
    );
    out.push('}');
    out
}

/// The caption presets' own descriptions (the Captions panel shows them).
fn caption_look(id: &str) -> String {
    caption_styles()["presets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["id"] == id)
        .and_then(|p| p["description"].as_str())
        .unwrap_or("")
        .to_owned()
}
