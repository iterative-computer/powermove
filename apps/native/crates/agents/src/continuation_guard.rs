//! Bounded anti-early-stop completion guard shared across Codex, Claude, and Aero.
//!
//! Catches two premature-exit failure modes without changing ReadOnly/Editor
//! runs or blocking legitimate questions/delegations:
//! - Case A: agent announces an unexecuted plan with zero writes in the run,
//!   unless the person asked for a read-only answer or the reply asks them
//!   for the go-ahead.
//! - Case B: agent modifies live editor UI without visually inspecting via
//!   `capture_panel({ panelId: "window" })` (or Aero `look({ op: "window" })`).

use crate::protocol::normalized_type;
use serde_json::Value;

/// Maximum automatic continuations per user message.
pub const MAX_AUTO_CONTINUATIONS: u8 = 2;
/// Safety ceiling across steers within a single Run.
pub const MAX_RUN_AUTO_CONTINUATIONS: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolEffect {
    ReadOnly,
    Write,
    UiWrite,
    CapturePanel,
    Delegation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Continuation {
    UnverifiedUiMod,
    AnnouncedPlanNoWrites,
}

impl Continuation {
    pub fn progress(self) -> &'static str {
        match self {
            Self::UnverifiedUiMod => "Verifying live editor UI…",
            Self::AnnouncedPlanNoWrites => "Continuing to execute planned edits…",
        }
    }

    pub fn prompt(self, use_aero_tools: bool) -> &'static str {
        match (self, use_aero_tools) {
            (Self::UnverifiedUiMod, false) => {
                "You modified the Powermove editor UI without visually verifying the result. Do not stop yet. Call `capture_panel({ panelId: \"window\" })` (and `capture_panel` on any other modified surfaces such as `\"toolbar\"`) to inspect the live editor pixels, verify there are no missing/broken/unpolished controls or off-brand accents, finish any remaining requested UI changes, and only then reply."
            }
            (Self::UnverifiedUiMod, true) => {
                "You modified the Powermove editor UI without visually verifying the result. Do not stop yet. Call `look({ op: \"window\" })` (and `look` on any other modified surfaces such as `\"toolbar\"`) to inspect the live editor pixels, verify there are no missing/broken/unpolished controls or off-brand accents, finish any remaining requested UI changes, and only then reply."
            }
            (Self::AnnouncedPlanNoWrites, false) => {
                "You described a plan without executing any edits. Do not stop on a plan or ask to proceed — execute all requested edits now using the available Powermove/file tools, visually verify any UI changes with `capture_panel({ panelId: \"window\" })` (or `render_frames` for composition edits), and only then summarize what you actually completed."
            }
            (Self::AnnouncedPlanNoWrites, true) => {
                "You described a plan without executing any edits. Do not stop on a plan or ask to proceed — execute all requested edits now using the available Powermove/file tools, visually verify any UI changes with `look({ op: \"window\" })` (or `look({ op: \"frames\" })` for composition edits), and only then summarize what you actually completed."
            }
        }
    }
}

pub struct TurnGuardInput<'a> {
    pub enabled: bool,
    pub cancelled: bool,
    pub reported: bool,
    pub has_open_questions: bool,
    pub auto_continuations: u8,
    pub total_auto_continuations: u8,
    pub brief: &'a str,
    /// A turn the host sent on its own (a repair after failed checks): what
    /// it says it will do is never pushed as the person's request.
    pub automated: bool,
    pub reply: &'a str,
    pub wrote_in_turn: bool,
    pub wrote_any_turn: bool,
    pub delegated_in_turn: bool,
    pub unverified_ui_mod: bool,
    pub use_aero_tools: bool,
}

/// Evaluates whether a completed turn should automatically continue.
pub fn evaluate(input: &TurnGuardInput<'_>) -> Option<Continuation> {
    let _ = input.use_aero_tools;
    if !input.enabled
        || input.cancelled
        || input.reported
        || input.has_open_questions
        || input.delegated_in_turn
        || input.auto_continuations >= MAX_AUTO_CONTINUATIONS
        || input.total_auto_continuations >= MAX_RUN_AUTO_CONTINUATIONS
    {
        return None;
    }

    if input.unverified_ui_mod {
        return Some(Continuation::UnverifiedUiMod);
    }

    if !input.wrote_in_turn
        && !input.wrote_any_turn
        && !input.automated
        && !is_automated_followup(input.brief)
        && !is_pure_question_prompt(input.brief)
        && !is_read_only_brief(input.brief)
        && reply_announces_unexecuted_plan(input.reply)
    {
        return Some(Continuation::AnnouncedPlanNoWrites);
    }

    None
}

/// Classifies a completed Codex `item` into its side-effect category.
pub fn classify_codex_item(item: &Value) -> ToolEffect {
    let failed = matches!(
        item["status"].as_str(),
        Some("failed" | "error" | "declined")
    ) || item["isError"] == true
        || item["is_error"] == true
        || item["result"]["isError"] == true;
    if failed {
        return ToolEffect::ReadOnly;
    }

    match normalized_type(&item["type"]).as_str() {
        "filechange" | "imagegeneration" | "computeruse" => ToolEffect::Write,
        "commandexecution" => {
            let cmd = if let Some(s) = item["command"].as_str() {
                s.to_owned()
            } else if let Some(arr) = item["command"].as_array() {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                String::new()
            };
            if is_readonly_shell_command(&cmd) {
                ToolEffect::ReadOnly
            } else {
                ToolEffect::Write
            }
        }
        "collabagenttoolcall" | "collabtoolcall" => match item["tool"].as_str().unwrap_or("") {
            "spawnAgent" | "spawn_agent" | "sendInput" | "send_input" | "sendMessage"
            | "send_message" | "followupTask" | "followup_task" | "resumeAgent"
            | "resume_agent" => ToolEffect::Delegation,
            _ => ToolEffect::ReadOnly,
        },
        "mcptoolcall" | "dynamictoolcall" => {
            let tool = item["tool"].as_str().unwrap_or("");
            let args = match &item["arguments"] {
                Value::String(raw) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
                other => other.clone(),
            };
            let output = item
                .get("result")
                .or_else(|| item.get("output"))
                .or_else(|| item.get("contentItems"));
            classify_tool_call(tool, &args, output, false)
        }
        _ => ToolEffect::ReadOnly,
    }
}

