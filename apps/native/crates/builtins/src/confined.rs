//! A Store v4 extension's engine calls, named exactly as the runtime sees them
//! (`commands.set`, `platform.enqueue/ext.net.fetch`), so its grants can be
//! checked before the call reaches the broker. The names are the `ops` of
//! `packages/registry/src/v4-permissions.json`: the admission refuses any
//! name not listed there, so a call is never named after its namespace.
//!
//! The raw engine channel (`runtime.engine`) is the only way out of the
//! confined helper, and every call on it passes here: extension code that
//! forges a call reaches nothing the API itself could not.
use pm_runtime_v8::{Error, Result};
use pm_surface::host_api::HostRequest;
use serde_json::Value;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

/// Whether a Store extension may make an engine call: an error is its refusal.
pub type StoreAdmission = std::sync::Arc<dyn Fn(&str) -> Result<()> + Send + Sync>;

/// An extension's own commands and tools, as the app names them.
pub const V4_COMMAND: &str = "extension.v4:";
pub const V4_TOOL: &str = "extension.v4tool:";

/// The app commands `workspace.runCommand` may run confined (with
/// `project:write`): each edits the open project, undoably, and opens nothing.
/// Anything else, another extension's commands included, needs full access.
pub const EDIT_COMMANDS: &[&str] = &[
    "undo",
    "redo",
    "delete",
    "rippleDelete",
    "duplicate",
    "split",
    "bringForward",
    "bringToFront",
    "sendBackward",
    "sendToBack",
    "groupLayers",
    "ungroupLayers",
    "lockSelectedLayers",
    "unlockAllLayers",
    "reverseLayers",
    "centerAnchor",
    "easyEase",
    "easyEaseIn",
    "easyEaseOut",
    "freezeFrame",
    "moveLayerIn",
    "moveLayerInToStart",
    "moveLayerOut",
    "moveLayerOutToEnd",
    "nudgeKeyframes",
    "nudgeLayerTime",
    "nudgeSelection",
    "rippleTrimIn",
    "rippleTrimOut",
    "trimIn",
    "trimOut",
    "extendEdit",
    "slideLayer",
    "slipLayers",
    "timeline.addKeyframe",
    "timeline.toggleHold",
    "addDefaultTransition",
    "newNull",
    "newSolid",
    "newAdjustment",
    "newCamera",
    "newShape",
    "selectAll",
    "deselect",
    "selectNextLayer",
    "selectPreviousLayer",
    "workIn",
    "workOut",
    "workspaceSetLayout",
];

/// The app's own tools `workspace.setTool` may pick confined.
const TOOLS: &[&str] = &[
    "toolSelect",
    "toolAnchor",
    "toolShape",
    "toolPen",
    "toolText",
    "toolComment",
    "toolHand",
    "toolZoom",
    "toolRotate",
    "toolEditPoints",
    "toolBend",
    "toolCut",
    "toolRazor",
];

/// Generous ceilings no ordinary panel comes near: a panel animating at
/// 120 Hz commits 120 times a second. A Store extension past one is refused
/// that call; the next second it may go on.
pub const COMMITS_PER_SECOND: u32 = 480;
/// A 16 MiB tree crosses in about a thousand 16 000-character chunks.
pub const CHUNKS_PER_SECOND: u32 = 4096;
pub const MESSAGES_PER_SECOND: u32 = 120;
/// The largest value `host.setSetting` keeps, as JSON text.
pub const SETTING_BYTES: usize = 256 * 1024;
/// The field names one panel of a Store extension holds at a time.
pub const FIELDS: usize = 4096;

/// The op an engine call is: the operation itself, or for a queued call the
/// call it queues (`platform.enqueue/<operation>`,
/// `host.enqueue/<type>[/<command or action>]`).
pub(crate) fn op(operation: &str, input: &Value) -> Result<String> {
    Ok(match operation {
        "platform.enqueue" => {
            let queued = input["operation"]
                .as_str()
                .ok_or(Error::Invalid("platform operation"))?;
            format!("platform.enqueue/{queued}")
        }
        "host.enqueue" => {
            // Only a well-formed request is named; its type is serde's tag.
            serde_json::from_value::<HostRequest>(input.clone())
                .map_err(|e| Error::Host(e.to_string()))?;
            let queued = &input["operation"];
            let kind = queued["type"].as_str().unwrap_or_default();
            match kind {
                "command" => format!(
                    "host.enqueue/command/{}",
                    queued["command"].as_str().unwrap_or_default()
                ),
                "gesture" => format!(
                    "host.enqueue/gesture/{}",
                    queued["action"].as_str().unwrap_or_default()
                ),
                _ => format!("host.enqueue/{kind}"),
            }
        }
        other => other.to_owned(),
    })
}

