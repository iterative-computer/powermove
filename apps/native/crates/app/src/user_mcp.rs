//! Settings › Agents › Use My MCP Servers (off by default): the profile's
//! switch, which every agent run reads at launch, and how many MCP servers
//! Codex and Claude Code list, for the row's subtitle.
use gpui::{App, AsyncApp, Global};
use pm_kernel::state::StateSnapshot;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) const KEY: &str = "agentUserMcpServers";

#[derive(Default)]
struct UserMcp {
    on: Arc<AtomicBool>,
    found: Value,
    counting: bool,
}
impl Global for UserMcp {}

/// The switch, shared with every agent environment.
pub(crate) fn switch(cx: &mut App) -> Arc<AtomicBool> {
    cx.default_global::<UserMcp>().on.clone()
}

/// Applies the profile's switch. Called at launch and on every state change;
/// the servers are counted at launch and again each time it changes.
pub(crate) fn follow(state: &StateSnapshot, cx: &mut App) {
    let on = state.settings.get(KEY) == Some(&pm_model::Value::Bool(true));
    let mcp = cx.default_global::<UserMcp>();
    let changed = mcp.on.swap(on, Ordering::AcqRel) != on;
    if mcp.counting || (!changed && !mcp.found.is_null()) {
        return;
    }
    mcp.counting = true;
    let vars = std::env::vars().collect::<BTreeMap<_, _>>();
    let task = cx
        .background_executor()
        .spawn(async move { pm_agents::user_mcp::found(&vars) });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (codex, claude) = task.await;
        cx.update(|cx| {
            let mcp = cx.global_mut::<UserMcp>();
            mcp.found = json!({"codex":codex,"claude":claude});
            mcp.counting = false;
            cx.defer(|cx| {
                for editor in crate::entry::editors(cx) {
                    editor.update(cx, |c, cx| c.update_builtins(cx));
                }
            });
        });
    })
    .detach();
}

/// Settings › Agents reads this through the built-in facts.
pub(crate) fn fact(cx: &App) -> Value {
    cx.try_global::<UserMcp>()
        .map_or(Value::Null, |mcp| mcp.found.clone())
}
