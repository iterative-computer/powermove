//! Audio effect definitions: the parameters of the effects a layer's
//! `audioFx` chain and a composition's master `audioFx` chain hold
//! (`pm_audio::fx` processes them). Same [`Definition`] shape as picture
//! effects, so the inspector, keyframes and the agent API read them the
//! same way; `frag` is empty and the metadata carries `"audio": true`.
//!
//! Every effect has `mix` (dry/wet, percent). Frequencies are Hz, levels
//! dB, times milliseconds.
use crate::{Definition, Parameter};
use serde_json::{Value, json};

pub const EQ: &str = "audio.eq";
pub const COMPRESSOR: &str = "audio.compressor";
pub const GATE: &str = "audio.gate";
pub const EXPANDER: &str = "audio.expander";
pub const DEESSER: &str = "audio.deesser";
pub const LIMITER: &str = "audio.limiter";
pub const DEHUM: &str = "audio.dehum";
pub const DEPLOSIVE: &str = "audio.deplosive";
pub const DECLICK: &str = "audio.declick";
pub const REVERB: &str = "audio.reverb";
pub const CHANNEL: &str = "audio.channel";
pub const VOICE: &str = "audio.voice";

fn param(v: Value) -> Parameter {
    serde_json::from_value(v).expect("an audio effect parameter")
}

fn number(key: &str, label: &str, def: f64, range: [f64; 2], step: f64, unit: &str) -> Parameter {
    param(json!({
        "k": key, "label": label, "def": def, "min": range[0], "max": range[1],
        "step": step, "unit": unit, "advanced": false,
    }))
}

/// A frequency, edited on a log scale.
fn freq(key: &str, label: &str, def: f64, range: [f64; 2]) -> Parameter {
    param(json!({
        "k": key, "label": label, "def": def, "min": range[0], "max": range[1],
        "step": 1, "unit": "Hz", "scale": "log", "advanced": false,
    }))
}

fn toggle(key: &str, label: &str, def: bool) -> Parameter {
    param(json!({"k": key, "label": label, "type": "toggle", "def": def, "advanced": false}))
}

fn choice(key: &str, label: &str, def: f64, options: &[(f64, &str)]) -> Parameter {
    let options: Vec<Value> = options
        .iter()
        .map(|(v, label)| json!({"v": v, "label": label}))
        .collect();
    let (min, max) = options
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), o| {
            let v = o["v"].as_f64().unwrap_or(0.);
            (lo.min(v), hi.max(v))
        });
    param(json!({
        "k": key, "label": label, "def": def, "min": min, "max": max, "step": 1,
        "unit": "", "advanced": false, "options": options,
    }))
}

fn mix(def: f64) -> Parameter {
    number("mix", "Mix", def, [0., 100.], 1., "%")
}

fn definition(id: &str, label: &str, group: &str, mut params: Vec<Parameter>, mix_default: Option<f64>) -> Definition {
    if let Some(m) = mix_default {
        params.push(mix(m));
    }
    let mut metadata = serde_json::Map::new();
    metadata.insert("version".into(), json!(1));
    metadata.insert("audio".into(), json!(true));
    metadata.insert("audioGroup".into(), json!(group));
    Definition {
        id: id.into(),
        label: label.into(),
        group: Some("Audio".into()),
        params,
        frag: String::new(),
        metadata,
    }
}

const SLOPES: &[(f64, &str)] = &[(0., "12 dB/oct"), (1., "24 dB/oct"), (2., "48 dB/oct")];

/// The parametric EQ: high pass, low shelf, four bells, high shelf, low pass.
pub fn eq() -> Definition {
    let mut params = vec![
        toggle("hpOn", "High Pass", false),
        freq("hpFreq", "High Pass Frequency", 80., [20., 2000.]),
        choice("hpSlope", "High Pass Slope", 0., SLOPES),
        toggle("lsOn", "Low Shelf", false),
        freq("lsFreq", "Low Shelf Frequency", 120., [20., 2000.]),
        number("lsGain", "Low Shelf Gain", 0., [-24., 24.], 0.1, "dB"),
    ];
    for (i, f) in [250., 1000., 3000., 6000.].into_iter().enumerate() {
        let n = i + 1;
        params.push(toggle(&format!("b{n}On"), &format!("Band {n}"), false));
        params.push(freq(&format!("b{n}Freq"), &format!("Band {n} Frequency"), f, [20., 20000.]));
        params.push(number(&format!("b{n}Gain"), &format!("Band {n} Gain"), 0., [-24., 24.], 0.1, "dB"));
        params.push(number(&format!("b{n}Q"), &format!("Band {n} Q"), 1., [0.1, 18.], 0.01, ""));
    }
    params.extend([
        toggle("hsOn", "High Shelf", false),
        freq("hsFreq", "High Shelf Frequency", 8000., [500., 20000.]),
        number("hsGain", "High Shelf Gain", 0., [-24., 24.], 0.1, "dB"),
        toggle("lpOn", "Low Pass", false),
        freq("lpFreq", "Low Pass Frequency", 18000., [500., 20000.]),
        choice("lpSlope", "Low Pass Slope", 0., SLOPES),
        number("output", "Output", 0., [-24., 24.], 0.1, "dB"),
    ]);
    definition(EQ, "Parametric EQ", "EQ", params, Some(100.))
}