/// One Store extension's calls: its grants, then what no grant widens (the
/// commands and tools it may reach, and how fast it may call).
pub(crate) struct Guard {
    id: String,
    admission: StoreAdmission,
    rates: Mutex<Rates>,
}
#[derive(Default)]
struct Rates {
    commits: Rate,
    chunks: Rate,
    messages: Rate,
}
/// Calls in the current one-second window.
#[derive(Default)]
struct Rate {
    since: Option<Instant>,
    count: u32,
}
impl Rate {
    fn take(&mut self, now: Instant, limit: u32, what: &str) -> Result<()> {
        if self
            .since
            .is_none_or(|since| now.duration_since(since) >= Duration::from_secs(1))
        {
            *self = Rate {
                since: Some(now),
                count: 0,
            };
        }
        if self.count >= limit {
            return Err(Error::Host(format!(
                "Too many {what} at once: a Store extension makes at most {limit} a second"
            )));
        }
        self.count += 1;
        Ok(())
    }
}
impl Guard {
    pub(crate) fn new(id: &str, admission: StoreAdmission) -> Self {
        Self {
            id: id.into(),
            admission,
            rates: Mutex::default(),
        }
    }
    pub(crate) fn check(&self, operation: &str, input: &Value) -> Result<()> {
        self.check_at(operation, input, Instant::now())
    }
    fn check_at(&self, operation: &str, input: &Value, now: Instant) -> Result<()> {
        let op = op(operation, input)?;
        (self.admission)(&op)?;
        let mut rates = self.rates.lock().unwrap();
        match op.as_str() {
            "surface.commit" => rates
                .commits
                .take(now, COMMITS_PER_SECOND, "surface commits"),
            "surface.chunk" => {
                rates
                    .chunks
                    .take(now, CHUNKS_PER_SECOND, "surface chunks")?;
                match input["done"] == true {
                    true => rates
                        .commits
                        .take(now, COMMITS_PER_SECOND, "surface commits"),
                    false => Ok(()),
                }
            }
            "platform.enqueue/ext.messages.send" => {
                rates.messages.take(now, MESSAGES_PER_SECOND, "messages")
            }
            "host.enqueue/settings.set" => {
                let bytes = input["operation"]["value"].to_string().len();
                match bytes > SETTING_BYTES {
                    true => Err(Error::Host(format!(
                        "A setting is at most {} KB; this one is {} KB",
                        SETTING_BYTES / 1024,
                        bytes.div_ceil(1024)
                    ))),
                    false => Ok(()),
                }
            }
            "platform.enqueue/ext.workspace.runCommand" => {
                let name = input["input"]["name"].as_str().unwrap_or_default();
                let own = name
                    .strip_prefix(V4_COMMAND)
                    .and_then(|rest| rest.split_once(':'))
                    .is_some_and(|(panel, _)| panel == self.id);
                match own || EDIT_COMMANDS.contains(&name) {
                    true => Ok(()),
                    false => Err(Error::Host(
                        "Without full access, an extension runs only editing commands and its own."
                            .into(),
                    )),
                }
            }
            "platform.enqueue/ext.workspace.setTool" => {
                let tool = input["input"]["tool"].as_str().unwrap_or_default();
                // A bare id is one of the extension's own tools (the app
                // names it under the extension).
                let allowed = match tool.strip_prefix(V4_TOOL) {
                    Some(rest) => rest
                        .split_once(':')
                        .is_some_and(|(panel, _)| panel == self.id),
                    None => !tool.starts_with("tool") || TOOLS.contains(&tool),
                };
                match allowed {
                    true => Ok(()),
                    false => Err(Error::Host(
                        "Without full access, an extension picks only the app’s tools and its own."
                            .into(),
                    )),
                }
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    fn host_request(operation: Value) -> Value {
        json!({"version":1,"realm":"r","generation":1,"project":"p","requestId":1,
            "expectedRevision":0,"expectedStateRevision":null,"operation":operation})
    }
    fn platform(operation: &str, input: Value) -> Value {
        json!({"operation":operation,"input":input})
    }

    #[test]
    fn engine_calls_are_named_exactly() {
        let named = |operation: &str, input: Value| op(operation, &input).unwrap();
        assert_eq!(named("surface.commit", json!({})), "surface.commit");
        assert_eq!(named("commands.set", json!([])), "commands.set");
        assert_eq!(named("fetch", json!({})), "fetch");
        // An unknown name stays itself: the table, not this, refuses it.
        assert_eq!(named("agent.snapshot", json!({})), "agent.snapshot");
        let queued = |operation: &str| named("platform.enqueue", platform(operation, json!({})));
        assert_eq!(queued("ext.net.fetch"), "platform.enqueue/ext.net.fetch");
        assert_eq!(queued("activatePanel"), "platform.enqueue/activatePanel");
        assert_eq!(
            queued("timeline.effect"),
            "platform.enqueue/timeline.effect"
        );
        assert_eq!(
            queued("ext.workspace.delete"),
            "platform.enqueue/ext.workspace.delete"
        );
        assert!(op("platform.enqueue", &json!({"input":{}})).is_err());
        let host = |operation: Value| named("host.enqueue", host_request(operation));
        assert_eq!(
            host(json!({"type":"query","query":"project","channels":null,"time":null})),
            "host.enqueue/query"
        );
        assert_eq!(
            host(json!({"type":"edit","label":"Nudge","commands":[]})),
            "host.enqueue/edit"
        );
        assert_eq!(
            host(json!({"type":"gesture","action":"begin","label":"Drag"})),
            "host.enqueue/gesture/begin"
        );
        assert_eq!(
            host(json!({"type":"command","command":"selection.set","args":{}})),
            "host.enqueue/command/selection.set"
        );
        assert_eq!(
            host(json!({"type":"settings.set","key":"k","value":1})),
            "host.enqueue/settings.set"
        );
        assert!(op("host.enqueue", &json!({"operation":{"type":"nope"}})).is_err());
    }

    fn open_guard() -> Guard {
        Guard::new("tally", Arc::new(|_: &str| Ok(())))
    }
    fn run_command(name: &str) -> Value {
        platform("ext.workspace.runCommand", json!({"name":name,"args":[]}))
    }

    /// `project:write` edits the project: it never reaches another
    /// extension's code or an app command that is not an edit.
    #[test]
    fn project_write_runs_only_edits_and_its_own_commands() {
        let guard = open_guard();
        let check = |name: &str| guard.check("platform.enqueue", &run_command(name));
        check("undo").unwrap();
        check("split").unwrap();
        check("workspaceSetLayout").unwrap();
        check("extension.v4:tally:reset").unwrap();
        for name in [
            "extension.v4:other:reset",
            "extension.v4:tally",
            "extension.command:other.run",
            "extension.v4menubar:other:x",
            "export",
            "settings",
            "save",
            "quit",
            "contextPaste",
            "panel:show:agent",
        ] {
            let refused = check(name).unwrap_err().to_string();
            assert!(refused.contains("Without full access"), "{name}: {refused}");
        }
    }

    #[test]
    fn set_tool_picks_app_tools_and_its_own() {
        let guard = open_guard();
        let check = |tool: Value| {
            guard.check(
                "platform.enqueue",
                &platform("ext.workspace.setTool", json!({ "tool": tool })),
            )
        };
        for tool in [
            json!(null),
            json!(""),
            json!("toolPen"),
            json!("lasso"),
            json!("extension.v4tool:tally:lasso"),
        ] {
            check(tool.clone()).unwrap_or_else(|e| panic!("{tool}: {e}"));
        }
        for tool in ["toolbar", "toolDefaults", "extension.v4tool:other:lasso"] {
            assert!(check(json!(tool)).is_err(), "{tool}");
        }
    }

    #[test]
    fn a_refused_op_never_reaches_its_checks() {
        let guard = Guard::new(
            "tally",
            Arc::new(|op: &str| Err(Error::Host(format!("{op} refused")))),
        );
        let refused = guard
            .check("platform.enqueue", &run_command("undo"))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("platform.enqueue/ext.workspace.runCommand refused"));
    }

    #[test]
    fn rates_and_setting_size_are_capped_per_extension() {
        let guard = open_guard();
        let now = Instant::now();
        let commit = json!({});
        for _ in 0..COMMITS_PER_SECOND {
            guard.check_at("surface.commit", &commit, now).unwrap();
        }
        let refused = guard
            .check_at("surface.commit", &commit, now)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Too many surface commits"), "{refused}");
        // A finished chunked commit counts as a commit; its parts as chunks.
        let last = json!({"index":0,"text":"{}","done":true});
        assert!(guard.check_at("surface.chunk", &last, now).is_err());
        let part = json!({"index":0,"text":"{","done":false});
        guard.check_at("surface.chunk", &part, now).unwrap();
        // The next second starts over.
        let later = now + Duration::from_secs(1);
        guard.check_at("surface.commit", &commit, later).unwrap();
        guard.check_at("surface.chunk", &last, later).unwrap();
        for _ in 1..CHUNKS_PER_SECOND {
            guard.check_at("surface.chunk", &part, later).unwrap();
        }
        assert!(guard.check_at("surface.chunk", &part, later).is_err());

        let message = platform("ext.messages.send", json!({"channel":"c","data":1}));
        for _ in 0..MESSAGES_PER_SECOND {
            guard.check_at("platform.enqueue", &message, now).unwrap();
        }
        let refused = guard
            .check_at("platform.enqueue", &message, now)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Too many messages"), "{refused}");
        // Another extension has its own budget.
        let other = Guard::new("other", Arc::new(|_: &str| Ok(())));
        other.check_at("platform.enqueue", &message, now).unwrap();
        other.check_at("surface.commit", &commit, now).unwrap();

        let setting =
            |value: Value| host_request(json!({"type":"settings.set","key":"k","value":value}));
        guard
            .check(
                "host.enqueue",
                &setting(json!("x".repeat(SETTING_BYTES - 2))),
            )
            .unwrap();
        let refused = guard
            .check("host.enqueue", &setting(json!("x".repeat(SETTING_BYTES))))
            .unwrap_err()
            .to_string();
        assert!(refused.contains("A setting is at most 256 KB"), "{refused}");
    }
}
