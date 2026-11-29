//! Agent-native access without GPUI, Electron, Node or a JS runtime.
//!
//! `Automation` owns a single `pm_kernel::Kernel` on a worker. Embedders that
//! already own a kernel actor use `ActorAutomation` (async, no second writer).
//! Missing actor operations are explicit integration requirements; see mcp.md.
pub mod aero_rpc;
pub mod app_host;
pub mod automation;
pub mod catalog;
pub mod coedit;
pub mod commands;
pub mod completion;
pub mod creative;
pub mod effect;
pub mod effect_lab;
pub mod export_jobs;
pub mod extensions;
pub mod inspection;
pub mod media;
pub mod media_tools;
pub mod memory;
pub mod memory_admission;
pub mod panel_lease;
pub mod presence;
pub mod pro_edit;
pub mod project_extensions;
mod recovery;
pub mod registration;
pub mod registration_cli;
pub mod scene3d;
pub mod services;
pub mod session;
pub mod store;
pub mod strips;
pub mod transport;
mod validation;
pub mod video;
pub mod views;

pub use automation::{
    ActorAutomation, Automation, AutomationEvent, CaptureRequest, EngineHook, ProjectView,
    SurfaceHook,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use session::McpSession;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Error {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing: Option<String>,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: "invalid_arguments".into(),
            message: message.into(),
            backing: None,
        }
    }
    pub fn unavailable(backing: impl Into<String>) -> Self {
        let backing = backing.into();
        Self {
            code: "not_available_in_this_build".into(),
            message: format!("Not available in this build: {backing}"),
            backing: Some(backing),
        }
    }
    pub fn kernel(e: impl std::fmt::Debug) -> Self {
        Self {
            code: "kernel_error".into(),
            message: format!("{e:?}"),
            backing: Some("pm-kernel".into()),
        }
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            code: "revision_conflict".into(),
            message: message.into(),
            backing: Some("pm-kernel".into()),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self {
            code: "io_error".into(),
            message: e.to_string(),
            backing: None,
        }
    }
}
pub fn success(value: Value) -> Value {
    success_model(&model(&value))
}
/// MCP text contains JSON, whose escapes preserve every JavaScript UTF-16 unit.
pub fn success_model(value: &pm_model::Value) -> Value {
    json!({"content":[{"type":"text","text":pm_model::json::to_canonical_string(value)}],"isError":false})
}
pub fn failure(error: Error) -> Value {
    // The frozen stdio host sends Error.message verbatim. Structured diagnostics
    // stay on dispatch/Result; wrapping them in text changes agent-visible errors.
    json!({"content":[{"type":"text","text":error.message}],"isError":true})
}
/// `Object.values(assets)`: authored order, as the Project panel lists them.
pub(crate) fn assets_in_order(project: &Value) -> Vec<&Value> {
    use pm_kernel::asset_order::{FIELD, arrange};
    let Some(assets) = project["assets"].as_object() else {
        return Vec::new();
    };
    let keys = assets.keys().map(|id| id.as_str().into()).collect();
    arrange(keys, &|id| {
        project[FIELD].get(id.as_str()?).and_then(Value::as_f64)
    })
    .iter()
    .filter_map(|id| assets.get(id.as_str()?))
    .collect()
}

pub(crate) fn model(value: &Value) -> pm_model::Value {
    // `value` is already valid JSON. Build the JavaScript-domain tree directly
    // rather than formatting it and parsing that text back; every serde number
    // is the JSON number as f64, and object order is canonicalized by Map.
    match value {
        Value::Null => pm_model::Value::Null,
        Value::Bool(value) => pm_model::Value::Bool(*value),
        Value::Number(value) => {
            pm_model::Value::Number(value.as_f64().expect("serde_json numbers convert to f64"))
        }
        Value::String(value) => pm_model::Value::String(value.as_str().into()),
        Value::Array(items) => pm_model::Value::Array(items.iter().map(model).collect()),
        Value::Object(map) => pm_model::Value::Object(
            map.iter()
                .map(|(key, value)| (pm_model::JsString::from(key.as_str()), model(value)))
                .collect(),
        ),
    }
}

/// Direct serde projection of an immutable model node. This is the same value
/// as `json_value(&node.to_value())` without first cloning the entire subtree
/// into an owned model value.
pub(crate) fn json_node(node: &pm_model::Node) -> serde_json::Value {
    match node.kind() {
        pm_model::NodeKind::Null => serde_json::Value::Null,
        pm_model::NodeKind::Bool(value) => serde_json::Value::Bool(*value),
        pm_model::NodeKind::Number(n) => json_number(*n),
        pm_model::NodeKind::String(text) => serde_json::Value::String(text.to_string_lossy()),
        pm_model::NodeKind::Array(items) => {
            serde_json::Value::Array(items.iter().map(json_node).collect())
        }
        pm_model::NodeKind::Object(entries) => serde_json::Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.to_string_lossy(), json_node(value)))
                .collect(),
        ),
    }
}

