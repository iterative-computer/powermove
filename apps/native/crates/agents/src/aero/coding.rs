//! Full coding-agent tools for Aero, bringing Aero to parity with in-app
//! Claude Code and Codex alongside Powermove's `script` / `look` tools.
//!
//! Tool names match `vendor/fx/src/builtins/tools.zig` (`shell`, `read_file`,
//! `write_file`, `edit_file`, `glob_files`, `grep_files`, `web_fetch`,
//! `web_search`, `ask_user_question`, `agent`, `skill`, `mcp`). Running them
//! through libfx's host tool bridge gives us live Agent panel streaming,
//! CoeditHost Pause + Stop process-group killing, native Agent panel question
//! and approval cards, and exact Access/ApprovalMode parity with Claude Code
//! and Codex without changing libfx's C ABI.
use super::*;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_READ_BYTES: usize = 512 * 1024;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const DEFAULT_YIELD_MS: u64 = 30_000;
const MAX_YIELD_MS: u64 = 300_000;
const DEFAULT_FETCH_CHARS: usize = 24_000;

/// Names of coding-agent tools handled by this module (not `Session::call`).
pub const CODING_TOOLS: &[&str] = &[
    "shell",
    "read_file",
    "write_file",
    "edit_file",
    "glob_files",
    "grep_files",
    "web_fetch",
    "web_search",
    "ask_user_question",
    "agent",
    "skill",
    "mcp",
];

pub fn is_coding_tool(name: &str) -> bool {
    CODING_TOOLS.contains(&name)
}

/// Compact tool descriptors registered alongside Powermove's tools in Aero.
pub fn coding_tools(access: Access) -> Vec<Tool<'static>> {
    if access == Access::Held {
        return vec![];
    }
    let editor = access == Access::Editor;
    let specs: &[(&str, &str, &str, bool, bool)] = &[
        (
            "shell",
            "Run a shell command (zsh). action: run (default), interact, or stop; command, cwd, yield_time_ms, timeout_ms, session_id.",
            r#"{"type":"object","properties":{"action":{"type":"string","enum":["run","interact","stop"]},"command":{"type":"string"},"cwd":{"type":"string"},"yield_time_ms":{"type":"integer"},"timeout_ms":{"type":"integer"},"session_id":{"type":"string"},"force":{"type":"boolean"}}}"#,
            false,
            true,
        ),
        (
            "read_file",
            "Read a text file (numbered lines) or image file (PNG/JPEG/GIF/WebP). path relative to workspace or absolute; optional start_line, line_count.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer"},"line_count":{"type":"integer"}},"required":["path"]}"#,
            true,
            false,
        ),
        (
            "write_file",
            "Create or overwrite a file with content. path relative to workspace or absolute.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}"#,
            false,
            true,
        ),
        (
            "edit_file",
            "Replace old_string with new_string in an existing file. Matches once unless replace_all:true.",
            r#"{"type":"object","properties":{"path":{"type":"string"},"old_string":{"type":"string"},"new_string":{"type":"string"},"replace_all":{"type":"boolean"}},"required":["path","old_string","new_string"]}"#,
            false,
            true,
        ),
        (
            "glob_files",
            "Find files matching a glob pattern (*, **, ?). Optional path and mode (list|count).",
            r#"{"type":"object","properties":{"pattern":{"type":"string"},"path":{"type":"string"},"mode":{"type":"string","enum":["list","count"]}},"required":["pattern"]}"#,
            true,
            false,
        ),
        (
            "grep_files",
            "Search file contents for literal text. Optional path, glob, case_sensitive, max_results.",
            r#"{"type":"object","properties":{"query":{"type":"string"},"path":{"type":"string"},"glob":{"type":"string"},"case_sensitive":{"type":"boolean"},"max_results":{"type":"integer"}},"required":["query"]}"#,
            true,
            false,
        ),
        (
            "web_fetch",
            "Fetch a public http(s) URL and return readable text.",
            r#"{"type":"object","properties":{"url":{"type":"string"},"max_chars":{"type":"integer"}},"required":["url"]}"#,
            true,
            false,
        ),
        (
            "web_search",
            "Search the public web and return titles, URLs and snippets.",
            r#"{"type":"object","properties":{"query":{"type":"string"},"max_results":{"type":"integer"}},"required":["query"]}"#,
            true,
            false,
        ),
        (
            "ask_user_question",
            "Ask the user 1-4 multiple-choice questions when a decision blocks you.",
            r#"{"type":"object","properties":{"questions":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"header":{"type":"string"},"question":{"type":"string"},"multiSelect":{"type":"boolean"},"options":{"type":"array","items":{"type":"object","properties":{"label":{"type":"string"},"description":{"type":"string"}},"required":["label"]}}},"required":["question","options"]}}},"required":["questions"]}"#,
            false,
            false,
        ),
        (
            "agent",
            "Run a sub-agent in its own conversation with coding tools. prompt or action (run|message|status|close), agent, message, instructions.",
            r#"{"type":"object","properties":{"action":{"type":"string","enum":["run","message","status","close"]},"agent":{"type":"string"},"prompt":{"type":"string"},"message":{"type":"string"},"instructions":{"type":"string"}}}"#,
            false,
            true,
        ),
        (
            "skill",
            "List or read skills, editing skills first (action: list|read, name, path).",
            r#"{"type":"object","properties":{"action":{"type":"string","enum":["list","read"]},"name":{"type":"string"},"path":{"type":"string"}}}"#,
            true,
            false,
        ),
        (
            "mcp",
            "List or call tools on configured user MCP servers (action: list|tools|call, server, tool, arguments).",
            r#"{"type":"object","properties":{"action":{"type":"string","enum":["list","tools","call"]},"server":{"type":"string"},"tool":{"type":"string"},"arguments":{"type":"object"}},"required":["action"]}"#,
            false,
            true,
        ),
    ];
    specs
        .iter()
        .filter(|(name, _, _, _, _)| {
            // Editor (read-only) access matches Claude Code EDITOR_TOOLS:
            // Skill, Agent, Task + ask_user_question; no shell, fs, web or external MCP.
            !editor || matches!(*name, "ask_user_question" | "agent" | "skill")
        })
        .map(|&(name, description, input_schema_json, idempotent, writes)| Tool {
            name,
            description,
            input_schema_json,
            idempotent,
            writes,
        })
        .collect()
}

