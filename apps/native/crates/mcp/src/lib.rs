//! Agent-native access without GPUI, Electron, Node or a JS runtime.
//!
//! `Automation` owns a single `pm_kernel::Kernel` on a worker. Embedders that
//! already own a kernel actor use `ActorAutomation` (async, no second writer).
//! Missing actor operations are explicit integration requirements; see mcp.md.
pub mod app_host;
pub mod aero_rpc;
pub mod automation;
pub mod catalog;
pub mod commands;
mod comments;
mod vector_commands;
pub mod coedit;
pub mod color_measure;
pub mod completion;
pub mod control_plane;
pub mod interface_tree;
pub mod live;
pub mod creative;
pub mod cut_review;
pub mod effect;
pub mod effect_lab;
pub mod export_jobs;
pub mod extension_lock;
pub mod extensions;
pub mod inspection;
pub mod integrity;
pub mod join_card;
pub mod media;
pub mod media_tools;
pub mod memory;
mod pages;
pub mod overwrite;
pub mod panel_lease;
pub mod pro_edit;
pub mod project_extensions;
mod recovery;
pub use recovery::utc;
pub mod presence;
pub mod registration;
pub mod registration_cli;
pub mod scene3d;
pub mod script;
pub mod services;
pub mod session;
pub mod sharing;
pub mod store;
pub mod strips;
pub mod structure;
pub mod transport;
mod validation;
pub mod video;
pub mod views;
pub mod watch;

pub use automation::{
    ActorAutomation, Automation, AutomationEvent, CaptureRequest, EngineHook, ProjectView,
    SurfaceHook,
};
pub use services::McpServices;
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
    /// A run without a project has no window it may use or capture: every
    /// open one has a project.
    pub fn no_window(message: impl Into<String>) -> Self {
        Self {
            code: "no_window".into(),
            message: message.into(),
            backing: None,
        }
    }
    pub fn is_no_window(&self) -> bool {
        self.code == "no_window"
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
    let keys: Vec<pm_model::JsString> = assets.keys().map(|id| id.as_str().into()).collect();
    arrange(keys, &|id| {
        project[FIELD].get(id.as_str()?).and_then(Value::as_f64)
    })
    .iter()
    .filter_map(|id| assets.get(id.as_str()?))
    .collect()
}

pub(crate) fn model(value: &Value) -> pm_model::Value {
    pm_model::json::parse(&value.to_string()).expect("valid JSON")
}
/// A lone UTF-16 surrogate (valid in a saved project, as in JavaScript) has no
/// serde form; such a string reads as U+FFFD instead of stopping the worker.
pub(crate) fn json_value(value: &pm_model::Value) -> Value {
    match value {
        pm_model::Value::Null => Value::Null,
        pm_model::Value::Bool(b) => Value::Bool(*b),
        pm_model::Value::Number(n) if n.is_finite() => {
            if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n <= (i64::MAX as f64) {
                Value::from(*n as i64)
            } else {
                serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number)
            }
        }
        pm_model::Value::String(s) => match s.as_str() {
            Some(text) => Value::String(text.to_owned()),
            None => Value::String(s.to_string_lossy()),
        },
        pm_model::Value::Array(items) => Value::Array(items.iter().map(json_value).collect()),
        pm_model::Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.to_string_lossy(), json_value(value)))
                .collect(),
        ),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod lone_surrogate_tests {
    #[test]
    fn a_lone_surrogate_reads_as_a_replacement_instead_of_stopping_the_worker() {
        let model = pm_model::json::parse(r#"{"name":"a\ud800b","n":2,"x":0.5}"#).unwrap();
        let json = super::json_value(&model);
        assert_eq!(json["name"], "a\u{fffd}b");
        assert_eq!(json["n"], 2);
        assert_eq!(json["x"], 0.5);
    }
}
