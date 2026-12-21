//! A Store v4 extension's engine calls, named as the API member its code
//! called (`net.fetch`, `host.edit`, `commands`), so its grants can be checked
//! before the call reaches the broker. The names are those of
//! `packages/registry/src/v4-permissions.json`.
use pm_runtime_v8::{Error, Result};
use pm_surface::host_api::{HostOperation, HostRequest};
use serde_json::Value;

/// Whether a Store extension may call an API member: an error is its refusal.
pub type StoreAdmission = std::sync::Arc<dyn Fn(&str) -> Result<()> + Send + Sync>;

/// The member an engine call serves; `None` for the plumbing every surface
/// needs (its identity, frames and replies). An operation the API does not
/// make names itself, which no grant covers.
pub(crate) fn member(operation: &str, input: &Value) -> Result<Option<String>> {
    let namespace = match operation {
        "identity"
        | "extension.activationFailed"
        | "report"
        | "tokens.row"
        | "surface.commit"
        | "surface.chunk"
        | "host.poll"
        | "host.publications"
        | "host.retire"
        | "platform.poll" => return Ok(None),
        "host.enqueue" => return host(input).map(Some),
        "platform.enqueue" => return platform(input).map(Some),
        "fetch" => "net.fetch",
        "commands.set" => "commands",
        "themes.set" | "themes.activate" => "themes",
        "toolbar.requireDeclaration"
        | "toolbar.declare"
        | "toolbar.set"
        | "toolbar.modify.set"
        | "toolbar.addMenu.set" => "toolbar",
        "statusBar.set" | "statusBar.modify.set" => "statusBar",
        "panelHeader.set" | "panelHeader.modify.set" => "panelHeader",
        "menuBar.set" => "menuBar",
        "tools.set" => "tools",
        "slot.validate" | "slot.commit" | "slot.clear" => "slots",
        "events.subscribe" => "events",
        "effects.set" | "fields.register" => "effects",
        "transitions.set" => "transitions",
        "layers.set" => "layers",
        "overlay.commit" | "overlay.clear" => "overlays",
        "timeline.chrome" | "timeline.painted" => "timeline",
        "ui.surfaces" => "ui",
        "platform.activatePanel" | "platform.focus" | "platform.announce" => "workspace",
        "platform.contextMenu" | "platform.effectMenu" => "menus",
        other => other,
    };
    Ok(Some(namespace.to_owned()))
}

fn host(input: &Value) -> Result<String> {
    let request: HostRequest =
        serde_json::from_value(input.clone()).map_err(|e| Error::Host(e.to_string()))?;
    Ok(match request.operation {
        HostOperation::Query { .. }
        | HostOperation::RegisterBinding { .. }
        | HostOperation::DisposeBinding { .. } => "host.query".into(),
        HostOperation::Subscribe { .. } | HostOperation::Unsubscribe { .. } => {
            "host.subscribe".into()
        }
        HostOperation::Command { command, .. } => match command.as_str() {
            "media.waveform" => "host.waveform".into(),
            "selection.set" => "host.select".into(),
            _ => "host.command".into(),
        },
        HostOperation::Edit { .. } => "host.edit".into(),
        HostOperation::Gesture { action, .. } => format!("host.{action}Gesture"),
        HostOperation::GetSetting { .. } => "host.getSetting".into(),
        HostOperation::SetSetting { .. } => "host.setSetting".into(),
    })
}

fn platform(input: &Value) -> Result<String> {
    let operation = input["operation"]
        .as_str()
        .ok_or(Error::Invalid("platform operation"))?;
    Ok(match operation {
        "activatePanel" => "workspace".into(),
        "contextMenu" => "menus".into(),
        "ext.workspace.runCommand" if input["input"]["name"] == "workspaceSetLayout" => {
            "workspace.setLayout".into()
        }
        other => other.strip_prefix("ext.").unwrap_or(other).into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host_request(operation: Value) -> Value {
        json!({"version":1,"realm":"r","generation":1,"project":"p","requestId":1,
            "expectedRevision":0,"expectedStateRevision":null,"operation":operation})
    }

    #[test]
    fn engine_calls_name_the_member_their_api_call_was() {
        let named = |operation: &str, input: Value| member(operation, &input).unwrap();
        assert_eq!(named("surface.commit", json!({})), None);
        assert_eq!(named("host.poll", json!(1)), None);
        assert_eq!(
            named("commands.set", json!([])).as_deref(),
            Some("commands")
        );
        assert_eq!(named("fetch", json!({})).as_deref(), Some("net.fetch"));
        let platform = |operation: &str, input: Value| {
            named(
                "platform.enqueue",
                json!({"operation":operation,"input":input}),
            )
        };
        assert_eq!(
            platform("ext.net.fetch", json!({})).as_deref(),
            Some("net.fetch")
        );
        assert_eq!(
            platform("ext.fs.readText", json!({})).as_deref(),
            Some("fs.readText")
        );
        assert_eq!(
            platform("activatePanel", json!("x")).as_deref(),
            Some("workspace")
        );
        assert_eq!(
            platform(
                "ext.workspace.runCommand",
                json!({"name":"workspaceSetLayout"})
            )
            .as_deref(),
            Some("workspace.setLayout")
        );
        assert_eq!(
            platform("ext.workspace.runCommand", json!({"name":"export"})).as_deref(),
            Some("workspace.runCommand")
        );
        // Built-in panels' own routes name themselves: no grant covers them.
        assert_eq!(
            platform("agent.open", json!({})).as_deref(),
            Some("agent.open")
        );
        assert_eq!(
            named("agent.snapshot", json!({})).as_deref(),
            Some("agent.snapshot")
        );
        let host = |operation: Value| named("host.enqueue", host_request(operation));
        assert_eq!(
            host(json!({"type":"query","query":"project","channels":null,"time":null})).as_deref(),
            Some("host.query")
        );
        assert_eq!(
            host(json!({"type":"edit","label":"Nudge","commands":[]})).as_deref(),
            Some("host.edit")
        );
        assert_eq!(
            host(json!({"type":"gesture","action":"begin","label":"Drag"})).as_deref(),
            Some("host.beginGesture")
        );
        assert_eq!(
            host(json!({"type":"command","command":"selection.set","args":{}})).as_deref(),
            Some("host.select")
        );
        assert_eq!(
            host(json!({"type":"command","command":"panel.project","args":{}})).as_deref(),
            Some("host.command")
        );
        assert!(member("host.enqueue", &json!({"operation":{"type":"nope"}})).is_err());
    }
}