/// Live streaming update from a running coding tool (e.g. `shell` stdout/stderr).
pub(super) struct StreamChunk {
    pub item_id: String,
    pub tool_name: String,
    pub label: String,
    pub detail: String,
    pub output: String,
}

/// Interactive user question sent from `ask_user_question` to the Agent panel.
pub(super) struct UserQuestion {
    pub item: String,
    pub card: Value,
    pub answer: mpsc::SyncSender<Option<BTreeMap<String, Vec<String>>>>,
}

/// Execution context for one coding tool invocation.
pub(super) struct Context<'a> {
    pub workspace: &'a Path,
    pub scope: &'a Path,
    pub access: Access,
    pub approval: crate::ApprovalMode,
    pub item_id: &'a str,
    pub halt: &'a Arc<AtomicBool>,
    pub paused: &'a dyn Fn() -> bool,
    pub model: &'a Model,
    pub user_mcp: &'a crate::user_mcp::Loaded,
    pub stream: &'a mpsc::Sender<StreamChunk>,
    pub approve: &'a mut dyn FnMut(&str, &str) -> bool,
    pub ask_user: &'a mut dyn FnMut(Value) -> Result<BTreeMap<String, Vec<String>>, String>,
    pub subagent_depth: u8,
}

/// Result of one coding tool call (optional exit code for `shell`).
pub(super) struct Outcome {
    pub result: ToolResult,
    pub exit_code: Option<i64>,
}

struct RunningShell {
    child: Child,
    pgid: i32,
    buf: Arc<Mutex<Vec<u8>>>,
    command: String,
}