pub fn compressor() -> Definition {
    definition(
        COMPRESSOR,
        "Compressor",
        "Dynamics",
        vec![
            number("threshold", "Threshold", -18., [-60., 0.], 0.1, "dB"),
            number("ratio", "Ratio", 3., [1., 20.], 0.1, ":1"),
            number("knee", "Knee", 6., [0., 24.], 0.1, "dB"),
            number("attack", "Attack", 10., [0.1, 200.], 0.1, "ms"),
            number("release", "Release", 150., [10., 2000.], 1., "ms"),
            number("makeup", "Makeup", 0., [-12., 24.], 0.1, "dB"),
            param(json!({"k": "sidechain", "label": "Sidechain", "type": "layer", "def": "", "advanced": false})),
            freq("sidechainHp", "Sidechain High Pass", 20., [20., 1000.]),
        ],
        Some(100.),
    )
}

fn gate_params(threshold: f64, range: f64, ratio: f64, release: f64) -> Vec<Parameter> {
    vec![
        number("threshold", "Threshold", threshold, [-90., 0.], 0.1, "dB"),
        number("range", "Range", range, [0., 90.], 0.1, "dB"),
        number("ratio", "Ratio", ratio, [1., 20.], 0.1, ":1"),
        number("attack", "Attack", 1., [0.05, 50.], 0.05, "ms"),
        number("hold", "Hold", 40., [0., 500.], 1., "ms"),
        number("release", "Release", release, [5., 2000.], 1., "ms"),
    ]
}

pub fn gate() -> Definition {
    definition(GATE, "Noise Gate", "Dynamics", gate_params(-50., 40., 20., 120.), Some(100.))
}

pub fn expander() -> Definition {
    definition(EXPANDER, "Expander", "Dynamics", gate_params(-45., 15., 2., 200.), Some(100.))
}

pub fn deesser() -> Definition {
    definition(
        DEESSER,
        "De-esser",
        "Repair",
        vec![
            freq("frequency", "Frequency", 5500., [2000., 12000.]),
            number("threshold", "Threshold", -32., [-60., 0.], 0.1, "dB"),
            number("reduction", "Max Reduction", 8., [0., 24.], 0.1, "dB"),
        ],
        Some(100.),
    )
}

pub fn limiter() -> Definition {
    definition(
        LIMITER,
        "Limiter",
        "Dynamics",
        vec![
            number("input", "Input Gain", 0., [0., 24.], 0.1, "dB"),
            number("ceiling", "Ceiling", -1., [-24., 0.], 0.1, "dB"),
            number("release", "Release", 80., [10., 1000.], 1., "ms"),
        ],
        None,
    )
}

pub fn dehum() -> Definition {
    definition(
        DEHUM,
        "De-hum",
        "Repair",
        vec![
            choice("frequency", "Mains Frequency", 60., &[(50., "50 Hz"), (60., "60 Hz")]),
            number("harmonics", "Harmonics", 4., [1., 8.], 1., ""),
            number("reduction", "Reduction", 30., [0., 60.], 0.1, "dB"),
            number("q", "Q", 30., [5., 100.], 0.1, ""),
        ],
        Some(100.),
    )
}

pub fn deplosive() -> Definition {
    definition(
        DEPLOSIVE,
        "De-plosive",
        "Repair",
        vec![
            freq("frequency", "Frequency", 150., [60., 400.]),
            number("sensitivity", "Sensitivity", 50., [0., 100.], 1., "%"),
            number("reduction", "Max Reduction", 18., [0., 40.], 0.1, "dB"),
        ],
        Some(100.),
    )
}

pub fn declick() -> Definition {
    definition(
        DECLICK,
        "De-click",
        "Repair",
        vec![number("sensitivity", "Sensitivity", 50., [0., 100.], 1., "%")],
        Some(100.),
    )
}

pub fn reverb() -> Definition {
    definition(
        REVERB,
        "Room Reverb",
        "Space",
        vec![
            number("size", "Room Size", 30., [0., 100.], 1., "%"),
            number("damping", "Damping", 50., [0., 100.], 1., "%"),
            number("predelay", "Pre-delay", 8., [0., 200.], 1., "ms"),
            number("width", "Width", 100., [0., 100.], 1., "%"),
            freq("lowCut", "Low Cut", 120., [20., 1000.]),
        ],
        Some(15.),
    )
}

pub fn channel() -> Definition {
    definition(
        CHANNEL,
        "Channels",
        "Channel",
        vec![
            choice(
                "mode",
                "Mode",
                0.,
                &[(0., "Stereo"), (1., "Mono"), (2., "Swap"), (3., "Left Only"), (4., "Right Only")],
            ),
            number("pan", "Pan", 0., [-100., 100.], 1., ""),
            number("source", "Source Channel", 0., [0., 16.], 1., ""),
        ],
        None,
    )
}

/// Voice enhancement: the clip's speech isolated from noise by the on-device
/// denoiser, its late room reverb trimmed by `dereverb` (off by default: on
/// dry rooms it costs words), blended with the original by `amount`.
pub fn voice() -> Definition {
    definition(
        VOICE,
        "Voice Enhance",
        "Repair",
        vec![
            number("amount", "Amount", 70., [0., 100.], 1., "%"),
            number("dereverb", "De-reverb", 0., [0., 100.], 1., "%"),
        ],
        None,
    )
}

/// Every audio effect, in menu order.
pub fn definitions() -> Vec<Definition> {
    vec![
        voice(),
        eq(),
        compressor(),
        gate(),
        expander(),
        deesser(),
        limiter(),
        dehum(),
        deplosive(),
        declick(),
        reverb(),
        channel(),
    ]
}

/// One audio effect definition by type id.
pub fn definition_of(id: &str) -> Option<Definition> {
    definitions().into_iter().find(|d| d.id == id)
}

/// Whether a definition belongs to the audio chain.
pub fn is_audio(d: &Definition) -> bool {
    d.metadata.get("audio").and_then(Value::as_bool) == Some(true)
}
