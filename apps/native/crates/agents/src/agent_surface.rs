//! The Powermove tools every agent sees, in one table. MCP agents (in-app
//! Claude Code and Codex, external MCP clients) see the MCP names. The in-process
//! runtime groups the same tools by tool and op. Its tool list and
//! `pm_mcp`'s `AGENT_TOOLS` both come from here, so the two can't
//! drift. Every other Powermove ability (editing, media, exports, panels,
//! extensions, the Store) is a `pm` call inside one type-checked script: one
//! Undo step that rolls back as a whole when it fails.

/// Mapping from an MCP tool to the in-process runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aero {
    /// The grouped tool and op, which run the same tool body.
    Op(&'static str, &'static str),
    /// Why this tool has no direct equivalent.
    Without(&'static str),
}

use Aero::{Op, Without};

const PROJECT_CHOICE: &str = "this turn is limited to the attached project. The user chooses, creates and packages projects";
const PROVIDER_THREADS: &str =
    "the in-process runtime uses the agent tool for sub-agents";

/// Each MCP tool and its in-process counterpart, starting with `run_script`.
pub const MCP: &[(&str, Aero)] = &[
    ("run_script", Op("script", "run")),
    // Seeing tools a script can't replace.
    ("render_frames", Op("look", "frames")),
    ("capture_panel", Op("look", "panel")),
    ("render_effect_lab", Op("look", "effect_lab")),
    // Session and project lifecycle.
    (
        "start_session",
        Without("the harness opens the session on the attached project"),
    ),
    (
        "finish_session",
        Without("the harness ends the session; each script is already one Undo step"),
    ),
    ("rollback_changes", Op("undo", "session")),
    ("list_projects", Without(PROJECT_CHOICE)),
    ("create_project", Without(PROJECT_CHOICE)),
    ("open_project", Without(PROJECT_CHOICE)),
    ("manage_project", Without(PROJECT_CHOICE)),
    (
        "save_project",
        Without("the user saves the project. Edits stay in Undo"),
    ),
    // Background export polling.
    ("export_status", Op("export", "status")),
    // Threads and delegation.
    ("orchestrator_capabilities", Without(PROVIDER_THREADS)),
    ("delegate_task", Without(PROVIDER_THREADS)),
    ("task_status", Without(PROVIDER_THREADS)),
    ("task_cancel", Without(PROVIDER_THREADS)),
    ("task_send", Without(PROVIDER_THREADS)),
    ("thread_launch", Without(PROVIDER_THREADS)),
    ("thread_list", Without(PROVIDER_THREADS)),
    ("thread_read", Without(PROVIDER_THREADS)),
    ("thread_send", Without(PROVIDER_THREADS)),
    ("thread_watch", Without(PROVIDER_THREADS)),
    ("thread_unwatch", Without(PROVIDER_THREADS)),
    ("thread_cancel", Without(PROVIDER_THREADS)),
    (
        "publish_visual_reply",
        Without("the Agent panel displays captures automatically"),
    ),
];

/// In-process ops with no MCP equivalent, as (tool, op or "*" for every op,
/// what an MCP agent uses instead). None of them edits the project.
pub const AERO_OWN: &[(&str, &str, &str)] = &[
    ("script", "types", "run_script's types argument"),
    (
        "look",
        "view",
        "MCP results carry images inline. The in-process runtime returns handles",
    ),
    (
        "docs",
        "*",
        "run_script's types and the api/ pack beside the extension staging folder",
    ),
    (
        "files",
        "*",
        "its own file tools in start_session's stagingDirectory (check compiles a staged package as publish does)",
    ),
    (
        "undo",
        "extension",
        "extension History (revert a published change set with approval)",
    ),
    ("plan", "*", "its own plan tool (TodoWrite, update_plan)"),
    ("review", "*", "its own sub-agent"),
];

/// The MCP tools an agent sees besides `run_script`.
pub const AGENT_TOOLS: [&str; MCP.len() - 1] = {
    let mut out = [""; MCP.len() - 1];
    let mut at = 1;
    while at < MCP.len() {
        out[at - 1] = MCP[at].0;
        at += 1;
    }
    out
};

/// Whether the model may call this op directly. Other supported ops run
/// only through a script's `pm` call.
pub fn aero_lists(tool: &str, op: &str) -> bool {
    MCP.iter()
        .any(|(_, aero)| matches!(aero, Op(t, o) if *t == tool && *o == op))
        || AERO_OWN
            .iter()
            .any(|(t, o, _)| *t == tool && (*o == "*" || *o == op))
}

/// In-process tools, in the order the model sees them.
pub fn aero_tools() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = vec![];
    let ops = MCP
        .iter()
        .filter_map(|(_, aero)| match aero {
            Op(tool, _) => Some(*tool),
            Without(_) => None,
        })
        .chain(AERO_OWN.iter().map(|(tool, _, _)| *tool));
    for tool in ops {
        if !out.contains(&tool) {
            out.push(tool);
        }
    }
    out
}

/// The ops of `tool` the model may call ("*" for every op).
pub fn aero_ops(tool: &str) -> Vec<&'static str> {
    MCP.iter()
        .filter_map(|(_, aero)| match aero {
            Op(t, op) if *t == tool => Some(*op),
            _ => None,
        })
        .chain(
            AERO_OWN
                .iter()
                .filter(|(t, _, _)| *t == tool)
                .map(|(_, op, _)| *op),
        )
        .collect()
}

/// The response when the model calls an op that runs only inside a
/// script (an older thread's `edit`, `export video`, a panel or extension op).
pub fn script_only(tool: &str, op: &str) -> String {
    let name = if op.is_empty() {
        tool.to_owned()
    } else {
        format!("{tool} {op}")
    };
    format!(
        "There is no {name} tool here. Every edit, import, export, panel and extension change is one TypeScript script against pm (script op run), one Undo step that rolls back if it fails. script op types lists the pm functions."
    )
}