impl RunningShell {
    fn kill_group(&mut self) {
        if self.pgid > 0 {
            // SAFETY: pgid is the process group created for this child via process_group(0).
            unsafe {
                libc::kill(-self.pgid, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for RunningShell {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            self.kill_group();
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    shells: BTreeMap<String, RunningShell>,
    next_shell: u64,
    subagents: BTreeMap<String, String>,
}

impl State {
    pub(super) fn kill_all_shells(&mut self) {
        for (_, mut sh) in std::mem::take(&mut self.shells) {
            sh.kill_group();
        }
    }
}

pub(super) fn call(
    state: &mut State,
    name: &str,
    input: &str,
    ctx: &mut Context<'_>,
) -> Result<Outcome, String> {
    let args: Value =
        serde_json::from_str(input).map_err(|e| format!("Invalid JSON arguments for {name}: {e}"))?;
    if ctx.halt.load(Ordering::Acquire) {
        return Err("The turn was stopped before this tool ran.".into());
    }
    if ctx.access == Access::Held {
        return Err(crate::launch::CLOSED.into());
    }
    match name {
        "shell" => run_shell(state, &args, ctx),
        "read_file" => read_file(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "write_file" => write_file(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "edit_file" => edit_file(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "glob_files" => glob_files(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "grep_files" => grep_files(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "web_fetch" => web_fetch(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "web_search" => web_search(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "ask_user_question" => ask_user_question(&args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "agent" => run_subagent(state, &args, ctx).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "skill" => run_skill(&args, ctx.workspace, ctx.access).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        "mcp" => run_mcp(&args, ctx.access, ctx.user_mcp).map(|r| Outcome {
            result: r,
            exit_code: None,
        }),
        _ => Err(format!("Unknown coding tool: {name}")),
    }
}

fn resolve_path(workspace: &Path, raw: &str) -> PathBuf {
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(raw))
    } else if raw == "~" {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(raw))
    } else {
        PathBuf::from(raw)
    };
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        workspace.join(expanded)
    };
    normalize_path(&joined)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn within_workspace(workspace: &Path, target: &Path) -> bool {
    let ws = fs::canonicalize(workspace).unwrap_or_else(|_| normalize_path(workspace));
    let tgt = fs::canonicalize(target).unwrap_or_else(|_| {
        target
            .parent()
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| p.join(target.file_name().unwrap_or_default()))
            .unwrap_or_else(|| normalize_path(target))
    });
    tgt.starts_with(&ws)
}

fn require_write_permission(ctx: &mut Context<'_>, target: &Path, verb: &str) -> Result<(), String> {
    if ctx.access.confined() {
        return Err("File writes are outside Editor access. Ask the user to change Access.".into());
    }
    if ctx.access == Access::Computer || within_workspace(ctx.workspace, target) {
        return Ok(());
    }
    let detail = target.display().to_string();
    if !(ctx.approve)("Change a file outside this project?", &detail) {
        return Err(format!("User declined {verb} for {detail}."));
    }
    Ok(())
}

fn run_shell(state: &mut State, args: &Value, ctx: &mut Context<'_>) -> Result<Outcome, String> {
    if ctx.access.confined() {
        return Err("Shell commands are outside Editor access. Ask the user to change Access.".into());
    }
    let action = args["action"].as_str().unwrap_or("run");
    match action {
        "stop" => {
            let sid = args["session_id"]
                .as_str()
                .ok_or("shell stop requires session_id.")?;
            let Some(mut sh) = state.shells.remove(sid) else {
                return Ok(Outcome {
                    result: ToolResult::text(
                        json!({"session_id": sid, "status": "not_found"}).to_string(),
                    ),
                    exit_code: None,
                });
            };
            sh.kill_group();
            let text = String::from_utf8_lossy(&sh.buf.lock().unwrap()).into_owned();
            return Ok(Outcome {
                result: ToolResult::text(
                    json!({"session_id": sid, "status": "stopped", "output": clip_utf8(&text, MAX_OUTPUT_BYTES)})
                        .to_string(),
                ),
                exit_code: None,
            });
        }
        "interact" => {
            let sid = args["session_id"]
                .as_str()
                .ok_or("shell interact requires session_id.")?;
            let yield_ms = args["yield_time_ms"]
                .as_u64()
                .unwrap_or(5_000)
                .clamp(50, MAX_YIELD_MS);
            let sh = state
                .shells
                .remove(sid)
                .ok_or_else(|| format!("No running shell session '{sid}'."))?;
            return wait_shell(state, sid.to_owned(), sh, yield_ms, None, ctx);
        }
        "run" => {}
        other => return Err(format!("Unsupported shell action '{other}'. Use run, interact, or stop.")),
    }

    let command = args["command"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("shell requires a non-empty command.")?;
    let cwd = args["cwd"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|p| resolve_path(ctx.workspace, p))
        .unwrap_or_else(|| ctx.workspace.to_path_buf());
    if !cwd.exists() {
        return Err(format!("Working directory does not exist: {}", cwd.display()));
    }
    // Same approval rules as Claude Code / Codex:
    // Computer -> allow; Project Auto -> allow; Project Supervised -> ask approval card.
    if ctx.access == Access::Project && ctx.approval == crate::ApprovalMode::Supervised {
        if !(ctx.approve)("Run this command?", command) {
            return Err("User declined running this shell command.".into());
        }
    }
    if ctx.halt.load(Ordering::Acquire) {
        return Err("Command stopped.".into());
    }
    if (ctx.paused)() {
        return Err("Command killed because the run was paused.".into());
    }

    let shell_bin = if Path::new("/bin/zsh").exists() {
        "/bin/zsh"
    } else {
        "/bin/sh"
    };
    let mut cmd = Command::new(shell_bin);
    cmd.arg("-lc")
        .arg(command)
        .current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = crate::child::own_signals(&mut cmd)
        .spawn()
        .map_err(|e| format!("Failed to start shell command: {e}"))?;
    let pgid = child.id() as i32;
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));

    let spawn_reader = |mut reader: Box<dyn Read + Send>, buf: Arc<Mutex<Vec<u8>>>| {
        thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = buf.lock().unwrap();
                        if guard.len() < MAX_OUTPUT_BYTES * 2 {
                            let take = n.min(MAX_OUTPUT_BYTES * 2 - guard.len());
                            guard.extend_from_slice(&chunk[..take]);
                        }
                    }
                }
            }
        });
    };
    if let Some(out) = child.stdout.take() {
        spawn_reader(Box::new(out), buf.clone());
    }
    if let Some(err) = child.stderr.take() {
        spawn_reader(Box::new(err), buf.clone());
    }

    state.next_shell += 1;
    let sid = format!("sh-{}", state.next_shell);
    let yield_ms = args["yield_time_ms"]
        .as_u64()
        .unwrap_or(DEFAULT_YIELD_MS)
        .clamp(50, MAX_YIELD_MS);
    let timeout_ms = args["timeout_ms"].as_u64();
    let sh = RunningShell {
        child,
        pgid,
        buf,
        command: command.to_owned(),
    };
    // Emit initial detail so the Agent panel shows the exact command immediately.
    let _ = ctx.stream.send(StreamChunk {
        item_id: ctx.item_id.to_owned(),
        tool_name: "shell".into(),
        label: "Run".into(),
        detail: crate::trace::truncate(command, 200),
        output: String::new(),
    });
    wait_shell(state, sid, sh, yield_ms, timeout_ms, ctx)
}

fn wait_shell(
    state: &mut State,
    sid: String,
    mut sh: RunningShell,
    yield_ms: u64,
    timeout_ms: Option<u64>,
    ctx: &Context<'_>,
) -> Result<Outcome, String> {
    let started = Instant::now();
    let yield_at = started + Duration::from_millis(yield_ms);
    let timeout_at = timeout_ms.map(|ms| started + Duration::from_millis(ms));
    let mut last_streamed = 0usize;
    let mut last_emit = Instant::now();

    loop {
        if ctx.halt.load(Ordering::Acquire) {
            sh.kill_group();
            return Err("Command stopped by Stop.".into());
        }
        if (ctx.paused)() {
            sh.kill_group();
            return Err("Command killed because the run was paused.".into());
        }
        // Stream new output chunks to the Agent panel at most every 80 ms.
        {
            let guard = sh.buf.lock().unwrap();
            if guard.len() > last_streamed && last_emit.elapsed() >= Duration::from_millis(80) {
                last_streamed = guard.len();
                last_emit = Instant::now();
                let preview = String::from_utf8_lossy(&guard).into_owned();
                let _ = ctx.stream.send(StreamChunk {
                    item_id: ctx.item_id.to_owned(),
                    tool_name: "shell".into(),
                    label: "Run".into(),
                    detail: crate::trace::truncate(&sh.command, 200),
                    output: crate::trace::truncate(&preview, 2000),
                });
            }
        }
        match sh.child.try_wait() {
            Ok(Some(status)) => {
                // Give stdout/stderr reader threads a brief moment to flush final bytes.
                thread::sleep(Duration::from_millis(20));
                let raw = String::from_utf8_lossy(&sh.buf.lock().unwrap()).into_owned();
                let output = clip_utf8(&raw, MAX_OUTPUT_BYTES);
                let code = status.code().unwrap_or(-1) as i64;
                let _ = ctx.stream.send(StreamChunk {
                    item_id: ctx.item_id.to_owned(),
                    tool_name: "shell".into(),
                    label: "Run".into(),
                    detail: crate::trace::truncate(&sh.command, 200),
                    output: crate::trace::truncate(&output, 2000),
                });
                let body = json!({
                    "exitCode": code,
                    "output": output,
                })
                .to_string();
                if code == 0 {
                    return Ok(Outcome {
                        result: ToolResult::text(body),
                        exit_code: Some(code),
                    });
                }
                return Ok(Outcome {
                    result: ToolResult::text(format!("Command exited with code {code}.\n{output}")),
                    exit_code: Some(code),
                });
            }
            Ok(None) => {
                let now = Instant::now();
                if timeout_at.is_some_and(|t| now >= t) {
                    sh.kill_group();
                    let raw = String::from_utf8_lossy(&sh.buf.lock().unwrap()).into_owned();
                    return Err(format!(
                        "Command timed out after {} ms.\n{}",
                        timeout_ms.unwrap_or(0),
                        clip_utf8(&raw, MAX_OUTPUT_BYTES)
                    ));
                }
                if now >= yield_at {
                    let raw = String::from_utf8_lossy(&sh.buf.lock().unwrap()).into_owned();
                    let output = clip_utf8(&raw, MAX_OUTPUT_BYTES);
                    state.shells.insert(sid.clone(), sh);
                    return Ok(Outcome {
                        result: ToolResult::text(
                            json!({
                                "status": "running",
                                "session_id": sid,
                                "output": output,
                                "note": "Command is still running. Call shell with action:\"interact\" and session_id to wait for more output, or action:\"stop\" to end it."
                            })
                            .to_string(),
                        ),
                        exit_code: None,
                    });
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                sh.kill_group();
                return Err(format!("Failed waiting for shell command: {e}"));
            }
        }
    }
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn read_file(args: &Value, ctx: &Context<'_>) -> Result<ToolResult, String> {
    if ctx.access.confined() {
        return Err("read_file is outside Editor access. Ask the user to change Access.".into());
    }
    let raw = args["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("read_file requires path.")?;
    let path = resolve_path(ctx.workspace, raw);
    let bytes = fs::read(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if let Some(mime) = image_mime(&path) {
        return Ok(ToolResult {
            text: format!("Read image {} ({} bytes).", path.display(), bytes.len()),
            images: vec![(mime.into(), bytes)],
        });
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = args["start_line"]
        .as_u64()
        .unwrap_or(1)
        .max(1) as usize;
    let count = args["line_count"].as_u64().unwrap_or(400).min(2000) as usize;
    let from = (start - 1).min(total);
    let to = (from + count).min(total);
    let mut out = String::new();
    for (i, line) in lines[from..to].iter().enumerate() {
        if out.len() >= MAX_READ_BYTES {
            out.push_str(&format!("... [truncated at {} KB]\n", MAX_READ_BYTES / 1024));
            break;
        }
        out.push_str(&format!("{:>5}| {}\n", from + i + 1, line));
    }
    if to < total {
        out.push_str(&format!(
            "[lines {}-{} of {}; pass start_line:{} to continue]",
            from + 1,
            to,
            total,
            to + 1
        ));
    }
    Ok(ToolResult::text(out))
}

fn write_file(args: &Value, ctx: &mut Context<'_>) -> Result<ToolResult, String> {
    let raw = args["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("write_file requires path.")?;
    let content = args["content"]
        .as_str()
        .ok_or("write_file requires content string.")?;
    let path = resolve_path(ctx.workspace, raw);
    require_write_permission(ctx, &path, "Write file")?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create directory {}: {e}", parent.display()))?;
    }
    fs::write(&path, content).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    Ok(ToolResult::text(
        json!({"ok": true, "path": path.display().to_string(), "bytes": content.len()}).to_string(),
    ))
}

fn edit_file(args: &Value, ctx: &mut Context<'_>) -> Result<ToolResult, String> {
    let raw = args["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("edit_file requires path.")?;
    let old = args["old_string"]
        .as_str()
        .ok_or("edit_file requires old_string.")?;
    let new = args["new_string"]
        .as_str()
        .ok_or("edit_file requires new_string.")?;
    if old == new {
        return Err("old_string and new_string must differ.".into());
    }
    let replace_all = args["replace_all"] == true;
    let path = resolve_path(ctx.workspace, raw);
    require_write_permission(ctx, &path, "Edit file")?;
    let current =
        fs::read_to_string(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let count = current.matches(old).count();
    if count == 0 {
        return Err(format!("old_string not found in {}.", path.display()));
    }
    if count > 1 && !replace_all {
        return Err(format!(
            "old_string matched {count} times in {}. Provide more context or pass replace_all:true.",
            path.display()
        ));
    }
    let updated = if replace_all {
        current.replace(old, new)
    } else {
        current.replacen(old, new, 1)
    };
    fs::write(&path, &updated).map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    Ok(ToolResult::text(
        json!({"ok": true, "path": path.display().to_string(), "replacements": if replace_all { count } else { 1 }})
            .to_string(),
    ))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    // Support simple brace expansion `{a,b}` once.
    if let Some(open) = pattern.find('{')
        && let Some(rel_close) = pattern[open + 1..].find('}')
    {
        let close = open + 1 + rel_close;
        let prefix = &pattern[..open];
        let suffix = &pattern[close + 1..];
        return pattern[open + 1..close]
            .split(',')
            .any(|alt| glob_match(&format!("{prefix}{alt}{suffix}"), text));
    }
    glob_match_parts(pattern.as_bytes(), text.as_bytes())
}

fn glob_match_parts(pat: &[u8], txt: &[u8]) -> bool {
    if pat.is_empty() {
        return txt.is_empty();
    }
    if pat.len() >= 2 && pat[0] == b'*' && pat[1] == b'*' {
        let rest = if pat.len() >= 3 && pat[2] == b'/' {
            &pat[3..]
        } else {
            &pat[2..]
        };
        if glob_match_parts(rest, txt) {
            return true;
        }
        for i in 0..txt.len() {
            if glob_match_parts(rest, &txt[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    if pat[0] == b'*' {
        if glob_match_parts(&pat[1..], txt) {
            return true;
        }
        for i in 0..txt.len() {
            if txt[i] == b'/' {
                break;
            }
            if glob_match_parts(&pat[1..], &txt[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    if pat[0] == b'?' {
        return !txt.is_empty() && txt[0] != b'/' && glob_match_parts(&pat[1..], &txt[1..]);
    }
    !txt.is_empty() && pat[0] == txt[0] && glob_match_parts(&pat[1..], &txt[1..])
}

fn walk_files(root: &Path, base: &Path, skip_hidden: bool, out: &mut Vec<PathBuf>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut items: Vec<_> = entries.filter_map(|e| e.ok()).collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        if out.len() >= limit {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            if skip_hidden && matches!(name_str.as_ref(), ".git" | "node_modules" | "target") {
                continue;
            }
            walk_files(&path, base, skip_hidden, out, limit);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

fn glob_files(args: &Value, ctx: &Context<'_>) -> Result<ToolResult, String> {
    if ctx.access.confined() {
        return Err("glob_files is outside Editor access. Ask the user to change Access.".into());
    }
    let pattern = args["pattern"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("glob_files requires pattern.")?;
    let root = args["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|p| resolve_path(ctx.workspace, p))
        .unwrap_or_else(|| ctx.workspace.to_path_buf());
    let mode = args["mode"].as_str().unwrap_or("list");
    let mut all = Vec::new();
    walk_files(&root, &root, true, &mut all, 20_000);
    let mut matched = Vec::new();
    for p in all {
        let rel = p
            .strip_prefix(&root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        if glob_match(pattern, &rel) || (!pattern.contains('/') && glob_match(&format!("**/{pattern}"), &rel)) {
            matched.push(rel);
        }
    }
    if mode == "count" {
        return Ok(ToolResult::text(
            json!({"count": matched.len()}).to_string(),
        ));
    }
    let total = matched.len();
    matched.truncate(500);
    Ok(ToolResult::text(
        json!({"matches": matched, "total": total}).to_string(),
    ))
}

fn grep_files(args: &Value, ctx: &Context<'_>) -> Result<ToolResult, String> {
    if ctx.access.confined() {
        return Err("grep_files is outside Editor access. Ask the user to change Access.".into());
    }
    let query = args["query"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("grep_files requires non-empty query.")?;
    let root = args["path"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|p| resolve_path(ctx.workspace, p))
        .unwrap_or_else(|| ctx.workspace.to_path_buf());
    let glob_filter = args["glob"].as_str().filter(|s| !s.trim().is_empty());
    let case_sensitive = args["case_sensitive"].as_bool().unwrap_or(true);
    let max_results = args["max_results"].as_u64().unwrap_or(100).min(500) as usize;
    let needle = if case_sensitive {
        query.to_owned()
    } else {
        query.to_lowercase()
    };
    let mut files = Vec::new();
    if root.is_file() {
        files.push(root.clone());
    } else {
        walk_files(&root, &root, true, &mut files, 10_000);
    }
    let mut matches = Vec::new();
    for file in files {
        if matches.len() >= max_results {
            break;
        }
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(pat) = glob_filter
            && !glob_match(pat, &rel)
            && !(!pat.contains('/') && glob_match(&format!("**/{pat}"), &rel))
        {
            continue;
        }
        let Ok(meta) = fs::metadata(&file) else { continue };
        if meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else { continue };
        if bytes.iter().take(512).any(|&b| b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (idx, line) in text.lines().enumerate() {
            let hit = if case_sensitive {
                line.contains(&needle)
            } else {
                line.to_lowercase().contains(&needle)
            };
            if hit {
                let shown_path = if root.is_file() {
                    file.display().to_string()
                } else {
                    rel.clone()
                };
                matches.push(format!("{shown_path}:{}: {}", idx + 1, clip_utf8(line, 400)));
                if matches.len() >= max_results {
                    break;
                }
            }
        }
    }
    Ok(ToolResult::text(if matches.is_empty() {
        "No matches found.".into()
    } else {
        matches.join("\n")
    }))
}

fn web_fetch(args: &Value, ctx: &Context<'_>) -> Result<ToolResult, String> {
    if ctx.access.confined() {
        return Err("web_fetch is outside Editor access. Ask the user to change Access.".into());
    }
    let url = args["url"]
        .as_str()
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .ok_or("web_fetch requires an http:// or https:// url.")?;
    let max_chars = args["max_chars"]
        .as_u64()
        .unwrap_or(DEFAULT_FETCH_CHARS as u64)
        .min(64_000) as usize;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Powermove-Aero/1.0")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .map_err(|e| format!("Failed to fetch {url}: {e}"))?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let raw = resp
        .text()
        .map_err(|e| format!("Failed to read response from {url}: {e}"))?;
    let body = if content_type.contains("html") || raw.trim_start().starts_with('<') {
        strip_html(&raw)
    } else {
        raw
    };
    Ok(ToolResult::text(
        json!({
            "url": url,
            "status": status,
            "contentType": content_type,
            "text": clip_utf8(&body, max_chars),
        })
        .to_string(),
    ))
}

fn web_search(args: &Value, ctx: &Context<'_>) -> Result<ToolResult, String> {
    if ctx.access.confined() {
        return Err("web_search is outside Editor access. Ask the user to change Access.".into());
    }
    let query = args["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("web_search requires a non-empty query.")?;
    let max_results = args["max_results"].as_u64().unwrap_or(5).clamp(1, 10) as usize;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Powermove-Aero/1.0")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let mut url = url::Url::parse("https://html.duckduckgo.com/html/")
        .map_err(|e| format!("URL error: {e}"))?;
    url.query_pairs_mut().append_pair("q", query);
    let html = client
        .get(url)
        .send()
        .map_err(|e| format!("Web search failed: {e}"))?
        .text()
        .map_err(|e| format!("Web search read failed: {e}"))?;
    let results = parse_ddg_html(&html, max_results);
    Ok(ToolResult::text(
        json!({"query": query, "results": results}).to_string(),
    ))
}

fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(65_536));
    let mut chars = html.chars().peekable();
    let mut in_tag = false;
    let mut skip_tag: Option<&'static str> = None;
    let mut tag_buf = String::new();
    while let Some(c) = chars.next() {
        if c == '<' {
            in_tag = true;
            tag_buf.clear();
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
                let lower = tag_buf.trim().to_ascii_lowercase();
                if lower.starts_with("script") {
                    skip_tag = Some("script");
                } else if lower.starts_with("style") {
                    skip_tag = Some("style");
                } else if lower.starts_with("/script") && skip_tag == Some("script") {
                    skip_tag = None;
                } else if lower.starts_with("/style") && skip_tag == Some("style") {
                    skip_tag = None;
                } else if matches!(
                    lower.split_whitespace().next().unwrap_or(""),
                    "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "tr"
                ) && !out.ends_with('\n')
                {
                    out.push('\n');
                }
            } else if tag_buf.len() < 32 {
                tag_buf.push(c);
            }
            continue;
        }
        if skip_tag.is_some() {
            continue;
        }
        out.push(c);
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_ddg_html(html: &str, limit: usize) -> Vec<Value> {
    let mut out = Vec::new();
    let mut rest = html;
    while out.len() < limit {
        let Some(pos) = rest.find("class=\"result__a\"") else {
            break;
        };
        rest = &rest[pos..];
        let href = extract_attr(rest, "href=\"").unwrap_or_default();
        let title = rest
            .find('>')
            .and_then(|s| rest[s + 1..].find("</a>").map(|e| strip_html(&rest[s + 1..s + 1 + e])))
            .unwrap_or_default();
        let snippet = rest
            .find("class=\"result__snippet\"")
            .and_then(|p| {
                let sub = &rest[p..];
                let s = sub.find('>')?;
                let e = sub[s + 1..].find("</")?;
                Some(strip_html(&sub[s + 1..s + 1 + e]))
            })
            .unwrap_or_default();
        if !title.is_empty() || !href.is_empty() {
            out.push(json!({"title": title, "url": href, "snippet": snippet}));
        }
        if let Some(next) = rest.get(16..) {
            rest = next;
        } else {
            break;
        }
    }
    out
}

fn extract_attr<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let i = text.find(key)? + key.len();
    let end = text[i..].find('"')?;
    Some(&text[i..i + end])
}

fn ask_user_question(args: &Value, ctx: &mut Context<'_>) -> Result<ToolResult, String> {
    let questions = args["questions"]
        .as_array()
        .filter(|q| !q.is_empty() && q.len() <= 4)
        .ok_or("ask_user_question requires 1 to 4 questions.")?;
    let mut formatted = Vec::with_capacity(questions.len());
    for (idx, q) in questions.iter().enumerate() {
        let id = q["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("q{}", idx + 1));
        let header = q["header"].as_str().unwrap_or("Question");
        let text = q["question"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Each question needs text.")?;
        let options = q["options"]
            .as_array()
            .filter(|o| o.len() >= 2)
            .ok_or("Each question needs at least 2 options.")?;
        let opts: Vec<Value> = options
            .iter()
            .map(|o| {
                json!({
                    "label": o["label"].as_str().unwrap_or(""),
                    "description": o["description"].as_str().unwrap_or(""),
                })
            })
            .collect();
        formatted.push(json!({
            "id": id,
            "header": header,
            "question": text,
            "options": opts,
            "multiSelect": q["multiSelect"] == true,
            "allowOther": true,
            "secret": false,
        }));
    }
    let card = json!({
        "kind": "question",
        "itemId": ctx.item_id,
        "transport": "reply",
        "blocking": true,
        "questions": formatted,
    });
    let answers = (ctx.ask_user)(card)?;
    Ok(ToolResult::text(json!({"answers": answers}).to_string()))
}

fn run_subagent(state: &mut State, args: &Value, ctx: &mut Context<'_>) -> Result<ToolResult, String> {
    if ctx.subagent_depth >= 1 {
        return Err("Sub-agents cannot spawn nested sub-agents.".into());
    }
    let action = args["action"].as_str().unwrap_or("run");
    if action == "status" {
        return Ok(ToolResult::text(
            json!({"agents": state.subagents}).to_string(),
        ));
    }
    if action == "close" {
        let name = args["agent"].as_str().unwrap_or("default");
        state.subagents.remove(name);
        return Ok(ToolResult::text(
            json!({"closed": name}).to_string(),
        ));
    }
    let agent_name = args["agent"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("worker")
        .to_owned();
    let prompt = args["message"]
        .as_str()
        .or_else(|| args["prompt"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("agent requires prompt or message.")?;
    let custom_instructions = args["instructions"]
        .as_str()
        .unwrap_or("You are a focused Aero sub-agent. Complete the assigned task concisely and report your findings.");

    let child_dir = ctx.scope.join("subagents").join(&agent_name);
    let _ = fs::create_dir_all(&child_dir);
    let dir_str = child_dir
        .to_str()
        .ok_or("Sub-agent path is not valid UTF-8.")?;
    let err = |e: pm_aero_core::Error| e.to_string();
    let model_name = ctx.model.name("fake/model");
    // Give the sub-agent the coding tools (without recursive `agent` or `ask_user_question`).
    let child_tools: Vec<Tool<'static>> = coding_tools(ctx.access)
        .into_iter()
        .filter(|t| t.name != "agent" && t.name != "ask_user_question")
        .collect();
    let (cb_tx, cb_rx) = mpsc::channel::<ToolLease>();
    struct ChildHost(mpsc::Sender<ToolLease>);
    impl Host for ChildHost {
        fn tool_call(&self, tool: ToolLease) {
            let _ = self.0.send(tool);
        }
    }
    let mut runtime = Runtime::create(
        &Config {
            provider: ctx.model.provider(),
            configured_providers_json: ctx.model.configured(),
            model: model_name,
            endpoint_url: ctx.model.endpoint(),
            home: dir_str,
            workspace_root: ctx.workspace.to_str().unwrap_or(dir_str),
            instructions: custom_instructions,
            tools: &child_tools,
            max_agent_steps: 16,
            max_concurrent_tools: 1,
            ..Config::default()
        },
        Arc::new(ChildHost(cb_tx)),
    )
    .map_err(err)?;
    let opening = runtime.open_session("").map_err(err)?;
    let deadline = Instant::now() + Duration::from_secs(120);
    wait_open(&mut runtime, ctx.model, opening, (model_name, ""), deadline)?;
    runtime.prompt(prompt, "subagent-turn").map_err(err)?;
    let remote = runtime.remote();
    let mut child_state = State::default();
    let mut text = String::new();
    while Instant::now() < deadline {
        if ctx.halt.load(Ordering::Acquire) {
            child_state.kill_all_shells();
            return Err("Sub-agent stopped.".into());
        }
        for tool in cb_rx.try_iter() {
            let mut sub_ctx = Context {
                workspace: ctx.workspace,
                scope: &child_dir,
                access: ctx.access,
                approval: ctx.approval,
                item_id: ctx.item_id,
                halt: ctx.halt,
                paused: ctx.paused,
                model: ctx.model,
                user_mcp: ctx.user_mcp,
                stream: ctx.stream,
                approve: ctx.approve,
                ask_user: ctx.ask_user,
                subagent_depth: ctx.subagent_depth + 1,
            };
            let res = call(&mut child_state, tool.name(), tool.input_json(), &mut sub_ctx);
            match res {
                Ok(out) => {
                    let _ = answer_tool(tool, &out.result.text, &[], false);
                }
                Err(e) => {
                    let _ = answer_tool(tool, &e, &[], true);
                }
            }
        }
        if let Some(fetch) = runtime.fetches.take().map_err(err)? {
            if fetch.purpose == pm_aero_core::Purpose::Catalog {
                model::catalog(ctx.model, remote, fetch.fetch, fetch.url, model_name, "");
            } else {
                let (id, url, body) = (fetch.fetch, fetch.url.to_owned(), fetch.body.to_vec());
                let headers: Vec<_> = fetch
                    .headers()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
                let model = ctx.model.clone();
                thread::spawn(move || model::deliver(&model, remote, id, &url, &headers, &body));
            }
        }
        let mut done: Option<Result<String, String>> = None;
        for event in runtime.events.drain().map_err(err)? {
            match event {
                pm_aero_core::Event::TextDelta { text: delta, .. } => text.push_str(delta),
                pm_aero_core::Event::TurnEnd {
                    reason: StopReason::EndTurn,
                    ..
                } => {
                    done = Some(Ok(std::mem::take(&mut text)));
                    break;
                }
                pm_aero_core::Event::TurnEnd { reason, .. } => {
                    done = Some(Err(format!("Sub-agent '{agent_name}' stopped: {reason:?}")));
                    break;
                }
                pm_aero_core::Event::Error { message, .. } => {
                    done = Some(Err(message.into()));
                    break;
                }
                _ => {}
            }
        }
        if let Some(outcome) = done {
            child_state.kill_all_shells();
            runtime.close();
            return match outcome {
                Ok(report) => {
                    state.subagents.insert(agent_name.clone(), "idle".into());
                    Ok(ToolResult::text(
                        json!({"agent": agent_name, "result": report}).to_string(),
                    ))
                }
                Err(e) => Err(e),
            };
        }
        wait_ready(&runtime);
    }
    child_state.kill_all_shells();
    runtime.close();
    Err(format!("Sub-agent '{agent_name}' exceeded its time limit."))
}

fn skill_dirs(workspace: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        workspace.join(".devin/skills"),
        workspace.join(".claude/skills"),
        workspace.join(".agents/skills"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".config/devin/skills"));
        dirs.push(home.join(".agents/skills"));
        dirs.push(home.join(".claude/skills"));
    }
    dirs
}

fn discover_skills(workspace: &Path) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    for dir in skill_dirs(workspace) {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path().join("SKILL.md");
            if path.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                found.entry(name).or_insert(path);
            }
        }
    }
    found
}

/// Whether `path` is in the folder of `skill` (its SKILL.md), wherever links lead.
fn beside(skill: &Path, path: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).ok();
    skill.parent().and_then(real).zip(real(path)).is_some_and(|(folder, path)| path.starts_with(folder))
}
fn run_skill(args: &Value, workspace: &Path, access: Access) -> Result<ToolResult, String> {
    let action = args["action"].as_str().unwrap_or("list");
    // The editing skills every agent shares come first (pm.skills reads the
    // same library); workspace and home skill folders follow.
    let editing = crate::skills::library();
    let skills = discover_skills(workspace);
    match action {
        "list" => {
            let list: Vec<Value> = editing
                .iter()
                .map(|s| json!({"name": s.name, "description": s.description, "source": s.source.name()}))
                .chain(
                    skills
                        .iter()
                        .filter(|(name, _)| !editing.iter().any(|s| &s.name == *name))
                        .map(|(name, path)| json!({"name": name, "path": path.display().to_string()})),
                )
                .collect();
            Ok(ToolResult::text(json!({"skills": list}).to_string()))
        }
        "read" => {
            let path = if let Some(raw) = args["path"].as_str().filter(|s| !s.is_empty()) {
                resolve_path(workspace, raw)
            } else if let Some(name) = args["name"].as_str().filter(|s| !s.is_empty()) {
                if let Some(skill) = editing.into_iter().find(|s| s.name == name) {
                    return Ok(ToolResult::text(clip_utf8(&skill.text, MAX_READ_BYTES)));
                }
                skills
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("No skill named '{name}'."))?
            } else {
                return Err("skill read requires name or path.".into());
            };
            // Without file tools, a path is only for what a skill brings along.
            if access.confined() && !skills.values().any(|skill| beside(skill, &path)) {
                return Err("That path isn't part of a skill, and other files are outside Editor access.".into());
            }
            let text =
                fs::read_to_string(&path).map_err(|e| format!("Cannot read skill {}: {e}", path.display()))?;
            Ok(ToolResult::text(clip_utf8(&text, MAX_READ_BYTES)))
        }
        other => Err(format!("Unsupported skill action '{other}'. Use list or read.")),
    }
}

fn run_mcp(args: &Value, access: Access, loaded: &crate::user_mcp::Loaded) -> Result<ToolResult, String> {
    if access.confined() {
        return Err("External MCP servers are outside Editor access.".into());
    }
    let action = args["action"].as_str().unwrap_or("list");
    if action == "list" {
        let names: Vec<&str> = loaded.servers.keys().map(String::as_str).collect();
        return Ok(ToolResult::text(
            json!({"servers": names, "warnings": loaded.warnings}).to_string(),
        ));
    }
    let server_name = args["server"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("mcp requires server name.")?;
    let spec = loaded
        .servers
        .get(server_name)
        .ok_or_else(|| format!("No configured MCP server named '{server_name}'."))?;
    let cmd_str = spec["command"]
        .as_str()
        .ok_or_else(|| format!("MCP server '{server_name}' is missing command."))?;
    let cmd_args: Vec<String> = spec["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut cmd = Command::new(cmd_str);
    cmd.args(&cmd_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(env_map) = spec["env"].as_object() {
        for (k, v) in env_map {
            if let Some(s) = v.as_str() {
                cmd.env(k, s);
            }
        }
    }
    let mut child = crate::child::own_signals(&mut cmd)
        .spawn()
        .map_err(|e| format!("Failed to start MCP server '{server_name}': {e}"))?;
    let mut stdin = child.stdin.take().ok_or("MCP server stdin unavailable")?;
    let stdout = child.stdout.take().ok_or("MCP server stdout unavailable")?;
    let mut reader = BufReader::new(stdout);
    let rpc = |stdin: &mut std::process::ChildStdin,
               reader: &mut BufReader<std::process::ChildStdout>,
               id: u64,
               method: &str,
               params: Value|
     -> Result<Value, String> {
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").map_err(|e| format!("MCP write failed: {e}"))?;
        stdin.flush().map_err(|e| format!("MCP flush failed: {e}"))?;
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .map_err(|e| format!("MCP read failed: {e}"))?;
            if n == 0 {
                return Err(format!("MCP server '{server_name}' closed unexpectedly."));
            }
            if let Ok(val) = serde_json::from_str::<Value>(&line)
                && val.get("id").and_then(Value::as_u64) == Some(id)
            {
                return Ok(val);
            }
        }
    };
    let _ = rpc(
        &mut stdin,
        &mut reader,
        1,
        "initialize",
        json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"powermove-aero","version":"1.0"}}),
    )?;
    let _ = writeln!(
        stdin,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    );
    let _ = stdin.flush();
    let reply = match action {
        "tools" => rpc(&mut stdin, &mut reader, 2, "tools/list", json!({}))?,
        "call" => {
            let tool = args["tool"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("mcp call requires tool name.")?;
            let arguments = args
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            rpc(
                &mut stdin,
                &mut reader,
                2,
                "tools/call",
                json!({"name": tool, "arguments": arguments}),
            )?
        }
        other => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Unsupported mcp action '{other}'. Use list, tools, or call."));
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    if let Some(err) = reply.get("error") {
        return Err(format!("MCP server '{server_name}' error: {err}"));
    }
    Ok(ToolResult::text(
        reply.get("result").cloned().unwrap_or(reply).to_string(),
    ))
}

#[test]
fn aero_mcp_lists_and_calls_only_servers_from_an_opted_in_launch() {
    use crate::{Provider::Aero, launch::Environment};

    let home = std::env::temp_dir().join(format!("pm-aero-mcp-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers":{"fixture":{"command":"never-start-this"}}}"#,
    )
    .unwrap();
    let mut env = Environment::current(home.clone(), vec![], vec![]);
    env.vars = BTreeMap::from([("HOME".into(), home.display().to_string())]);
    let list = |loaded: &crate::user_mcp::Loaded| {
        let reply = run_mcp(&json!({"action":"list"}), Access::Project, loaded).unwrap();
        serde_json::from_str::<Value>(&reply.text).unwrap()["servers"].clone()
    };
    let call = json!({"action":"call","server":"fixture","tool":"read"});
    let off = env.user_servers(Aero, Access::Project);
    assert_eq!(list(&off), json!([]));
    assert!(matches!(run_mcp(&call, Access::Project, &off), Err(e) if e.contains("No configured MCP server")));
    env.user_mcp.store(true, Ordering::Release);
    let on = env.user_servers(Aero, Access::Project);
    assert!(env.user_servers(Aero, Access::Editor).servers.is_empty());
    assert!(run_mcp(&call, Access::Editor, &on).is_err());
    fs::remove_dir_all(home).unwrap();
    assert_eq!(list(&on), json!(["fixture"]));
    assert_eq!(list(&off), json!([]));
}

#[cfg(test)]
#[test]
fn without_file_tools_a_skill_path_is_a_skills_own() {
    let workspace = std::env::temp_dir().join(format!("pm-skill-paths-{}", std::process::id()));
    let _ = fs::remove_dir_all(&workspace);
    let skill = workspace.join(".agents/skills/titles");
    fs::create_dir_all(&skill).unwrap();
    for (file, text) in [("SKILL.md", "Titles"), ("easing.md", "Easing")] {
        fs::write(skill.join(file), text).unwrap();
    }
    fs::write(workspace.join("secret.txt"), "SECRET").unwrap();
    std::os::unix::fs::symlink(workspace.join("secret.txt"), skill.join("link.md")).unwrap();
    let read = |path: &str, access| run_skill(&json!({"action":"read","path":path}), &workspace, access).map(|r| r.text);
    let own = ".agents/skills/titles";
    for access in [Access::Editor, Access::Project] {
        assert_eq!(read(&format!("{own}/SKILL.md"), access).unwrap(), "Titles");
        assert_eq!(read(&format!("{own}/easing.md"), access).unwrap(), "Easing");
    }
    for path in ["secret.txt".to_owned(), format!("{own}/link.md"), format!("{own}/../../../secret.txt")] {
        assert!(read(&path, Access::Editor).unwrap_err().contains("outside Editor access"), "{path}");
        assert_eq!(read(&path, Access::Project).unwrap(), "SECRET");
    }
    fs::remove_dir_all(workspace).unwrap();
}

fn clip_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... [truncated]", &s[..end])
}
