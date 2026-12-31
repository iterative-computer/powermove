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
/// Exports are a service of their own (`pm-exports`); agents reach it here.
pub use pm_exports::jobs as export_jobs;
pub mod extension_lock;
pub mod extensions;
pub mod held;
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
/// What a call that can't be made says; exports say it the same way.
pub use pm_exports::{Error, Result};
pub(crate) use pm_exports::project::{json_value, model};
use serde_json::{Value, json};
pub use session::McpSession;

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