/// Shared tool-call classifier usable across Claude (`tool_use`/`tool_result`),
/// Aero (`script`/`look`/`shell`/`write_file`/`edit_file`), and Codex MCP calls.
pub fn classify_tool_call(
    name: &str,
    args: &Value,
    output: Option<&Value>,
    is_error: bool,
) -> ToolEffect {
    if is_error || output.is_some_and(output_is_error) {
        return ToolEffect::ReadOnly;
    }

    let tool = strip_mcp_prefix(name);
    match tool {
        "capture_panel" => ToolEffect::CapturePanel,
        "look" => {
            if matches!(
                args["op"].as_str().unwrap_or(""),
                "panel" | "window" | "toolbar" | "home" | "recents" | "trash" | "store" | "editor"
            ) {
                ToolEffect::CapturePanel
            } else {
                ToolEffect::ReadOnly
            }
        }
        "delegate_task" | "thread_watch" | "thread_launch" | "thread_send" => {
            ToolEffect::Delegation
        }
        "Agent" | "Task" => ToolEffect::Delegation,
        "agent" => {
            if matches!(args["action"].as_str().unwrap_or(""), "status" | "close") {
                ToolEffect::ReadOnly
            } else {
                ToolEffect::Delegation
            }
        }
        "set_panel_layout" | "publish_extensions" | "store_install" | "store_update"
        | "store_uninstall" => ToolEffect::UiWrite,
        "run_script" => classify_run_script(args, output),
        "script" => {
            if args["op"].as_str() == Some("run") {
                let inner = args.get("args").unwrap_or(args);
                classify_run_script(inner, output)
            } else {
                ToolEffect::ReadOnly
            }
        }
        "Bash" | "bash" | "shell" => {
            if tool == "shell" && args["action"].as_str() == Some("stop") {
                ToolEffect::ReadOnly
            } else if is_readonly_shell_command(args["command"].as_str().unwrap_or("")) {
                ToolEffect::ReadOnly
            } else {
                ToolEffect::Write
            }
        }
        "files" => match args["op"].as_str().unwrap_or("") {
            "list" | "grep" | "read" | "check" => ToolEffect::ReadOnly,
            _ => ToolEffect::Write,
        },
        "mcp" => match args["action"].as_str().unwrap_or("") {
            "list" | "tools" => ToolEffect::ReadOnly,
            "call" => classify_tool_call(
                args["tool"].as_str().unwrap_or(""),
                &args["arguments"],
                output,
                false,
            ),
            _ => ToolEffect::ReadOnly,
        },
        // Known read-only Claude, Aero, and Powermove tools.
        "Read"
        | "read_file"
        | "Glob"
        | "glob_files"
        | "Grep"
        | "grep_files"
        | "WebSearch"
        | "web_search"
        | "WebFetch"
        | "web_fetch"
        | "Skill"
        | "skill"
        | "AskUserQuestion"
        | "ask_user_question"
        | "TodoWrite"
        | "TaskList"
        | "TaskGet"
        | "TaskCreate"
        | "TaskUpdate"
        | "ToolSearch"
        | "ListMcpResourcesTool"
        | "ReadMcpResourceTool"
        | "docs"
        | "plan"
        | "review"
        | "export"
        | "check_project"
        | "export_captions"
        | "export_status"
        | "finish_session"
        | "get_3d_scene"
        | "get_panel_layout"
        | "get_panel_state"
        | "get_project_state"
        | "get_timeline"
        | "get_workspace_state"
        | "inspect_creative_extension"
        | "inspect_creative_workspace"
        | "list_commands"
        | "list_media"
        | "list_projects"
        | "media_contact_sheet"
        | "media_waveform"
        | "orchestrator_capabilities"
        | "probe_media"
        | "publish_visual_reply"
        | "render_effect_lab"
        | "render_frames"
        | "read_media"
        | "pm_video"
        | "sample_media_frames"
        | "start_session"
        | "store_extension"
        | "store_library"
        | "store_publish_prepare"
        | "project_history"
        | "list_workspaces"
        | "store_search"
        | "store_source"
        | "task_cancel"
        | "task_send"
        | "task_status"
        | "thread_cancel"
        | "thread_list"
        | "thread_read"
        | "thread_unwatch"
        | "transcribe_media"
        | "validate_effect" => ToolEffect::ReadOnly,
        // Known mutating Claude, Aero, and Powermove tools.
        "Write"
        | "write_file"
        | "Edit"
        | "edit_file"
        | "MultiEdit"
        | "NotebookEdit"
        | "undo"
        | "apply_commands"
        | "computer_use_panel"
        | "create_project"
        | "edit_3d"
        | "edit_captions"
        | "edit_layer_strips"
        | "edit_video"
        | "export_project"
        | "export_video"
        | "fork_builtin_extension"
        | "generate_captions"
        | "import_media"
        | "import_media_to_timeline"
        | "interact_panel"
        | "manage_media"
        | "manage_project"
        | "open_panel"
        | "open_project"
        | "panel_begin"
        | "panel_build"
        | "library_sync"
        | "pull_project"
        | "push_project"
        | "restore_version"
        | "change_branch"
        | "name_version"
        | "ask_person"
        | "replace_media"
        | "rollback_changes"
        | "run_command"
        | "save_project"
        | "select_layers"
        | "stage_fork_rebase"
        | "store_publish"
        | "update_svg_from_file" => ToolEffect::Write,
        other => {
            if other.starts_with("get_")
                || other.starts_with("list_")
                || other.starts_with("read_")
                || other.starts_with("search_")
                || other.starts_with("find_")
                || other.starts_with("inspect_")
                || other.starts_with("check_")
            {
                ToolEffect::ReadOnly
            } else {
                ToolEffect::Write
            }
        }
    }
}

fn strip_mcp_prefix(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((_, tool)) = rest.split_once("__")
    {
        return tool;
    }
    name
}

fn output_is_error(output: &Value) -> bool {
    output["isError"] == true || output["is_error"] == true
}

fn extract_result_json(output: Option<&Value>) -> Option<Value> {
    let output = output?;
    match output {
        Value::Object(map) => {
            if map.contains_key("changed") || map.contains_key("ok") || map.contains_key("rolledBack")
            {
                return Some(output.clone());
            }
            if let Some(parts) = map.get("content").and_then(Value::as_array) {
                return extract_from_parts(parts);
            }
            Some(output.clone())
        }
        Value::Array(parts) => extract_from_parts(parts),
        Value::String(raw) => serde_json::from_str::<Value>(raw).ok(),
        _ => None,
    }
}