fn json_number(number: f64) -> Value {
    if !number.is_finite() {
        return Value::Null;
    }
    // Canonical JavaScript writes ordinary integers as integer literals, which
    // serde_json then represents as integers. Fast-path exactly that common
    // case; rarer large integers still use the precise textual projection.
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        return if number < 0.0 {
            Value::from(number as i64)
        } else {
            Value::from(number as u64)
        };
    }
    if number.fract() != 0.0 {
        return serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number);
    }
    serde_json::from_str(&pm_model::json::to_canonical_string(
        &pm_model::Value::Number(number),
    ))
    .unwrap_or(Value::Null)
}

/// A lone UTF-16 surrogate (valid in a saved project, as in JavaScript) has no
/// serde form; such a string reads as U+FFFD instead of stopping the worker.
pub(crate) fn json_value(value: &pm_model::Value) -> Value {
    match value {
        pm_model::Value::Null => Value::Null,
        pm_model::Value::Bool(value) => Value::Bool(*value),
        pm_model::Value::Number(number) => json_number(*number),
        pm_model::Value::String(text) => Value::String(text.to_string_lossy()),
        pm_model::Value::Array(items) => Value::Array(items.iter().map(json_value).collect()),
        pm_model::Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.to_string_lossy(), json_value(value)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod lone_surrogate_tests {
    fn reference_lossy_json(value: &pm_model::Value) -> serde_json::Value {
        use pm_model::Value as V;
        use serde_json::Value;
        match value {
            V::Null => Value::Null,
            V::Bool(b) => Value::Bool(*b),
            V::Number(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 => {
                Value::from(*n as i64)
            }
            V::Number(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
            V::String(s) => Value::String(s.to_string_lossy()),
            V::Array(items) => Value::Array(items.iter().map(reference_lossy_json).collect()),
            V::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.to_string_lossy(), reference_lossy_json(v)))
                    .collect(),
            ),
        }
    }

    /// The textual projection `json_value` used before leaf conversion was
    /// direct. Keep its exact numeric and Unicode edge behavior pinned.
    fn reference_json_value(value: &pm_model::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            pm_model::Value::Array(items) => {
                Value::Array(items.iter().map(reference_json_value).collect())
            }
            pm_model::Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| (key.to_string_lossy(), reference_json_value(value)))
                    .collect(),
            ),
            _ => serde_json::from_str(&pm_model::json::to_canonical_string(value))
                .unwrap_or_else(|_| reference_lossy_json(value)),
        }
    }

    #[test]
    fn a_lone_surrogate_reads_as_a_replacement_instead_of_stopping_the_worker() {
        let model = pm_model::json::parse(r#"{"name":"a\ud800b","n":2,"x":0.5}"#).unwrap();
        let json = super::json_value(&model);
        assert_eq!(json["name"], "a\u{fffd}b");
        assert_eq!(json["n"], 2);
        assert_eq!(json["x"], 0.5);
    }

    #[test]
    fn direct_node_projection_matches_indirect_projection() {
        let value = pm_model::json::parse(
            r#"{"text":"emoji 😀","nested":[{"n":1.5,"zero":-0},true,null],"esc":"\u2028"}"#,
        )
        .unwrap();
        let document = pm_model::Document::new(Some(value), 0);
        let node = document.root().unwrap();
        assert_eq!(super::json_node(node), super::json_value(&node.to_value()));
    }

    #[test]
    fn direct_json_projection_matches_the_textual_projection() {
        use pm_model::Value as V;
        let values = [
            V::Null,
            V::Bool(true),
            V::Number(0.0),
            V::Number(-0.0),
            V::Number(1.0),
            V::Number(-1.0),
            V::Number(1.5),
            V::Number(9_007_199_254_740_991.0),
            V::Number(-9_007_199_254_740_991.0),
            V::Number(9_007_199_254_740_992.0),
            V::Number(1e20),
            V::Number(1e21),
            V::Number(5e-7),
            V::Number(f64::INFINITY),
            V::Number(f64::NEG_INFINITY),
            V::Number(f64::NAN),
            V::String("text 😀\u{2028}".into()),
        ];
        for value in &values {
            assert_eq!(
                super::json_value(value),
                reference_json_value(value),
                "{value:?}"
            );
        }
        let lone = pm_model::json::parse(
            r#"{"text":"a\ud800b","values":[0,-0,1.5,9007199254740991,9007199254740992,null,true]}"#,
        )
        .unwrap();
        assert_eq!(super::json_value(&lone), reference_json_value(&lone));
    }

    #[test]
    fn direct_model_conversion_matches_parse_of_serde_json() {
        let input = serde_json::json!({
            "z": [0, -0.0, 1.5, 1e21, u64::MAX, i64::MIN],
            "unicode": "text 😀\u{2028}",
            "nested": {"b": true, "a": null}
        });
        let reference = pm_model::json::parse(&input.to_string()).expect("valid JSON");
        let direct = super::model(&input);
        assert!(direct.identical(&reference));
        assert_eq!(
            pm_model::json::to_canonical_string(&direct),
            pm_model::json::to_canonical_string(&reference)
        );
    }
}