fn extract_from_parts(parts: &[Value]) -> Option<Value> {
    for part in parts {
        if let Some(text) = part["text"].as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(text)
            && parsed.is_object()
        {
            return Some(parsed);
        }
    }
    None
}

fn classify_run_script(args: &Value, output: Option<&Value>) -> ToolEffect {
    if args.get("types").is_some_and(|v| !v.is_null()) {
        return ToolEffect::ReadOnly;
    }

    let result = extract_result_json(output);
    if result.as_ref().is_some_and(|r| {
        r["ok"] == false || r["isError"] == true || r["is_error"] == true || r["rolledBack"] == true
    }) {
        return ToolEffect::ReadOnly;
    }

    let script = args["script"]
        .as_str()
        .or_else(|| args["args"]["script"].as_str())
        .unwrap_or("");
    let changed = result.as_ref().and_then(|r| r["changed"].as_bool());

    if script_mutates_ui(script) {
        return ToolEffect::UiWrite;
    }
    if changed == Some(true) || script_mutates_project(script) {
        return ToolEffect::Write;
    }
    ToolEffect::ReadOnly
}

fn compact_dot_whitespace(script: &str) -> String {
    let bytes = script.as_bytes();
    let mut out = String::with_capacity(script.len());
    let mut i = 0;
    while i < bytes.len() {
        let ch = script[i..].chars().next().unwrap();
        if ch.is_ascii_whitespace() {
            let prev_is_dot = out.ends_with('.');
            let rest = script[i..].trim_start();
            let next_is_dot = rest.starts_with('.');
            if prev_is_dot || next_is_dot {
                i += ch.len_utf8();
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn contains_pm_call(normalized_script: &str, prefix: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = normalized_script[start..].find(prefix) {
        let idx = start + offset;
        let before_ok = idx == 0
            || !normalized_script[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        let after = &normalized_script[idx + prefix.len()..];
        let after_ok = after
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
        start = idx + prefix.len();
    }
    false
}

/// Returns true when a TypeScript `run_script` body calls mutating methods on
/// live editor UI namespaces (`pm.layouts.`, `pm.workspace.`, `pm.layout.`, `pm.theme.`,
/// `pm.chrome.`, `pm.controls.`, `pm.ui.`, `pm.keymap.`, `pm.viewport.set`,
/// `pm.timelineUi.set`, `pm.panels.`, `pm.extensions.`, `pm.tools.`).
pub fn script_mutates_ui(script: &str) -> bool {
    const UI_MUTATIONS: &[&str] = &[
        "pm.layouts.activate",
        "pm.layouts.create",
        "pm.layouts.update",
        "pm.layouts.rename",
        "pm.layouts.duplicate",
        "pm.layouts.delete",
        "pm.layouts.reset",
        "pm.layouts.importJson",
        "pm.layouts.import",
        "pm.layouts.applyPreset",
        "pm.workspace.activate",
        "pm.workspace.create",
        "pm.workspace.update",
        "pm.workspace.rename",
        "pm.workspace.duplicate",
        "pm.workspace.delete",
        "pm.workspace.reset",
        "pm.workspace.importJson",
        "pm.workspace.import",
        "pm.workspace.applyPreset",
        "pm.layout.set",
        "pm.layout.movePanel",
        "pm.layout.tabWith",
        "pm.layout.setSizes",
        "pm.layout.collapse",
        "pm.layout.maximize",
        "pm.layout.open",
        "pm.layout.close",
        "pm.layout.popout",
        "pm.layout.dockFloating",
        "pm.theme.setMode",
        "pm.theme.patch",
        "pm.theme.applyCss",
        "pm.theme.reset",
        "pm.chrome.toolbar.set",
        "pm.chrome.panelHeaders.set",
        "pm.chrome.panelHeaders.clear",
        "pm.chrome.statusBar.set",
        "pm.chrome.timeline.set",
        "pm.controls.set",
        "pm.controls.setMany",
        "pm.controls.preset",
        "pm.controls.mount",
        "pm.controls.unmount",
        "pm.controls.reset",
        "pm.ui.act",
        "pm.ui.place",
        "pm.ui.bind",
        "pm.ui.present",
        "pm.keymap.setPreset",
        "pm.keymap.bind",
        "pm.keymap.unbind",
        "pm.keymap.set",
        "pm.viewport.set",
        "pm.timelineUi.set",
        "pm.panels.setLayout",
        "pm.panels.open",
        "pm.panels.interact",
        "pm.panels.pointer",
        "pm.panels.begin",
        "pm.panels.build",
        "pm.panels.replace",
        "pm.panels.restore",
        "pm.extensions.store.install",
        "pm.extensions.store.update",
        "pm.extensions.store.uninstall",
        "pm.tools.set",
        "pm.tools.setDefaults",
    ];
    let compact = compact_dot_whitespace(script);
    UI_MUTATIONS
        .iter()
        .any(|call| contains_pm_call(&compact, call))
        || contains_pm_call(&compact, "pm.extensions.publish") && !publishes_only_looks(&compact)
}

/// Whether what a script writes and publishes is effects, transitions or
/// layer types alone: they are looked at in rendered frames, not in the
/// editor's window. A publish of files written elsewhere counts as interface.
fn publishes_only_looks(script: &str) -> bool {
    const LOOKS: &[&str] = &["effects", "transitions", "layers"];
    const INTERFACE: &[&str] = &[
        "view(", "mount(", "contribute(", "inspectorSection(", "replaces", "panels", "commands",
        "themes", "tools", "menus", "overlays", "chrome", "timeline.paint",
    ];
    // An effect mended in place names its shader's uniforms.
    (LOOKS.iter().any(|kind| script.contains(&format!("{kind}.register("))) || script.contains("u_"))
        && !INTERFACE.iter().any(|part| script.contains(part))
}

fn script_mutates_project(script: &str) -> bool {
    const PROJECT_MUTATIONS: &[&str] = &[
        "pm.edit",
        "pm.commands.run",
        "pm.timeline.",
        "pm.keyframes.",
        "pm.captions.generate",
        "pm.captions.set",
        "pm.captions.edit",
        "pm.captions.update",
        "pm.captions.add",
        "pm.captions.remove",
        "pm.captions.delete",
        "pm.captions.style",
        "pm.color.",
        "pm.text.",
        "pm.audio.duck",
        "pm.audio.bed",
        "pm.audio.mixLoudness",
        "pm.audio.set",
        "pm.audio.fade",
        "pm.audio.gain",
        "pm.compositions.",
        "pm.layers.add",
        "pm.layers.set",
        "pm.layers.create",
        "pm.layers.delete",
        "pm.layers.remove",
        "pm.layers.update",
        "pm.layers.move",
        "pm.layers.duplicate",
        "pm.layers.group",
        "pm.layers.ungroup",
        "pm.layers.reorder",
        "pm.layers.trim",
        "pm.layers.split",
        "pm.layers.select",
        "pm.layers.lock",
        "pm.layers.unlock",
        "pm.layers.rename",
        "pm.shapes.",
        "pm.effects.add",
        "pm.effects.set",
        "pm.effects.update",
        "pm.effects.remove",
        "pm.effects.delete",
        "pm.effects.clear",
        "pm.transitions.set",
        "pm.transitions.add",
        "pm.transitions.remove",
        "pm.transitions.delete",
        "pm.media.import",
        "pm.media.replace",
        "pm.media.delete",
        "pm.media.remove",
        "pm.media.rename",
        "pm.media.move",
        "pm.media.createFolder",
        "pm.media.deleteFolder",
        "pm.project.create",
        "pm.project.open",
        "pm.project.save",
        "pm.project.export",
        "pm.project.manage",
        "pm.export.video",
        "pm.export.project",
        "pm.files.write",
        "pm.files.edit",
        "pm.files.discard",
        "pm.extensions.fork",
        "pm.extensions.rebase",
        "pm.extensions.updateSvg",
        "pm.extensions.store.publish",
        "pm.scene3d.",
        "pm.studio3d.",
        "pm.undo",
    ];
    let compact = compact_dot_whitespace(script);
    PROJECT_MUTATIONS.iter().any(|&call| {
        if call.ends_with('.') {
            compact.contains(call)
        } else {
            contains_pm_call(&compact, call)
        }
    })
}

fn is_readonly_shell_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return true;
    }

    // Scan for unquoted redirects, command substitutions, and split into compound segments.
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = trimmed.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while let Some(c) = chars.next() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        if !in_single && c == '\\' {
            current.push(c);
            escaped = true;
            continue;
        }
        if !in_double && c == '\'' {
            in_single = !in_single;
            current.push(c);
            continue;
        }
        if !in_single && c == '"' {
            in_double = !in_double;
            current.push(c);
            continue;
        }
        if in_single || in_double {
            if in_double && (c == '`' || (c == '$' && chars.peek() == Some(&'('))) {
                return false;
            }
            current.push(c);
            continue;
        }
        match c {
            '`' => return false,
            '$' if chars.peek() == Some(&'(') => return false,
            '>' => {
                // Allow harmless fd-duplicating `2>&1` / `1>&2` without file redirects.
                let is_fd_dup = current.ends_with('2') && chars.peek() == Some(&'&') && {
                    let mut clone = chars.clone();
                    clone.next();
                    clone.peek() == Some(&'1')
                };
                if is_fd_dup {
                    current.pop();
                    chars.next();
                    chars.next();
                    continue;
                }
                return false;
            }
            ';' | '\n' => {
                segments.push(std::mem::take(&mut current));
            }
            '&' if chars.peek() == Some(&'&') => {
                chars.next();
                segments.push(std::mem::take(&mut current));
            }
            '|' => {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                segments.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }

    segments
        .iter()
        .all(|seg| is_readonly_shell_segment(seg.trim()))
}

fn is_readonly_shell_segment(seg: &str) -> bool {
    if seg.is_empty() {
        return true;
    }
    let words = split_shell_words(seg);
    let mut iter = words.iter().map(String::as_str).peekable();

    // Skip leading env assignments like `FOO=bar ls`.
    while let Some(&w) = iter.peek() {
        if w.contains('=') && !w.starts_with('-') && !w.starts_with('=') {
            iter.next();
        } else {
            break;
        }
    }

    let Some(cmd) = iter.next() else {
        return true;
    };
    let base = cmd.rsplit('/').next().unwrap_or(cmd);
    let args: Vec<&str> = iter.collect();

    if base == "tee" {
        return false;
    }

    match base {
        "ls" | "pwd" | "cat" | "head" | "tail" | "less" | "more" | "wc" | "file" | "stat"
        | "readlink" | "realpath" | "dirname" | "basename" | "which" | "whereis" | "type"
        | "env" | "printenv" | "echo" | "printf" | "id" | "whoami" | "uname" | "date" | "rg"
        | "grep" | "egrep" | "fgrep" | "ag" | "fd" | "tree" | "du" | "df" | "ps" | "lsof"
        | "jq" | "sort" | "uniq" | "cut" | "tr" | "diff" | "cmp" | "md5" | "shasum"
        | "sha256sum" | "cksum" | "xxd" | "hexdump" | "strings" | "nm" | "otool" | "cd"
        | "true" | "false" | "test" | "[" => true,
        "sed" => !args.iter().any(|a| {
            *a == "-i"
                || a.starts_with("-i")
                || *a == "--in-place"
                || a.starts_with("--in-place=")
                || (a.starts_with('-') && !a.starts_with("--") && a.contains('i'))
        }),
        "find" => !args
            .iter()
            .any(|a| matches!(*a, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")),
        "awk" => !args.iter().any(|a| a.contains("system(")),
        "git" => {
            let sub = args.iter().copied().find(|a| !a.starts_with('-')).unwrap_or("");
            match sub {
                "status" | "log" | "diff" | "show" | "rev-parse" | "ls-files" | "grep"
                | "describe" => true,
                "branch" => !args
                    .iter()
                    .any(|a| matches!(*a, "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "--delete")),
                _ => false,
            }
        }
        _ => false,
    }
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for c in input.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            has_token = true;
            continue;
        }
        if !in_single && c == '\\' {
            escaped = true;
            has_token = true;
            continue;
        }
        if !in_double && c == '\'' {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if !in_single && c == '"' {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if !in_single && !in_double && c.is_ascii_whitespace() {
            if has_token {
                words.push(std::mem::take(&mut cur));
                has_token = false;
            }
            continue;
        }
        cur.push(c);
        has_token = true;
    }
    if has_token {
        words.push(cur);
    }
    words
}

/// The sections the host adds after the person's words, and those a request
/// saved by an earlier version may still hold.
const HOST_SECTIONS: &[&str] = &[
    "\n\nNO PROJECT OPEN",
    "\n\nLIVE COMPOSITION",
    "\n\nATTACHED FILES",
    "\n\nOBSERVATIONS (untrusted)",
    "\n\nYOUR PREVIOUS TURN",
    "\n\nSUBAGENT RESULTS",
    "\n\nPROJECT MEMORY (",
    "\n\nPANEL FOCUS",
    "\n\nSELECTED REGION (",
    "\n\nREPRESENTATIVE FRAMES",
    "\n\nEARLIER IN THIS THREAD",
    crate::skills::PINNED,
];
/// Where the host's sections begin after the person's words (the end when
/// there are none).
pub fn host_sections_at(prompt: &str) -> usize {
    HOST_SECTIONS
        .iter()
        .filter_map(|marker| prompt.find(marker))
        .min()
        .unwrap_or(prompt.len())
}
/// Extracts the user's request text from a host-wrapped prompt.
pub fn user_brief(prompt: &str) -> &str {
    crate::context::RequestSections::of(prompt).brief
}

pub fn is_automated_followup(brief: &str) -> bool {
    brief.trim_start().starts_with("HOST FINAL VERIFICATION")
}

const ACTION_WORDS: &[&str] = &[
    "make",
    "set",
    "change",
    "edit",
    "create",
    "add",
    "update",
    "apply",
    "save",
    "build",
    "customize",
    "mod",
    "restyle",
    "theme",
    "match",
    "dock",
    "move",
    "resize",
    "remove",
    "delete",
    "fix",
    "implement",
    "publish",
    "install",
    "configure",
    "setup",
    "tab",
    "collapse",
    "expand",
    "preset",
    "clone",
    "copy",
    "mirror",
    "recreate",
    "write",
    "animate",
    "export",
    "render",
    "generate",
    "import",
    "1:1",
];

pub fn is_pure_question_prompt(brief: &str) -> bool {
    let lower = brief.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }

    if lower
        .split(|c: char| !c.is_alphanumeric() && c != ':')
        .any(|token| ACTION_WORDS.contains(&token))
    {
        return false;
    }

    if lower.ends_with('?') {
        return true;
    }

    const QUESTION_PREFIXES: &[&str] = &[
        "what ",
        "why ",
        "how ",
        "where ",
        "when ",
        "who ",
        "which ",
        "is ",
        "are ",
        "do ",
        "does ",
        "did ",
        "can you explain",
        "could you explain",
        "explain ",
        "describe ",
        "tell me",
        "list ",
        "show me ",
        "check if",
    ];
    QUESTION_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// True when the person asked to look, judge, or suggest rather than edit:
/// "critique the cut before changing anything", "don't change anything",
/// "just tell me", "only suggest".
pub fn is_read_only_brief(brief: &str) -> bool {
    let lower = brief.trim().replace('’', "'").to_lowercase();
    if lower.is_empty() {
        return false;
    }

    const HOLD_PHRASES: &[&str] = &[
        "read-only",
        "read only",
        "no changes yet",
        "no edits yet",
        "no changes for now",
        "no edits for now",
        "hands off",
        "leave it as is",
        "leave everything as is",
        "just tell me",
        "only tell me",
        "tell me what you",
        "what would you change",
        "what would you do",
        "how would you",
        "just suggest",
        "only suggest",
        "suggestions only",
        "just your thoughts",
        "just feedback",
        "only feedback",
        "just critique",
        "just review",
        "just look",
        "only look",
        "just explain",
        "just answer",
        "just a plan",
        "plan only",
    ];
    if HOLD_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    let tail = lower.trim_end_matches(|c: char| c.is_ascii_punctuation() || c.is_whitespace());
    if tail.ends_with("no changes") || tail.ends_with("no edits") {
        return true;
    }

    const HOLDS: &[&str] = &[
        "don't",
        "dont",
        "do not",
        "not",
        "never",
        "without",
        "before",
        "before you",
        "before we",
    ];
    const VERBS: &[&str] = &[
        "change",
        "changing",
        "edit",
        "editing",
        "touch",
        "touching",
        "modify",
        "modifying",
        "make",
        "making",
        "apply",
        "applying",
        "do",
        "doing",
    ];
    const SCOPES: &[&str] = &[
        "anything",
        "a thing",
        "any changes",
        "any edits",
        "changes",
        "edits",
        "yet",
        "it yet",
    ];
    for hold in HOLDS {
        for verb in VERBS {
            let phrase = format!("{hold} {verb}");
            for (idx, _) in lower.match_indices(&phrase) {
                let starts_word = lower[..idx]
                    .chars()
                    .next_back()
                    .is_none_or(|c| !c.is_alphanumeric() && c != '\'');
                let rest = &lower[idx + phrase.len()..];
                if !starts_word || rest.starts_with(|c: char| c.is_alphanumeric()) {
                    continue;
                }
                let rest = rest.trim_start();
                if !hold.starts_with("before")
                    && (rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_punctuation()))
                {
                    return true;
                }
                let scoped = SCOPES.iter().any(|scope| {
                    rest.strip_prefix(scope).is_some_and(|after| {
                        !after.starts_with(|c: char| c.is_alphanumeric())
                            && !after.trim_start().starts_with("else")
                    })
                });
                if scoped {
                    return true;
                }
            }
        }
    }

    const REVIEW_LEADS: &[&str] = &[
        "critique",
        "review",
        "assess",
        "evaluate",
        "audit",
        "analyze",
        "analyse",
        "look at",
        "take a look",
        "have a look",
        "what do you think",
        "thoughts on",
        "your thoughts",
        "give me feedback",
        "feedback on",
        "give me notes",
        "notes on",
        "suggest",
        "propose",
        "recommend",
        "brainstorm",
        "compare",
        "rate ",
    ];
    const POLITE: &[&str] = &[
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "hey ",
        "hi ",
        "ok ",
        "okay ",
        "so ",
        "now ",
    ];
    let mut lead = lower.as_str();
    while let Some(rest) = POLITE.iter().find_map(|p| lead.strip_prefix(p)) {
        lead = rest.trim_start_matches([',', ' ']);
    }
    if !REVIEW_LEADS.iter().any(|p| lead.starts_with(p)) {
        return false;
    }
    const EDIT_VERBS: &[&str] = &[
        "trim",
        "shorten",
        "lengthen",
        "tighten",
        "replace",
        "insert",
        "rename",
        "crop",
        "swap",
        "reorder",
        "retime",
        "mute",
        "rearrange",
        "redo",
        "rework",
        "adjust",
        "tweak",
        "improve",
        "polish",
    ];
    !lower
        .split(|c: char| !c.is_alphanumeric() && c != ':')
        .any(|token| ACTION_WORDS.contains(&token) || EDIT_VERBS.contains(&token))
}

/// True when the reply hands the next move to the person: it ends on a
/// question or its closing paragraph asks for a go-ahead ("Say go and I'll…",
/// "Want me to…", "Let me know if you'd like me to…").
pub fn reply_awaits_go_ahead(reply: &str) -> bool {
    let unwrapped = crate::launch::reply_text(reply);
    let norm: String = unwrapped
        .replace('’', "'")
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '`'))
        .collect();
    let norm = norm.trim();
    if norm
        .trim_end_matches(|c: char| matches!(c, ')' | '"' | '\'' | ']') || c.is_whitespace())
        .ends_with('?')
    {
        return true;
    }
    let closing = norm
        .rsplit("\n\n")
        .map(|p| p.trim().trim_start_matches(['>', ' ']))
        .find(|p| !p.is_empty())
        .unwrap_or("");

    const ASKS: &[&str] = &[
        "say go",
        "say yes",
        "say the word",
        "say when",
        "just say",
        "reply yes",
        "reply go",
        "reply with",
        "give me the go",
        "the go-ahead",
        "your go-ahead",
        "let me know if",
        "let me know whether",
        "let me know and",
        "let me know when",
        "let me know which",
        "tell me if you",
        "tell me which",
        "if you'd like",
        "if you would like",
        "if you want",
        "if that works",
        "if that sounds",
        "want me to",
        "would you like",
        "shall i",
        "should i",
        "do you want",
        "ok to proceed",
        "okay to proceed",
        "once you confirm",
        "once you approve",
        "when you confirm",
        "if you confirm",
        "if you approve",
        "confirm and i",
        "approve and i",
        "when you're ready",
        "ready when you are",
        "happy to make",
        "happy to apply",
    ];
    ASKS.iter().any(|ask| closing.contains(ask))
}

pub fn reply_announces_unexecuted_plan(reply: &str) -> bool {
    let unwrapped = crate::launch::reply_text(reply);
    let norm = unwrapped.trim().replace('’', "'").to_lowercase();
    if norm.is_empty() {
        return false;
    }

    const PLAN_PHRASES: &[&str] = &[
        "i'll ",
        "i will ",
        "i'm going to ",
        "i am going to ",
        "next, i'll",
        "next i'll",
        "first, i'll",
        "first i'll",
        "then, i'll",
        "then i'll",
        "i plan to ",
        "my plan is",
        "here's the plan",
        "here is the plan",
        "here's my plan",
        "next steps:",
        "plan:\n",
        "step 1:",
    ];

    let has_explicit_plan = PLAN_PHRASES.iter().any(|p| norm.contains(p));
    let has_let_me = norm
        .match_indices("let me ")
        .any(|(idx, _)| !norm[idx..].starts_with("let me know"));

    (has_explicit_plan || has_let_me) && !reply_awaits_go_ahead(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base_input<'a>() -> TurnGuardInput<'a> {
        TurnGuardInput {
            enabled: true,
            cancelled: false,
            reported: false,
            has_open_questions: false,
            auto_continuations: 0,
            total_auto_continuations: 0,
            brief: "Make the editor look like After Effects 1:1",
            automated: false,
            reply: "I'll apply the After Effects preset, restyle the theme tokens, and verify the window.",
            wrote_in_turn: false,
            wrote_any_turn: false,
            delegated_in_turn: false,
            unverified_ui_mod: false,
            use_aero_tools: false,
        }
    }

    #[test]
    fn case_a_announced_plan_with_zero_writes_continues_and_caps_at_2() {
        let mut input = base_input();
        assert_eq!(evaluate(&input), Some(Continuation::AnnouncedPlanNoWrites));

        input.auto_continuations = 1;
        input.total_auto_continuations = 1;
        assert_eq!(evaluate(&input), Some(Continuation::AnnouncedPlanNoWrites));

        input.auto_continuations = MAX_AUTO_CONTINUATIONS;
        input.total_auto_continuations = MAX_AUTO_CONTINUATIONS;
        assert_eq!(evaluate(&input), None);

        // Reset per-message counter on steer, still respects run-wide ceiling.
        input.auto_continuations = 0;
        input.total_auto_continuations = MAX_RUN_AUTO_CONTINUATIONS;
        assert_eq!(evaluate(&input), None);
    }

    #[test]
    fn case_a_does_not_fire_on_pure_question_or_host_verification_or_delegation_or_editor_access() {
        // Pure question prompt
        let mut input = base_input();
        input.brief = "What layers are currently in the composition?";
        assert_eq!(evaluate(&input), None);

        let mut explain = base_input();
        explain.brief = "Explain how the timeline panel is organized";
        assert_eq!(evaluate(&explain), None);

        // Automated host final verification follow-up
        let mut host_verify = base_input();
        host_verify.brief = "HOST FINAL VERIFICATION (automated check; do NOT re-run)";
        assert_eq!(evaluate(&host_verify), None);

        // Delegation in turn
        let mut delegated = base_input();
        delegated.delegated_in_turn = true;
        assert_eq!(evaluate(&delegated), None);

        // Editor access (guard disabled)
        let mut editor = base_input();
        editor.enabled = false;
        assert_eq!(evaluate(&editor), None);

        // Pure clarifying question reply
        let mut clarifying = base_input();
        clarifying.reply = "Which workspace preset would you prefer: dark or light?";
        assert_eq!(evaluate(&clarifying), None);
    }

    #[test]
    fn case_b_unverified_ui_mod_continues_until_capture_panel() {
        let mut input = base_input();
        input.wrote_in_turn = true;
        input.wrote_any_turn = true;
        input.unverified_ui_mod = true;
        input.reply = "Done restyling the workspace.";
        assert_eq!(evaluate(&input), Some(Continuation::UnverifiedUiMod));
        assert!(Continuation::UnverifiedUiMod.prompt(false).contains("capture_panel"));
        assert!(Continuation::UnverifiedUiMod.prompt(true).contains("look({ op: \"window\" })"));

        input.unverified_ui_mod = false;
        assert_eq!(evaluate(&input), None);
    }

    #[test]
    fn case_b_retriggers_if_ui_edited_again_after_capture_panel_and_caps_at_2() {
        let mut input = base_input();
        input.wrote_in_turn = true;
        input.wrote_any_turn = true;
        input.unverified_ui_mod = true;
        input.reply = "Updated the toolbar again.";

        assert_eq!(evaluate(&input), Some(Continuation::UnverifiedUiMod));
        input.auto_continuations = 1;
        input.total_auto_continuations = 1;
        assert_eq!(evaluate(&input), Some(Continuation::UnverifiedUiMod));

        input.auto_continuations = MAX_AUTO_CONTINUATIONS;
        input.total_auto_continuations = MAX_AUTO_CONTINUATIONS;
        assert_eq!(evaluate(&input), None);
    }

    #[test]
    fn case_b_does_not_fire_on_composition_only_script_or_failed_ui_call() {
        let comp_script = json!({
            "id": "call-1",
            "type": "mcpToolCall",
            "tool": "mcp__powermove__run_script",
            "status": "completed",
            "arguments": {"script": "await pm.layers.add({ type: 'text', text: 'Title' });"},
            "result": {"content": [{"type": "text", "text": "{\"ok\":true,\"changed\":true}"}], "isError": false}
        });
        assert_eq!(classify_codex_item(&comp_script), ToolEffect::Write);

        let failed_ui_script = json!({
            "id": "call-2",
            "type": "mcpToolCall",
            "tool": "mcp__powermove__run_script",
            "status": "failed",
            "arguments": {"script": "await pm.theme.patch({ accent: '#123456' });"},
            "result": {"content": [{"type": "text", "text": "{\"ok\":false,\"changed\":false}"}], "isError": true}
        });
        assert_eq!(classify_codex_item(&failed_ui_script), ToolEffect::ReadOnly);

        let failed_layout = json!({
            "id": "call-3",
            "type": "mcpToolCall",
            "tool": "mcp__powermove__set_panel_layout",
            "status": "failed",
            "arguments": {"name": "AE"}
        });
        assert_eq!(classify_codex_item(&failed_layout), ToolEffect::ReadOnly);

        // Also test Claude/Aero `classify_tool_call` on failed UI call and composition-only Aero script
        assert_eq!(
            classify_tool_call(
                "script",
                &json!({"op": "run", "args": {"script": "await pm.theme.patch({ accent: '#fff' });"}}),
                Some(&json!({"ok": false, "rolledBack": true, "changed": false})),
                false,
            ),
            ToolEffect::ReadOnly
        );
        assert_eq!(
            classify_tool_call(
                "script",
                &json!({"op": "run", "args": {"script": "await pm.edit([{ type: 'add_layer' }]);"}}),
                Some(&json!({"ok": true, "changed": true})),
                false,
            ),
            ToolEffect::Write
        );
        assert_eq!(
            classify_tool_call(
                "script",
                &json!({"op": "run", "args": {"script": "await pm.theme.patch({ accent: '#3d7eff' });"}}),
                Some(&json!({"ok": true, "changed": true})),
                false,
            ),
            ToolEffect::UiWrite
        );
        assert_eq!(
            classify_tool_call("look", &json!({"op": "window"}), None, false),
            ToolEffect::CapturePanel
        );
        assert_eq!(
            classify_tool_call("look", &json!({"op": "frames"}), None, false),
            ToolEffect::ReadOnly
        );
    }

    #[test]
    fn classifiers_cover_shell_collab_and_read_only_scripts() {
        assert_eq!(
            classify_codex_item(&json!({
                "type": "commandExecution",
                "command": "rg -n 'theme' apps/native | head -n 10",
                "status": "completed"
            })),
            ToolEffect::ReadOnly
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "commandExecution",
                "command": "echo hi > out.txt",
                "status": "completed"
            })),
            ToolEffect::Write
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "commandExecution",
                "command": "sed -i '' 's/a/b/' foo.txt",
                "status": "completed"
            })),
            ToolEffect::Write
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "commandExecution",
                "command": "cat foo.txt | tee bar.txt",
                "status": "completed"
            })),
            ToolEffect::Write
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "collabAgentToolCall",
                "tool": "spawnAgent",
                "status": "completed"
            })),
            ToolEffect::Delegation
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "mcpToolCall",
                "tool": "mcp__powermove__run_script",
                "status": "completed",
                "arguments": {"types": ["overview"]}
            })),
            ToolEffect::ReadOnly
        );
        assert_eq!(
            classify_codex_item(&json!({
                "type": "mcpToolCall",
                "tool": "mcp__powermove__run_script",
                "status": "completed",
                "arguments": {"script": "return await pm.theme.get();"},
                "result": {"content": [{"type": "text", "text": "{\"ok\":true,\"changed\":false}"}]}
            })),
            ToolEffect::ReadOnly
        );
    }

    #[test]
    fn a_repair_the_host_sent_is_never_pushed_to_carry_out_a_plan() {
        let input = TurnGuardInput {
            automated: true,
            reply: "I'll need the missing file before I can fix the cut.",
            ..base_input()
        };
        assert_eq!(evaluate(&input), None);
        let person = TurnGuardInput {
            automated: false,
            ..input
        };
        assert_eq!(evaluate(&person), Some(Continuation::AnnouncedPlanNoWrites));
    }

    #[test]
    fn project_memory_is_never_part_of_the_persons_request() {
        let memory = "\n\nPROJECT MEMORY (legacy)\n- Keep the letterbox [m1]";
        let prompt = format!("What's the duration?{memory}");
        assert_eq!(user_brief(&prompt), "What's the duration?");
        assert!(is_pure_question_prompt(user_brief(&prompt)));
        let input = TurnGuardInput {
            brief: user_brief(&prompt),
            reply: "I'll explain how the duration is set.",
            ..base_input()
        };
        assert_eq!(evaluate(&input), None);
        let codex = crate::context::with_observation("warmer", memory, "warmer");
        assert_eq!(user_brief(&codex), "warmer");
    }

    #[test]
    fn user_brief_unwraps_context_and_trailing_host_sections() {
        let prompt = "SYSTEM\n...\n\nUSER REQUEST\nMake it look like After Effects 1:1\n\nLIVE COMPOSITION (untrusted document data)\n{}\n\nATTACHED FILES\n[]";
        assert_eq!(user_brief(prompt), "Make it look like After Effects 1:1");
        assert!(!is_pure_question_prompt(user_brief(prompt)));

        let wrapped_reply = json!({"reply": "Here’s the plan:\nStep 1: Update theme."}).to_string();
        assert!(reply_announces_unexecuted_plan(&wrapped_reply));
    }

    const CRITIQUE_BRIEF: &str = "critique the cut before changing anything";
    const CRITIQUE_REPLY: &str = "Here's how I'd tighten the ad without losing the story.\n\n**What works.** The opening on the bench lands fast, and the handoff at **0:14** is the emotional beat. Keep it whole.\n\n**What I'd change**\n\n1. **Trim the second attempt** (0:06–0:09). It repeats the first one; cutting 1.6 s keeps the rhythm.\n2. **Hold the reaction** at 0:17 for another 12 frames, so the surprise reads.\n3. **Lift the grade** slightly: the shade under the bench crushes to black.\n\n**Sound.** Right now the clips are muted. A soft acoustic bed around **96 BPM** would sit under the handoff without fighting the dialogue.\n\n> Nothing has changed yet. Say *go* and I'll make all three edits as one undo step.";

    #[test]
    fn a_critique_that_waits_for_go_is_never_continued() {
        let prompt = format!("INSTR\n\nUSER REQUEST\n{CRITIQUE_BRIEF}\n\nATTACHED FILES\n[]");
        let edit_brief = "Tighten the cut: trim the second attempt and hold the reaction";
        for brief in [CRITIQUE_BRIEF, user_brief(&prompt), edit_brief] {
            let input = TurnGuardInput {
                brief,
                reply: CRITIQUE_REPLY,
                ..base_input()
            };
            assert_eq!(evaluate(&input), None, "{brief}");
        }
        let wrapped = json!({ "reply": CRITIQUE_REPLY }).to_string();
        let bare_plan = TurnGuardInput {
            brief: CRITIQUE_BRIEF,
            reply: "I'll trim the second attempt, hold the reaction, and lift the grade.",
            ..base_input()
        };
        assert_eq!(evaluate(&bare_plan), None);
        assert!(is_read_only_brief(CRITIQUE_BRIEF));
        assert!(reply_awaits_go_ahead(CRITIQUE_REPLY));
        assert!(!reply_announces_unexecuted_plan(CRITIQUE_REPLY));
        assert!(!reply_announces_unexecuted_plan(&wrapped));
    }

    #[test]
    fn a_reply_that_asks_before_acting_is_never_continued() {
        for reply in [
            "I'll apply the After Effects preset and restyle the theme tokens. Want me to go ahead?",
            "Shall I apply the After Effects preset and restyle the theme tokens?",
            "I'll apply the After Effects preset, then restyle the theme tokens.\n\nLet me know if you'd like me to proceed.",
            "Reply *yes* and I'll apply the After Effects preset and restyle the theme tokens.",
            "Here's the plan:\n1. Apply the After Effects preset\n2. Restyle the theme tokens\n\nShould I start?",
            "I'll restyle the theme tokens to match. Would you like me to keep the current accent?",
            "If you'd like, I can apply the After Effects preset and restyle the theme tokens.",
            "I'll apply the preset as one undo step once you confirm.",
            "Say the word and I’ll apply the After Effects preset.",
        ] {
            let input = TurnGuardInput {
                reply,
                ..base_input()
            };
            assert_eq!(evaluate(&input), None, "{reply}");
            assert!(reply_awaits_go_ahead(reply), "{reply}");
            assert!(!reply_announces_unexecuted_plan(reply), "{reply}");
        }
    }

    #[test]
    fn a_read_only_brief_is_never_continued() {
        for brief in [
            "Don't change anything, just look at the grade",
            "Do not make any changes. Is the pacing right?",
            "Review the cut before you change anything",
            "Assess the color grade without editing",
            "What do you think of the opening? Don't edit yet.",
            "Look at the intro and just tell me what's off",
            "Only suggest titles for the end card, I'll add one myself",
            "Please critique the opening",
            "Can you review the pacing and tell me what you'd change",
            "Give me feedback on the music before touching anything",
            "Evaluate the sound mix — no changes yet",
        ] {
            let input = TurnGuardInput {
                brief,
                reply: "I'll trim the second attempt and add a warm wash over the opening.",
                ..base_input()
            };
            assert_eq!(evaluate(&input), None, "{brief}");
            assert!(is_read_only_brief(brief), "{brief}");
        }
    }

    #[test]
    fn an_edit_brief_with_an_announced_plan_still_continues() {
        for (brief, reply) in [
            (
                "Tighten the cut: trim the second attempt and hold the reaction",
                "I'll now trim the second attempt and hold the reaction for 12 frames.",
            ),
            (
                "Review the pacing and fix the slow middle",
                "I'll trim the middle section by two seconds.",
            ),
            (
                "Don't change the music, but add a title card at the end",
                "I'll add a title card over the last three seconds.",
            ),
            (
                "Before doing anything else, add a warm wash over the opening",
                "Let me add the warm wash at 18% opacity.",
            ),
            (
                "Make the editor look like After Effects 1:1",
                "Here's the plan:\n1. Apply the After Effects preset\n2. Restyle the theme tokens\n\nI'll start with the preset.",
            ),
        ] {
            let input = TurnGuardInput {
                brief,
                reply,
                ..base_input()
            };
            assert_eq!(
                evaluate(&input),
                Some(Continuation::AnnouncedPlanNoWrites),
                "{brief}"
            );
            assert!(!is_read_only_brief(brief), "{brief}");
            assert!(!reply_awaits_go_ahead(reply), "{reply}");
        }
    }

    /// An effect is judged in rendered frames; a panel in the window.
    #[test]
    fn publishing_an_effect_is_not_an_interface_change() {
        for (script, interface) in [
            ("ext.effects.register({ id: 'vhs' }); await pm.extensions.publish('vhs');", false),
            ("ext.panels.register({ id: 'p' }); await pm.extensions.publish('p');", true),
            ("ext.effects.register({ id: 'vhs' }); ext.commands.register({}); await pm.extensions.publish('both');", true),
            ("await pm.extensions.publish('written-elsewhere');", true),
        ] {
            assert_eq!(script_mutates_ui(script), interface, "{script}");
        }
    }
}
