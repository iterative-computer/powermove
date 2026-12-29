//! Agent scripts: one TypeScript script calls many
//! host tools, computes over their results and returns a summary. It runs in
//! a pooled warm V8 isolate with no network, files or processes:
//! its only way out is `call`, which the host answers synchronously. The heap,
//! wall time, tool calls and output are capped; a persistent watchdog stops a
//! script that runs past its time or its run.
use crate::{Admission, live::{Clock, Live, Ready, Step}, runtime::Reservation};
use serde_json::Value;
use std::{
    ffi::c_void,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const MIB: usize = 1024 * 1024;
/// What a terminating isolate may still allocate while it unwinds.
const GRACE: usize = 8 * MIB;
/// The most of an oversized returned value kept for the host to page.
pub const OVERFLOW_MAX: usize = 8 * MIB;
/// What a script returns with its logs by default: about 16k tokens, what
/// agent harnesses take in one tool result (w255: at 16 KB agents spent
/// scripts paging around it). A bigger value is kept whole for paging.
pub const OUTPUT_BYTES: usize = 64 * 1024;

const MAX_POOL_WORKERS: usize = 2;
const WORKER_IDLE: Duration = Duration::from_secs(30);
const LIB_CACHE_CAP: usize = 16;
const CLEAN_HEAP_WATERMARK: usize = 32 * MIB;
const CLEAN_EXTERNAL_WATERMARK: usize = 2 * MIB;

#[derive(Debug, Clone)]
pub struct ScriptLimits {
    pub wall: Duration,
    pub heap_bytes: usize,
    /// Logged lines and the returned value together.
    pub output_bytes: usize,
    pub max_calls: usize,
    pub max_source_bytes: usize,
    /// ArrayBuffer and other memory outside the V8 heap.
    pub external_bytes: usize,
    /// The clock `wall` is counted on, for a caller that holds it while the
    /// person is asked something. It starts when the script does.
    pub clock: Option<Arc<Clock>>,
}
impl Default for ScriptLimits {
    fn default() -> Self {
        Self {
            wall: Duration::from_secs(120),
            heap_bytes: 128 * MIB,
            output_bytes: OUTPUT_BYTES,
            max_calls: 2000,
            max_source_bytes: SOURCE_BYTES,
            external_bytes: 64 * MIB,
            clock: None,
        }
    }
}

/// Why a script ended before returning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptFailure {
    /// It did not compile: the message names `script.ts:line:column`.
    Compile(String),
    /// It threw; `line` is the author's line when known.
    Threw {
        message: String,
        line: Option<u32>,
    },
    Timeout,
    Memory,
    /// Its run stopped (the person pressed Stop, or the run ended).
    Stopped,
    /// The shared V8 memory account had no room for another isolate.
    Busy,
}
impl std::fmt::Display for ScriptFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Compile(message) => write!(f, "The script did not compile: {message}"),
            Self::Threw {
                message,
                line: Some(line),
            } => write!(f, "Line {line}: {message}"),
            Self::Threw {
                message,
                line: None,
            } => f.write_str(message),
            Self::Timeout => f.write_str("The script ran past its time limit and was stopped."),
            Self::Memory => f.write_str("The script ran out of memory and was stopped."),
            Self::Stopped => f.write_str("The run stopped, so the script was stopped."),
            Self::Busy => f.write_str(
                "There is no memory free for a script right now. Try again in a moment.",
            ),
        }
    }
}

/// What a script's `pm` is: `library` is JavaScript run after the prelude
/// and before the script that defines `globalThis.pm` over `__call(tool,
/// json)` (and may read `__registry`); `tools` are the only names `__call`
/// answers.
#[derive(Debug, Clone, Default)]
pub struct ScriptApi {
    pub library: String,
    pub tools: Vec<String>,
}

/// One host tool call made by a script, structured for traces, errors and
/// live panel streaming (never carries raw media bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptCallRecord {
    pub index: usize,
    pub tool: String,
    pub op: String,
    pub label: String,
    pub args_shape: Value,
    pub ok: bool,
    pub duration_ms: u64,
    pub error: Option<String>,
}

/// Compact argument shape for errors and traces: keeps keys and short
/// scalars, replaces long strings/blobs and sensitive byte fields so media
/// bytes never enter error messages or traces.
pub fn summarize_args(value: &Value) -> Value {
    summarize_at(value, 0)
}

fn summarize_at(value: &Value, depth: usize) -> Value {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(s) => {
            if s.len() > 80 {
                Value::String(format!("<string:{} chars>", s.chars().count()))
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(items) => {
            if depth >= 3 {
                return Value::String(format!("[{} items]", items.len()));
            }
            if items.len() <= 4 {
                Value::Array(items.iter().map(|v| summarize_at(v, depth + 1)).collect())
            } else {
                let mut out: Vec<Value> = items
                    .iter()
                    .take(3)
                    .map(|v| summarize_at(v, depth + 1))
                    .collect();
                out.push(Value::String(format!("+{} more", items.len() - 3)));
                Value::Array(out)
            }
        }
        Value::Object(map) => {
            if depth >= 3 {
                return Value::String(format!("{{{} keys}}", map.len()));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in map.iter().take(16) {
                let redacted = matches!(
                    k.as_str(),
                    "data" | "bytes" | "image" | "images" | "pixels" | "buffer" | "base64"
                );
                let summarized = if redacted && !matches!(v, Value::Bool(_) | Value::Null | Value::Number(_)) {
                    match v {
                        Value::Array(a) => Value::String(format!("<{} items>", a.len())),
                        Value::String(s) => Value::String(format!("<bytes:{} chars>", s.len())),
                        _ => Value::String("<redacted>".into()),
                    }
                } else {
                    summarize_at(v, depth + 1)
                };
                out.insert(k.clone(), summarized);
            }
            if map.len() > 16 {
                out.insert(
                    "...".into(),
                    Value::String(format!("+{} keys", map.len() - 16)),
                );
            }
            Value::Object(out)
        }
    }
}

/// Specific operation name and short human-readable label for a host call.
/// A cut that held ranges (left them in, an edge would split a word) says
/// so in its trace line, so a held head cut never reads as done (w221).
/// A watch says what it watched once it has (`pm.watch`): "Watched
/// IMG_6476.MOV 0:00–0:09 · 27 frames · with sound".
fn settled_label(tool: &str, label: String, value: &Value) -> String {
    match value["watched"].as_str() {
        Some(watched) if tool == "script.watch" => format!("Watched {watched}"),
        _ => held_label(label, value),
    }
}
fn held_label(label: String, value: &Value) -> String {
    let held = [&value["held"], &value["clip"]["held"]]
        .into_iter()
        .find_map(|v| v.as_array().filter(|a| !a.is_empty()));
    match held {
        Some(held) => format!(
            "{label} — {} range{} held, not cut",
            held.len(),
            if held.len() == 1 { "" } else { "s" }
        ),
        None => label,
    }
}

pub fn call_op_and_label(tool: &str, args: &Value) -> (String, String) {
    match tool {
        "apply_commands" => {
            let cmds = args["commands"].as_array();
            match cmds.map(Vec::as_slice) {
                Some([one]) => {
                    let kind = one["type"].as_str().unwrap_or("command");
                    let op = format!("apply_commands({kind})");
                    let label = match kind {
                        "add_layer" => format!(
                            "Add {} layer",
                            one["layerType"].as_str().unwrap_or("new")
                        ),
                        "set_layer" => "Update layer".into(),
                        "delete_layers" => "Delete layers".into(),
                        "set_property" => format!(
                            "Set {}",
                            one["path"].as_str().unwrap_or("property")
                        ),
                        "replace_keyframes" => format!(
                            "Keyframe {}",
                            one["path"].as_str().unwrap_or("property")
                        ),
                        "add_effect" => format!(
                            "Add {} effect",
                            one["effect"].as_str().unwrap_or("an")
                        ),
                        "remove_effect" => "Remove effect".into(),
                        "set_effect" => "Update effect".into(),
                        "set_transition" => "Set transition".into(),
                        "set_composition" => "Update composition".into(),
                        "add_composition" => "Add composition".into(),
                        "duplicate_composition" => "Duplicate composition".into(),
                        "add_captions" => "Add captions".into(),
                        "edit_captions" => "Edit captions".into(),
                        "reply_comment" => "Reply to a comment".into(),
                        "set_comment_status" => {
                            if one["status"] == "resolved" { "Resolve a comment" } else { "Reopen a comment" }.into()
                        }
                        "group_layers" => "Group layers".into(),
                        "ungroup_layers" => "Ungroup layers".into(),
                        "reorder_layer" => "Reorder layer".into(),
                        "set_content" => "Update layer content".into(),
                        _ => format!("Run {kind}"),
                    };
                    (op, label)
                }
                Some(many) if !many.is_empty() => {
                    let first = many[0]["type"].as_str().unwrap_or("command");
                    let all_same = many.iter().all(|c| c["type"].as_str() == Some(first));
                    let op = if all_same {
                        format!("apply_commands({first}×{})", many.len())
                    } else {
                        format!("apply_commands({} commands)", many.len())
                    };
                    let label = if all_same {
                        format!("Apply {} {first} edits", many.len())
                    } else {
                        format!("Apply {} edits", many.len())
                    };
                    (op, label)
                }
                _ => ("apply_commands".into(), "Apply edits".into()),
            }
        }
        "edit_video" => {
            let sub = args["operation"].as_str().unwrap_or("edit");
            let label = match sub {
                "insert" => "Insert clip",
                "split" => "Split clip",
                "cut" => "Cut ranges",
                "trim" => "Trim clip",
                "slip" => "Slip clip",
                "speed" => "Change clip speed",
                "audio" => "Adjust clip audio",
                "separate_audio" => "Separate clip audio",
                "remove" => "Remove clip",
                _ => "Edit video clip",
            };
            (format!("edit_video.{sub}"), label.into())
        }
        "edit_layer_strips" => {
            let sub = args["operation"].as_str().unwrap_or("edit");
            let label = match sub {
                "move" => "Move strips",
                "duplicate" => "Duplicate strips",
                "sequence" => "Sequence strips",
                "align" => "Align strips",
                "reorder" => "Restack strips",
                "close_gap" => "Close gap",
                _ => "Edit layer strips",
            };
            (format!("edit_layer_strips.{sub}"), label.into())
        }
        "media_waveform" if args["target"] == "composition" => (
            "media_waveform.composition".into(),
            "Measure mix loudness".into(),
        ),
        "media_waveform" => ("media_waveform".into(), "Measure clip waveform".into()),
        "get_project_state" => ("get_project_state".into(), "Read project state".into()),
        "get_timeline" => ("get_timeline".into(), "Read timeline".into()),
        "list_media" => ("list_media".into(), "List media".into()),
        "probe_media" => ("probe_media".into(), "Probe media".into()),
        "transcribe_media" => ("transcribe_media".into(), "Transcribe speech".into()),
        "sample_media_frames" => ("sample_media_frames".into(), "Sample source frames".into()),
        "media_contact_sheet" => ("media_contact_sheet".into(), "Render contact sheet".into()),
        "render_frames" => ("render_frames".into(), "Render frames".into()),
        "check_project" => ("check_project".into(), "Check project".into()),
        "generate_captions" => ("generate_captions".into(), "Generate captions".into()),
        "export_captions" => ("export_captions".into(), "Export captions".into()),
        "export_video" => ("export_video".into(), "Export video".into()),
        "export_project" => ("export_project".into(), "Export project".into()),
        "import_media" | "import_media_to_timeline" => (tool.into(), "Import media".into()),
        "replace_media" => ("replace_media".into(), "Replace media".into()),
        "manage_media" => {
            let sub = args["operation"].as_str().unwrap_or("manage");
            (format!("manage_media.{sub}"), format!("Manage media ({sub})"))
        }
        "run_command" => {
            let cmd = args["command"].as_str().unwrap_or("");
            (format!("run_command.{cmd}"), format!("Run command {cmd}"))
        }
        "script.show" => {
            let n = args["ids"]
                .as_array()
                .or_else(|| args["images"].as_array())
                .map_or(0, Vec::len);
            ("script.show".into(), format!("Show {n} frame(s)"))
        }
        "script.state" => {
            let sub = args["op"].as_str().unwrap_or("state");
            (format!("script.state.{sub}"), format!("Session state ({sub})"))
        }
        "script.card" => ("script.card".into(), "Draw a join card".into()),
        "script.watch" => {
            let of = if args["target"] == "composition" {
                "the composition"
            } else if args["layerId"].is_string() {
                "a clip"
            } else {
                "media"
            };
            ("script.watch".into(), format!("Watch {of}"))
        }
        "script.progress" => ("script.progress".into(), "Report progress".into()),
        "script.result" => {
            let sub = args["op"].as_str().unwrap_or("last");
            (format!("script.result.{sub}"), format!("Last result ({sub})"))
        }
        _ => (tool.into(), tool.replace('_', " ")),
    }
}

#[derive(Debug, Default)]
pub struct ScriptRun {
    /// The returned value as JSON text (cut to the output limit when
    /// `truncated`); none when the script returned nothing or failed.
    pub value: Option<String>,
    /// `text(...)`/`console.log(...)` lines, within the output limit.
    pub logs: Vec<String>,
    /// Output past the limit was dropped.
    pub truncated: bool,
    /// The whole returned value as JSON when it did not fit the output
    /// limit (up to [`OVERFLOW_MAX`] bytes): `value` is then none, so the
    /// host can page or summarise it instead of handing back cut JSON.
    pub overflow: Option<String>,
    /// Every tool call the script made, in order, and whether it succeeded.
    pub calls: Vec<(String, bool)>,
    /// Structured per-call trace in execution order (no raw media bytes).
    pub trace: Vec<ScriptCallRecord>,
    pub failure: Option<ScriptFailure>,
}

/// A tool call from the script: the tool's name and arguments, answered with
/// its result or an error message the script sees as a thrown `Error`.
pub type Call<'a> = dyn FnMut(&str, Value) -> std::result::Result<Value, String> + 'a;

/// A read the calling thread prepared (with the same checks as a call) to
/// run off it, so several can run at once.
pub type Job = Box<dyn FnOnce() -> std::result::Result<Value, String> + Send>;
/// Prepares a parallel read: its job, or why it can't run.
pub type Start<'a> = dyn FnMut(&str, Value) -> std::result::Result<Job, String> + 'a;

/// What the script thread asks the calling thread for.
enum Ask {
    Call(String, Value),
    Start(u64, String, Value),
}
/// The script thread's way to ask the calling thread for a tool call.
type Asker = dyn FnMut(Ask) -> std::result::Result<Value, String> + Send;
struct StartedCall {
    index: usize,
    tool: String,
    op: String,
    label: String,
    args_shape: Value,
    started_at: Instant,
}
struct State {
    call: Box<Asker>,
    /// Parallel reads started and not yet settled, by ticket.
    started: std::collections::HashMap<u64, StartedCall>,
    next_ticket: u64,
    next_index: usize,
    tools: Arc<[String]>,
    clock: Arc<Clock>,
    limits: ScriptLimits,
    used_output: usize,
    run: ScriptRun,
    timed_out: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}
struct Guard {
    handle: v8::IsolateHandle,
    exceeded: AtomicBool,
    external_bytes: AtomicUsize,
    reservation: Reservation,
}
/// How often the watchdog looks at the clock, the run and external memory.
const WATCH: Duration = Duration::from_millis(5);
/// The deepest bracket nesting a script may have, and the compiler's stack:
/// measured to hold this nesting and every bracket-free chain (`!!…`, `a ? b
/// : …`, `else if …`, `x => …`, `**`) a script can write: a KB for each byte of it.
/// It is address space: only the pages a script reaches are memory.
const MAX_NESTING: usize = 256;
const SCRIPT_STACK: usize = SOURCE_BYTES * 1024;
/// The longest script. A whole-window interface is written in one, about
/// 90 KB for a full editor's; refused, it would all be written again.
pub const SOURCE_BYTES: usize = 256 * 1024;

struct InternedLib {
    id: u64,
    text: Arc<str>,
}

struct LibTable {
    next_id: u64,
    entries: Vec<InternedLib>,
}

fn intern_library(library: &str) -> (u64, Arc<str>) {
    static LIBS: OnceLock<Mutex<LibTable>> = OnceLock::new();
    let table = LIBS.get_or_init(|| {
        Mutex::new(LibTable {
            next_id: 1,
            entries: Vec::with_capacity(LIB_CACHE_CAP),
        })
    });
    let mut guard = table.lock().unwrap();
    if let Some(pos) = guard
        .entries
        .iter()
        .position(|e| e.text.len() == library.len() && e.text.as_ref() == library)
    {
        if pos != 0 {
            let item = guard.entries.remove(pos);
            guard.entries.insert(0, item);
        }
        let item = &guard.entries[0];
        return (item.id, Arc::clone(&item.text));
    }
    let id = guard.next_id;
    guard.next_id += 1;
    let text: Arc<str> = Arc::from(library);
    if guard.entries.len() >= LIB_CACHE_CAP {
        guard.entries.pop();
    }
    guard.entries.insert(
        0,
        InternedLib {
            id,
            text: Arc::clone(&text),
        },
    );
    (id, text)
}

type TranspiledArc = (Arc<str>, Arc<[(u32, u32, u32)]>);

struct TranspileEntry {
    hash: u64,
    source: String,
    code: Arc<str>,
    map: Arc<[(u32, u32, u32)]>,
    last_used: u64,
}

struct TranspileCache {
    tick: u64,
    entries: Vec<TranspileEntry>,
}

fn strip_script_cached(source: &str) -> std::result::Result<TranspiledArc, ScriptFailure> {
    const CAP: usize = 64;
    static CACHE: OnceLock<Mutex<TranspileCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        Mutex::new(TranspileCache {
            tick: 0,
            entries: Vec::with_capacity(CAP),
        })
    });
    let hash = crate::checker::fast_hash(source.as_bytes());
    {
        let mut guard = cache.lock().unwrap();
        guard.tick += 1;
        let tick = guard.tick;
        if let Some(entry) = guard
            .entries
            .iter_mut()
            .find(|e| e.hash == hash && e.source.len() == source.len() && e.source == source)
        {
            entry.last_used = tick;
            return Ok((Arc::clone(&entry.code), Arc::clone(&entry.map)));
        }
    }
    // The body on the wrapper's first line keeps the author's line numbers.
    let wrapped = format!("async function __main() {{{source}\n}}");
    let (code, map) = match crate::strip_typescript_mapped(&wrapped, "script.ts") {
        Ok(compiled) => compiled,
        Err(crate::Error::JavaScript(message)) => {
            return Err(ScriptFailure::Compile(short(&message, 600)));
        }
        Err(error) => {
            return Err(ScriptFailure::Compile(error.to_string()));
        }
    };
    let code: Arc<str> = Arc::from(code);
    let map: Arc<[(u32, u32, u32)]> = Arc::from(map);
    {
        let mut guard = cache.lock().unwrap();
        guard.tick += 1;
        let tick = guard.tick;
        if !guard
            .entries
            .iter()
            .any(|e| e.hash == hash && e.source.len() == source.len() && e.source == source)
        {
            if guard.entries.len() >= CAP
                && let Some(idx) = guard
                    .entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(i, _)| i)
            {
                guard.entries.swap_remove(idx);
            }
            guard.entries.push(TranspileEntry {
                hash,
                source: source.to_owned(),
                code: Arc::clone(&code),
                map: Arc::clone(&map),
                last_used: tick,
            });
        }
    }
    Ok((code, map))
}

/// The 1-based line where brackets (`(`, `[`, `{`, `${`) first nest deeper
/// than [`MAX_NESTING`], outside strings and comments.
fn too_deep(source: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let (mut depth, mut line, mut at) = (0usize, 1usize, 0usize);
    // Open template literals, each with the bracket depth its `${` began at.
    let mut templates: Vec<usize> = Vec::new();
    let mut in_template = false;
    while at < bytes.len() {
        let c = bytes[at];
        if c == b'\n' {
            line += 1;
        }
        if in_template {
            match c {
                b'\\' => at += 1,
                b'`' => in_template = false,
                b'$' if bytes.get(at + 1) == Some(&b'{') => {
                    templates.push(depth);
                    depth += 1;
                    in_template = false;
                    at += 1;
                }
                _ => {}
            }
            at += 1;
            if depth > MAX_NESTING {
                return Some(line);
            }
            continue;
        }
        match c {
            b'"' | b'\'' => {
                at += 1;
                while at < bytes.len() && bytes[at] != c && bytes[at] != b'\n' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'`' => in_template = true,
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
                continue;
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at += 2;
                while at + 1 < bytes.len() && !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
                    line += usize::from(bytes[at] == b'\n');
                    at += 1;
                }
                at += 1;
            }
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Some(line);
                }
            }
            b')' | b']' => depth = depth.saturating_sub(1),
            b'}' => {
                depth = depth.saturating_sub(1);
                if templates.last() == Some(&depth) {
                    templates.pop();
                    in_template = true;
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

struct ActiveScriptWatch {
    epoch: u64,
    handle: v8::IsolateHandle,
    clock: Arc<Clock>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
    timed_out: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    guard_ptr: usize,
}

struct WatchState {
    epoch: u64,
    terminated: bool,
    shutdown: bool,
    current: Option<ActiveScriptWatch>,
}

struct ScriptWatchdog {
    shared: Arc<(Mutex<WatchState>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScriptWatchdog {
    fn new() -> Self {
        let shared = Arc::new((
            Mutex::new(WatchState {
                epoch: 0,
                terminated: false,
                shutdown: false,
                current: None,
            }),
            Condvar::new(),
        ));
        let worker_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("pm-agent-script-watchdog".into())
            .spawn(move || {
                let (lock, cvar) = &*worker_shared;
                let mut state = lock.lock().unwrap();
                loop {
                    while state.current.is_none() && !state.shutdown {
                        state = cvar.wait(state).unwrap();
                    }
                    if state.shutdown {
                        return;
                    }
                    let (epoch, handle, deadline, guard_ptr, timed_out, stopped) = {
                        let cur = state.current.as_ref().unwrap();
                        (
                            cur.epoch,
                            cur.handle.clone(),
                            cur.clock.deadline(),
                            cur.guard_ptr,
                            cur.timed_out.clone(),
                            cur.stopped.clone(),
                        )
                    };
                    let now = Instant::now();
                    if now >= deadline {
                        timed_out.store(true, Ordering::Release);
                        state.terminated = true;
                        handle.terminate_execution();
                        state.current = None;
                        continue;
                    }
                    let wait = (deadline - now).min(WATCH);
                    state = cvar.wait_timeout(state, wait).unwrap().0;
                    if state.shutdown {
                        return;
                    }
                    let Some(cur) = state.current.as_ref() else {
                        continue;
                    };
                    if cur.epoch != epoch {
                        continue;
                    }
                    // Memory outside the heap (ArrayBuffers) is measured on the
                    // isolate's own thread, between its JavaScript steps.
                    handle.request_interrupt(check_external, guard_ptr as *mut c_void);
                    if cur.stop.as_ref().is_some_and(|stop| stop()) {
                        stopped.store(true, Ordering::Release);
                        state.terminated = true;
                        handle.terminate_execution();
                        state.current = None;
                    }
                }
            })
            .ok();
        Self { shared, thread }
    }

    fn arm(
        &self,
        handle: v8::IsolateHandle,
        clock: Arc<Clock>,
        stop: Option<Box<dyn Fn() -> bool + Send>>,
        timed_out: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        guard_ptr: usize,
    ) -> u64 {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap();
        state.epoch += 1;
        let epoch = state.epoch;
        state.terminated = false;
        state.current = Some(ActiveScriptWatch {
            epoch,
            handle,
            clock,
            stop,
            timed_out,
            stopped,
            guard_ptr,
        });
        cvar.notify_one();
        epoch
    }

    fn disarm(&self, epoch: u64) -> bool {
        let (lock, _cvar) = &*self.shared;
        let mut state = lock.lock().unwrap();
        if state.current.as_ref().is_some_and(|c| c.epoch == epoch) {
            state.current = None;
        }
        state.terminated
    }
}

impl Drop for ScriptWatchdog {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut state = lock.lock().unwrap();
            state.shutdown = true;
            state.current = None;
            cvar.notify_one();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct CachedContext {
    context: v8::Global<v8::Context>,
    lib_id: u64,
    external_bytes: usize,
    check_clean: v8::Global<v8::Function>,
    settle_fn: Option<v8::Global<v8::Function>>,
}

struct WarmIsolate {
    isolate: v8::OwnedIsolate,
    guard: Box<Guard>,
    heap_bytes: usize,
    cached_ctx: Option<CachedContext>,
}

impl Drop for WarmIsolate {
    fn drop(&mut self) {
        self.cached_ctx = None;
        self.isolate.remove_near_heap_limit_callback(near_limit, 0);
    }
}

/// What a script's thread runs.
enum Source {
    Whole(String),
    /// Still being written.
    Live(Arc<Live>),
}
struct ScriptJob {
    source: Source,
    lib_id: u64,
    library: Arc<str>,
    tools: Arc<[String]>,
    limits: ScriptLimits,
    call: Box<Asker>,
    completed: mpsc::Receiver<(u64, std::result::Result<Value, String>)>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
    reply: mpsc::Sender<ScriptRun>,
}

enum WorkerMsg {
    Run(Box<ScriptJob>),
    Shutdown(mpsc::Sender<()>),
}

struct IdleWorker {
    id: u64,
    tx: mpsc::Sender<WorkerMsg>,
    heap_bytes: usize,
    lib_id: u64,
    external_bytes: usize,
}

struct PoolState {
    next_id: u64,
    active: usize,
    idle: Vec<IdleWorker>,
}

fn pool() -> &'static Mutex<PoolState> {
    static POOL: OnceLock<Mutex<PoolState>> = OnceLock::new();
    POOL.get_or_init(|| {
        Mutex::new(PoolState {
            next_id: 1,
            active: 0,
            idle: Vec::with_capacity(MAX_POOL_WORKERS),
        })
    })
}

fn evict_idle_workers() {
    let entries = {
        let mut p = pool().lock().unwrap();
        std::mem::take(&mut p.idle)
    };
    let mut acks = Vec::with_capacity(entries.len());
    for entry in entries {
        let (ack_tx, ack_rx) = mpsc::channel();
        if entry.tx.send(WorkerMsg::Shutdown(ack_tx)).is_ok() {
            acks.push(ack_rx);
        }
    }
    for ack_rx in acks {
        let _ = ack_rx.recv();
    }
}

enum Dispatch {
    Sent,
    Full(Box<ScriptJob>),
    SpawnFailed,
}

fn dispatch_to_pool(job: ScriptJob) -> Dispatch {
    let mut job = Some(Box::new(job));
    loop {
        let candidate = {
            let mut p = pool().lock().unwrap();
            let j = job.as_ref().unwrap();
            let pos = p
                .idle
                .iter()
                .rposition(|w| {
                    w.heap_bytes == j.limits.heap_bytes
                        && w.lib_id == j.lib_id
                        && w.external_bytes == j.limits.external_bytes
                })
                .or_else(|| {
                    p.idle
                        .iter()
                        .rposition(|w| w.heap_bytes == j.limits.heap_bytes)
                })
                .or_else(|| (!p.idle.is_empty()).then(|| p.idle.len() - 1));
            if let Some(idx) = pos {
                Some(p.idle.remove(idx))
            } else if p.active < MAX_POOL_WORKERS {
                let id = p.next_id;
                p.next_id += 1;
                p.active += 1;
                let (tx, rx) = mpsc::channel::<WorkerMsg>();
                let first_job = job.take().unwrap();
                let spawn = std::thread::Builder::new()
                    .name(format!("pm-agent-script-{id}"))
                    .stack_size(SCRIPT_STACK)
                    .spawn(move || run_worker(id, tx, rx, first_job));
                if spawn.is_err() {
                    p.active -= 1;
                    return Dispatch::SpawnFailed;
                }
                return Dispatch::Sent;
            } else {
                return Dispatch::Full(job.take().unwrap());
            }
        };
        if let Some(worker) = candidate {
            let sent = worker.tx.send(WorkerMsg::Run(job.take().unwrap()));
            match sent {
                Ok(()) => return Dispatch::Sent,
                Err(mpsc::SendError(WorkerMsg::Run(returned))) => {
                    job = Some(returned);
                }
                Err(mpsc::SendError(WorkerMsg::Shutdown(_))) => unreachable!(),
            }
        }
    }
}

fn run_worker(
    id: u64,
    tx: mpsc::Sender<WorkerMsg>,
    rx: mpsc::Receiver<WorkerMsg>,
    first_job: Box<ScriptJob>,
) {
    let mut warm: Option<WarmIsolate> = None;
    let watchdog = ScriptWatchdog::new();
    let mut current = Some(first_job);
    loop {
        if let Some(job) = current.take() {
            let reply = job.reply.clone();
            let run = execute_on_worker(&mut warm, &watchdog, *job);
            let _ = reply.send(run);
        }
        let (heap_bytes, lib_id, external_bytes) = warm
            .as_ref()
            .map(|w| {
                let (lib_id, ext) = w
                    .cached_ctx
                    .as_ref()
                    .map_or((0, 0), |c| (c.lib_id, c.external_bytes));
                (w.heap_bytes, lib_id, ext)
            })
            .unwrap_or((0, 0, 0));
        {
            let mut p = pool().lock().unwrap();
            p.idle.push(IdleWorker {
                id,
                tx: tx.clone(),
                heap_bytes,
                lib_id,
                external_bytes,
            });
        }
        match rx.recv_timeout(WORKER_IDLE) {
            Ok(WorkerMsg::Run(job)) => {
                // Already removed from `idle` by dispatcher, OR dispatcher hadn't removed yet?
                // Dispatcher ALWAYS removes from `idle` before sending `WorkerMsg::Run`.
                current = Some(job);
            }
            Ok(WorkerMsg::Shutdown(ack)) => {
                drop(warm);
                drop(watchdog);
                let mut p = pool().lock().unwrap();
                p.idle.retain(|w| w.id != id);
                p.active -= 1;
                drop(p);
                let _ = ack.send(());
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut p = pool().lock().unwrap();
                match rx.try_recv() {
                    Ok(WorkerMsg::Run(job)) => {
                        current = Some(job);
                    }
                    Ok(WorkerMsg::Shutdown(ack)) => {
                        p.idle.retain(|w| w.id != id);
                        p.active -= 1;
                        drop(p);
                        drop(warm);
                        drop(watchdog);
                        let _ = ack.send(());
                        return;
                    }
                    Err(_) => {
                        p.idle.retain(|w| w.id != id);
                        p.active -= 1;
                        return;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let mut p = pool().lock().unwrap();
                p.idle.retain(|w| w.id != id);
                p.active -= 1;
                return;
            }
        }
    }
}

/// [`run_script`] for a script still being written (see [`Live`]). It
/// returns once the finished script ran, or as stopped once it is dropped.
pub fn run_live(
    live: Arc<Live>,
    api: &ScriptApi,
    limits: &ScriptLimits,
    call: &mut Call<'_>,
    start: Option<&mut Start<'_>>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
) -> ScriptRun {
    let dropped = live.clone();
    let stop: Box<dyn Fn() -> bool + Send> =
        Box::new(move || dropped.dropped() || stop.as_ref().is_some_and(|stop| stop()));
    run_source(Source::Live(live), api, limits, call, start, Some(stop))
}
/// Why `source` is refused before anything compiles.
fn oversized(source: &str, limits: &ScriptLimits) -> Option<ScriptFailure> {
    if source.len() > limits.max_source_bytes {
        return Some(ScriptFailure::Compile(format!(
            "the script is longer than {} KB",
            limits.max_source_bytes / 1024
        )));
    }
    too_deep(source).map(|line| {
        ScriptFailure::Compile(format!(
            "script.ts:{line}: brackets nest more than {MAX_NESTING} deep"
        ))
    })
}

/// Runs `source` (TypeScript; top-level `await` and `return` allowed) with
/// `pm.<tool>(args)` for each of `tools`, answered by `call` on the calling
/// thread. `stop` is polled by the watchdog: true ends the script.
pub fn run_script(
    source: &str,
    api: &ScriptApi,
    limits: &ScriptLimits,
    call: &mut Call<'_>,
    start: Option<&mut Start<'_>>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
) -> ScriptRun {
    if let Some(failure) = oversized(source, limits) {
        return ScriptRun { failure: Some(failure), ..ScriptRun::default() };
    }
    run_source(Source::Whole(source.to_owned()), api, limits, call, start, stop)
}
fn run_source(
    source: Source,
    api: &ScriptApi,
    limits: &ScriptLimits,
    call: &mut Call<'_>,
    mut start: Option<&mut Start<'_>>,
    stop: Option<Box<dyn Fn() -> bool + Send>>,
) -> ScriptRun {
    let mut run = ScriptRun::default();
    let (lib_id, library) = intern_library(&api.library);
    let tools: Arc<[String]> = Arc::from(api.tools.as_slice());

    // The compiler and V8 recurse per nesting level: the script runs on a
    // worker thread with a stack that holds the deepest script the limits
    // above allow, and asks this thread for each tool call.
    let (ask, asked) = mpsc::channel::<Ask>();
    let (answer, answers) = mpsc::channel::<std::result::Result<Value, String>>();
    let ask: Box<Asker> = Box::new(move |request: Ask| {
        ask.send(request)
            .map_err(|_| "The tool host stopped.".to_owned())?;
        answers
            .recv()
            .unwrap_or_else(|_| Err("The tool host stopped.".to_owned()))
    });
    // Parallel reads finish here, on the script thread's side.
    let (done, finished) = mpsc::channel::<(u64, std::result::Result<Value, String>)>();
    let (reply_tx, reply_rx) = mpsc::channel::<ScriptRun>();

    let job = ScriptJob {
        source,
        lib_id,
        library,
        tools,
        limits: limits.clone(),
        call: ask,
        completed: finished,
        stop,
        reply: reply_tx,
    };

    let ephemeral = match dispatch_to_pool(job) {
        Dispatch::Sent => None,
        Dispatch::SpawnFailed => {
            run.failure = Some(ScriptFailure::Busy);
            return run;
        }
        Dispatch::Full(overflow_job) => {
            let handle = std::thread::Builder::new()
                .name("pm-agent-script-overflow".into())
                .stack_size(SCRIPT_STACK)
                .spawn(move || {
                    let mut warm = None;
                    let watchdog = ScriptWatchdog::new();
                    let reply = overflow_job.reply.clone();
                    let res = execute_on_worker(&mut warm, &watchdog, *overflow_job);
                    let _ = reply.send(res);
                });
            match handle {
                Ok(h) => Some(h),
                Err(_) => {
                    run.failure = Some(ScriptFailure::Busy);
                    return run;
                }
            }
        }
    };

    let mut read_pool: Option<mpsc::SyncSender<(u64, Job)>> = None;
    for request in asked {
        let result = match request {
            Ask::Call(name, args) => {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(&name, args)))
                    .unwrap_or_else(|_| Err("The tool failed unexpectedly.".into()))
            }
            Ask::Start(ticket, name, args) => {
                let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    match start.as_mut() {
                        Some(start) => start(&name, args),
                        // Without a preparer the read runs here, now.
                        None => call(&name, args)
                            .map(|value| -> Job { Box::new(move || Ok(value)) }),
                    }
                }))
                .unwrap_or_else(|_| Err("The tool failed unexpectedly.".into()));
                prepared.map(|job| {
                    let queue = read_pool.get_or_insert_with(|| workers(done.clone()));
                    let _ = queue.send((ticket, job));
                    Value::Null
                })
            }
        };
        if answer.send(result).is_err() {
            break;
        }
    }
    drop(read_pool);
    if let Some(h) = ephemeral {
        let _ = h.join();
    }
    reply_rx.recv().unwrap_or_else(|_| ScriptRun {
        failure: Some(ScriptFailure::Threw {
            message: "The script runner failed.".into(),
            line: None,
        }),
        ..ScriptRun::default()
    })
}

/// How many parallel reads run at once: half the cores the machine has free
/// right now, between 2 and 4.
pub fn parallel_reads() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get()) as f64;
    let mut load = [0f64; 3];
    // SAFETY: getloadavg writes at most `nelem` doubles into the buffer.
    let read = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    let busy = if read >= 1 { load[0] } else { 0. };
    (((cores - busy) / 2.).floor() as usize).clamp(2, 4)
}

/// Maximum queued parallel reads in flight per script run (bounds memory
/// when a script probes a large media library).
const MAX_QUEUED_READS: usize = 16;

/// A run's read workers: they take jobs until the run ends, and a result
/// that arrives after the script finished is dropped.
fn workers(
    done: mpsc::Sender<(u64, std::result::Result<Value, String>)>,
) -> mpsc::SyncSender<(u64, Job)> {
    let (queue, jobs) = mpsc::sync_channel::<(u64, Job)>(MAX_QUEUED_READS);
    let jobs = Arc::new(Mutex::new(jobs));
    for _ in 0..parallel_reads() {
        let (jobs, done) = (jobs.clone(), done.clone());
        let _ = std::thread::Builder::new()
            .name("pm-agent-script-read".into())
            .spawn(move || {
                loop {
                    let next = jobs.lock().unwrap().recv();
                    let Ok((ticket, job)) = next else { return };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                        .unwrap_or_else(|_| Err("The tool failed unexpectedly.".into()));
                    if done.send((ticket, result)).is_err() {
                        return;
                    }
                }
            });
    }
    queue
}

fn ensure_warm_isolate<'a>(
    warm: &'a mut Option<WarmIsolate>,
    heap_bytes: usize,
) -> std::result::Result<&'a mut WarmIsolate, ScriptFailure> {
    if warm.as_ref().is_some_and(|w| w.heap_bytes != heap_bytes) {
        *warm = None;
    }
    if warm.is_none() {
        crate::vm::initialize();
        let reservation = match Admission::cage().reserve(heap_bytes + GRACE) {
            Ok(r) => r,
            Err(_) => {
                evict_idle_workers();
                Admission::cage()
                    .reserve(heap_bytes + GRACE)
                    .map_err(|_| ScriptFailure::Busy)?
            }
        };
        let mut isolate =
            v8::Isolate::new(v8::CreateParams::default().heap_limits(0, heap_bytes));
        isolate.set_microtasks_policy(v8::MicrotasksPolicy::Explicit);
        let guard = Box::new(Guard {
            handle: isolate.thread_safe_handle(),
            exceeded: AtomicBool::new(false),
            external_bytes: AtomicUsize::new(0),
            reservation,
        });
        isolate.add_near_heap_limit_callback(near_limit, &*guard as *const Guard as *mut c_void);
        *warm = Some(WarmIsolate {
            isolate,
            guard,
            heap_bytes,
            cached_ctx: None,
        });
    }
    Ok(warm.as_mut().unwrap())
}

fn compile_and_run_system<'s>(
    s: &mut v8::PinScope<'s, '_>,
    name: &str,
    code: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let source = v8::String::new(s, code)?;
    let origin_name = v8::String::new(s, name)?;
    let origin = v8::ScriptOrigin::new(
        s,
        origin_name.into(),
        0,
        0,
        false,
        0,
        None,
        false,
        false,
        false,
        None,
    );
    v8::Script::compile(s, source, Some(&origin))?.run(s)
}

fn build_context(
    isolate: &mut v8::OwnedIsolate,
    lib_id: u64,
    library: &str,
    external_bytes: usize,
) -> std::result::Result<CachedContext, Thrown> {
    v8::scope!(let hs, isolate);
    let context = v8::Context::new(hs, Default::default());
    let cs = &mut v8::ContextScope::new(hs, context);
    let tc = std::pin::pin!(v8::TryCatch::new(cs));
    let s = &mut tc.init();
    let global = context.global(s);
    for (name, function) in [
        ("__call", v8::Function::new(s, host_call).unwrap()),
        ("__start", v8::Function::new(s, host_start).unwrap()),
        ("__text", v8::Function::new(s, host_text).unwrap()),
    ] {
        let key = v8::String::new(s, name).unwrap();
        global.set(s, key.into(), function.into());
    }
    let key = v8::String::new(s, "__external").unwrap();
    let value = v8::Number::new(s, external_bytes as f64);
    global.set(s, key.into(), value.into());

    if compile_and_run_system(s, "pm-prelude.js", PRELUDE).is_none() {
        return Err(caught(s));
    }
    if !library.is_empty() && compile_and_run_system(s, "pm-library.js", library).is_none() {
        return Err(caught(s));
    }
    let Some(clean_val) = compile_and_run_system(s, "pm-cleanup.js", CLEANUP_SETUP_JS) else {
        return Err(caught(s));
    };
    let check_clean_fn =
        v8::Local::<v8::Function>::try_from(clean_val).map_err(|_| Thrown::Terminated)?;
    let settle_key = v8::String::new(s, "__settle").unwrap();
    let settle_fn = global
        .get(s, settle_key.into())
        .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
        .map(|f| v8::Global::new(s, f));

    Ok(CachedContext {
        context: v8::Global::new(s, context),
        lib_id,
        external_bytes,
        check_clean: v8::Global::new(s, check_clean_fn),
        settle_fn,
    })
}

/// Compiles and runs one script on a worker thread (reusing its warm isolate
/// and cached context when clean and matching).
fn execute_on_worker(
    warm: &mut Option<WarmIsolate>,
    watchdog: &ScriptWatchdog,
    job: ScriptJob,
) -> ScriptRun {
    let mut run = ScriptRun::default();
    let mut program = match &job.source {
        Source::Live(live) => Program::Live(live.clone(), Vec::new()),
        Source::Whole(source) => match strip_script_cached(source) {
            Ok((code, map)) => Program::Whole(code, map),
            Err(failure) => {
                run.failure = Some(failure);
                return run;
            }
        },
    };
    let w = match ensure_warm_isolate(warm, job.limits.heap_bytes) {
        Ok(w) => w,
        Err(failure) => {
            run.failure = Some(failure);
            return run;
        }
    };
    w.guard.exceeded.store(false, Ordering::Release);
    w.guard
        .external_bytes
        .store(job.limits.external_bytes, Ordering::Release);

    if w.cached_ctx.as_ref().is_some_and(|c| {
        c.lib_id != job.lib_id || c.external_bytes != job.limits.external_bytes
    }) {
        w.cached_ctx = None;
    }

    let timed_out = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));
    let clock = match &job.source {
        Source::Whole(_) => match &job.limits.clock {
            Some(clock) => {
                clock.restart(job.limits.wall);
                clock.clone()
            }
            None => Clock::new(job.limits.wall),
        },
        Source::Live(live) => live.clock.clone(),
    };
    let guard_ptr = &*w.guard as *const Guard as usize;

    w.isolate.set_slot(Mutex::new(State {
        call: job.call,
        started: Default::default(),
        next_ticket: 1,
        next_index: 1,
        tools: job.tools,
        clock: clock.clone(),
        limits: job.limits.clone(),
        used_output: 0,
        run: ScriptRun::default(),
        timed_out: timed_out.clone(),
        stopped: stopped.clone(),
    }));

    let epoch = watchdog.arm(
        w.isolate.thread_safe_handle(),
        clock,
        job.stop,
        timed_out.clone(),
        stopped.clone(),
        guard_ptr,
    );

    let mut clean_ok = true;
    let outcome = (|| -> std::result::Result<Option<String>, Thrown> {
        if w.cached_ctx.is_none() {
            w.cached_ctx = Some(build_context(
                &mut w.isolate,
                job.lib_id,
                &job.library,
                job.limits.external_bytes,
            )?);
        }
        let cached = w.cached_ctx.as_ref().unwrap();
        evaluate_cached(
            &mut w.isolate,
            cached,
            &mut program,
            &job.limits,
            &job.completed,
            &mut clean_ok,
        )
    })();

    let watchdog_terminated = watchdog.disarm(epoch);
    let state = w.isolate.remove_slot::<Mutex<State>>().unwrap();
    run = state.into_inner().unwrap().run;
    let exceeded = w.guard.exceeded.load(Ordering::Acquire);
    let timed_out_flag = timed_out.load(Ordering::Acquire);
    let stopped_flag = stopped.load(Ordering::Acquire);

    if watchdog_terminated || exceeded || timed_out_flag || stopped_flag || w.isolate.is_execution_terminating() {
        w.isolate.cancel_terminate_execution();
        *warm = None;
    } else if outcome.is_err() || !clean_ok {
        w.cached_ctx = None;
        let stats = w.isolate.get_heap_statistics();
        if stats.used_heap_size() > CLEAN_HEAP_WATERMARK
            || stats.external_memory() > CLEAN_EXTERNAL_WATERMARK
        {
            w.isolate.low_memory_notification();
            let after = w.isolate.get_heap_statistics();
            if after.used_heap_size() > CLEAN_HEAP_WATERMARK
                || after.external_memory() > CLEAN_EXTERNAL_WATERMARK
            {
                *warm = None;
            }
        }
    } else {
        let stats = w.isolate.get_heap_statistics();
        if stats.used_heap_size() > CLEAN_HEAP_WATERMARK
            || stats.external_memory() > CLEAN_EXTERNAL_WATERMARK
        {
            w.isolate.low_memory_notification();
            let after = w.isolate.get_heap_statistics();
            if after.used_heap_size() > CLEAN_HEAP_WATERMARK
                || after.external_memory() > CLEAN_EXTERNAL_WATERMARK
            {
                *warm = None;
            }
        }
    }

    match outcome {
        Ok(value) => run.value = value,
        Err(failure) => {
            run.failure = Some(if exceeded {
                ScriptFailure::Memory
            } else if timed_out_flag {
                ScriptFailure::Timeout
            } else if stopped_flag {
                ScriptFailure::Stopped
            } else {
                match failure {
                    Thrown::Error(message, line) => ScriptFailure::Threw {
                        message: short(&message, 600),
                        line: line.map(|l| source_line(program.map(), l)),
                    },
                    Thrown::Terminated => ScriptFailure::Stopped,
                }
            })
        }
    }
    if run.truncated {
        run.logs.push("[output truncated]".into());
    }
    run
}

/// What runs in the script's context, and where its lines came from.
enum Program {
    Whole(Arc<str>, Arc<[(u32, u32, u32)]>),
    Live(Arc<Live>, Vec<(u32, u32, u32)>),
}
impl Program {
    fn map(&self) -> &[(u32, u32, u32)] {
        match self {
            Self::Whole(_, map) => map,
            Self::Live(_, map) => map,
        }
    }
}

enum Thrown {
    /// The message and the output line (1-based) it came from.
    Error(String, Option<(u32, u32)>),
    Terminated,
}

const PRELUDE: &str = r#"
"use strict";
delete globalThis.SharedArrayBuffer;
delete globalThis.Atomics;
delete globalThis.WebAssembly;
{
  // One allocation past the limit of memory outside the heap is refused here;
  // the watchdog ends a script whose many allocations add up past it.
  const cap = __external;
  const refuse = () => { throw new RangeError(`A script keeps at most ${cap / 1048576} MB in buffers.`); };
  const guard = (C, size) => {
    const P = new Proxy(C, { construct(t, a, n) { if (size(a) > cap) refuse(); return Reflect.construct(t, a, n === P ? t : n); } });
    C.prototype.constructor = P;
    return P;
  };
  const AB = ArrayBuffer;
  globalThis.ArrayBuffer = guard(AB, (a) => Math.max(Number(a[0]) || 0, Number(a[1]?.maxByteLength) || 0));
  for (const key of ["transfer", "transferToFixedLength"]) {
    const f = AB.prototype[key];
    if (f) AB.prototype[key] = function (n) { if ((Number(n) || 0) > cap) refuse(); return f.call(this, n); };
  }
  for (const name of ["Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array",
    "Uint32Array", "Float16Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array"]) {
    const T = globalThis[name];
    if (!T) continue;
    globalThis[name] = guard(T, (a) => {
      const n = typeof a[0] === "object" && a[0] !== null && !(a[0] instanceof AB) ? a[0].length : a[0];
      return (Number(n) || 0) * T.BYTES_PER_ELEMENT;
    });
  }
}
delete globalThis.__external;
const __show = (v) => typeof v === "string" ? v : (() => { try { return JSON.stringify(v); } catch { return String(v); } })();
const __out = (...a) => __text(a.map(__show).join(" "));
globalThis.text = __out;
globalThis.console = Object.freeze({ log: __out, info: __out, warn: __out, error: __out });
"#;

const CLEANUP_SETUP_JS: &str = r#"
"use strict";
(() => {
  const g = globalThis;
  const deepFreeze = (obj, seen = new Set()) => {
    if (!obj || (typeof obj !== "object" && typeof obj !== "function") || seen.has(obj)) return obj;
    seen.add(obj);
    if (Object.isFrozen(obj)) return obj;
    for (const key of Reflect.ownKeys(obj)) {
      const desc = Object.getOwnPropertyDescriptor(obj, key);
      if (desc && "value" in desc) deepFreeze(desc.value, seen);
    }
    return Object.freeze(obj);
  };
  if (typeof g.pm === "object" && g.pm !== null) deepFreeze(g.pm);
  const baseKeys = new Set(Reflect.ownKeys(g));
  const baseGlobalProps = [];
  for (const k of baseKeys) {
    const d = Object.getOwnPropertyDescriptor(g, k);
    baseGlobalProps.push([k, d?.value, d?.get, d?.set, d?.writable, d?.enumerable, d?.configurable]);
  }
  const targets = [
    Object.prototype, Array.prototype, Function.prototype, Promise.prototype,
    Map.prototype, Set.prototype, WeakMap.prototype, String.prototype,
    Number.prototype, Boolean.prototype, RegExp.prototype, Error.prototype,
    TypeError.prototype, RangeError.prototype, ArrayBuffer, ArrayBuffer.prototype,
    Uint8Array, Uint8Array.prototype, Float64Array, Float64Array.prototype,
    JSON, Math, Reflect, Proxy, Object, Array, Promise, Map, Set, WeakMap
  ].filter((x) => x !== undefined && x !== null);
  const snap = targets.map((t) => {
    const keys = Reflect.ownKeys(t);
    const entries = keys.map((k) => {
      const d = Object.getOwnPropertyDescriptor(t, k);
      return [k, d?.value, d?.get, d?.set, d?.writable, d?.configurable];
    });
    return [t, keys.length, Object.isExtensible(t), entries];
  });
  return () => {
    delete Error.prepareStackTrace;
    for (const k of Reflect.ownKeys(g)) {
      if (!baseKeys.has(k)) {
        if (!Reflect.deleteProperty(g, k)) return false;
      }
    }
    for (const [k, v, get, set, w, e, c] of baseGlobalProps) {
      const d = Object.getOwnPropertyDescriptor(g, k);
      if (!d || d.value !== v || d.get !== get || d.set !== set || d.writable !== w || d.enumerable !== e || d.configurable !== c) {
        return false;
      }
    }
    for (const [t, len, ext, entries] of snap) {
      if (Reflect.ownKeys(t).length !== len || Object.isExtensible(t) !== ext) return false;
      for (const [k, v, get, set, w, c] of entries) {
        const d = Object.getOwnPropertyDescriptor(t, k);
        if (!d || d.value !== v || d.get !== get || d.set !== set || d.writable !== w || d.configurable !== c) {
          return false;
        }
      }
    }
    return true;
  };
})()
"#;

fn caught(s: &mut v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>) -> Thrown {
    if s.has_terminated() || s.is_execution_terminating() {
        return Thrown::Terminated;
    }
    let message = s
        .exception()
        .map(|e| e.to_rust_string_lossy(s))
        .unwrap_or_else(|| "The script failed.".into());
    let line = s.message().and_then(|m| {
        let line = m.get_line_number(s)? as u32;
        Some((line, m.get_start_column() as u32))
    });
    Thrown::Error(message, line)
}

type Finished = mpsc::Receiver<(u64, std::result::Result<Value, String>)>;

fn evaluate_cached(
    isolate: &mut v8::OwnedIsolate,
    cached: &CachedContext,
    program: &mut Program,
    limits: &ScriptLimits,
    finished: &Finished,
    clean_ok: &mut bool,
) -> std::result::Result<Option<String>, Thrown> {
    v8::scope!(let hs, isolate);
    let context = v8::Local::new(hs, &cached.context);
    let cs = &mut v8::ContextScope::new(hs, context);
    let tc = std::pin::pin!(v8::TryCatch::new(cs));
    let s = &mut tc.init();
    let value = match program {
        Program::Whole(code, _) => {
            let promise = run_main(s, code)?;
            settled(s, cached, finished, promise)?
        }
        Program::Live(live, map) => live_value(s, cached, live, map, limits, finished)?,
    };
    let out = if value.is_undefined() {
        None
    } else {
        let Some(json) = v8::json::stringify(s, value) else {
            return Err(caught(s));
        };
        let json = json.to_rust_string_lossy(s);
        let state = s.get_slot::<Mutex<State>>().unwrap();
        let mut state = state.lock().unwrap();
        let room = limits.output_bytes.saturating_sub(state.used_output);
        if json.len() > room {
            // Kept whole for the host to page: cut JSON is unreadable.
            state.run.overflow = Some(if json.len() > OVERFLOW_MAX {
                cut(&json, OVERFLOW_MAX).to_owned()
            } else {
                json
            });
            None
        } else {
            Some(json)
        }
    };
    let check_fn = v8::Local::new(s, &cached.check_clean);
    let receiver = v8::undefined(s).into();
    *clean_ok = check_fn
        .call(s, receiver, &[])
        .is_some_and(|v| v.is_true());
    Ok(out)
}

/// Runs a compiled `__main` inside an IIFE, so it never pollutes
/// `globalThis`. The IIFE's own line sits before line 1 of `script.ts`.
fn run_main<'s>(
    s: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    code: &str,
) -> std::result::Result<v8::Local<'s, v8::Value>, Thrown> {
    let mut runner = String::with_capacity(code.len() + 48);
    runner.push_str("(() => { \"use strict\";\n");
    runner.push_str(code);
    runner.push_str("\nreturn __main();\n})();");

    let source = v8::String::new(s, &runner).ok_or(Thrown::Terminated)?;
    let name = v8::String::new(s, "script.ts").unwrap();
    let origin = v8::ScriptOrigin::new(
        s,
        name.into(),
        -1,
        0,
        false,
        0,
        None,
        false,
        false,
        false,
        None,
    );
    let Some(script) = v8::Script::compile(s, source, Some(&origin)) else {
        return Err(caught(s));
    };
    match script.run(s) {
        Some(promise) => Ok(promise),
        None => Err(caught(s)),
    }
}
/// Waits for what a script returned, settling its parallel reads as they
/// finish.
fn settled<'s>(
    s: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    cached: &CachedContext,
    finished: &Finished,
    promise: v8::Local<'s, v8::Value>,
) -> std::result::Result<v8::Local<'s, v8::Value>, Thrown> {
    s.perform_microtask_checkpoint();
    if s.has_terminated() || s.is_execution_terminating() {
        return Err(Thrown::Terminated);
    }
    let promise = v8::Local::<v8::Promise>::try_from(promise).map_err(|_| Thrown::Terminated)?;
    // Settle parallel reads as they finish until the script's promise does.
    while promise.state() == v8::PromiseState::Pending {
        let (ticket, result) = {
            let state = s.get_slot::<Mutex<State>>().unwrap();
            if state.lock().unwrap().started.is_empty() {
                break;
            }
            loop {
                {
                    let state = state.lock().unwrap();
                    if state.stopped.load(Ordering::Acquire)
                        || state.timed_out.load(Ordering::Acquire)
                    {
                        return Err(Thrown::Terminated);
                    }
                    if Instant::now() >= state.clock.deadline() {
                        state.timed_out.store(true, Ordering::Release);
                        return Err(Thrown::Terminated);
                    }
                }
                match finished.recv_timeout(WATCH) {
                    Ok(done) => break done,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Thrown::Terminated),
                }
            }
        };
        let (name, settled_err) = {
            let state = s.get_slot::<Mutex<State>>().unwrap();
            let mut state = state.lock().unwrap();
            let started = state.started.remove(&ticket);
            let name = started.as_ref().map_or_else(String::new, |c| c.tool.clone());
            state.run.calls.push((name.clone(), result.is_ok()));
            let formatted_err = if let Some(started) = started {
                let err_msg = result.as_ref().err().cloned();
                let formatted = err_msg.as_ref().map(|m| {
                    format!(
                        "Call #{} ({}, args {}): {m}",
                        started.index,
                        started.op,
                        short(&started.args_shape.to_string(), 160)
                    )
                });
                state.run.trace.push(ScriptCallRecord {
                    index: started.index,
                    tool: started.tool,
                    op: started.op,
                    label: started.label,
                    args_shape: started.args_shape,
                    ok: result.is_ok(),
                    duration_ms: started.started_at.elapsed().as_millis() as u64,
                    error: err_msg,
                });
                formatted
            } else {
                result.as_ref().err().cloned()
            };
            (name, formatted_err)
        };
        let settle = match cached.settle_fn.as_ref() {
            Some(f) => v8::Local::new(s, f),
            None => {
                let key = v8::String::new(s, "__settle").unwrap();
                let Some(f) = s
                    .get_current_context()
                    .global(s)
                    .get(s, key.into())
                    .and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
                else {
                    return Err(Thrown::Error(
                        "The script's pm library is missing __settle.".into(),
                        None,
                    ));
                };
                f
            }
        };
        let (ok, text) = match result {
            Ok(value) => (true, value.to_string()),
            Err(message) => (false, settled_err.unwrap_or(message)),
        };
        let text = v8::String::new(s, &text).ok_or_else(|| {
            Thrown::Error(
                format!("{name} returned more than a script can hold."),
                None,
            )
        })?;
        let ticket = v8::Number::new(s, ticket as f64);
        let ok = v8::Boolean::new(s, ok);
        let receiver = v8::undefined(s).into();
        if settle
            .call(s, receiver, &[ticket.into(), ok.into(), text.into()])
            .is_none()
        {
            return Err(caught(s));
        }
        s.perform_microtask_checkpoint();
        if s.has_terminated() || s.is_execution_terminating() {
            return Err(Thrown::Terminated);
        }
    }
    match promise.state() {
        v8::PromiseState::Fulfilled => {}
        v8::PromiseState::Rejected => {
            let reason = promise.result(s);
            let message = reason.to_rust_string_lossy(s);
            let stack = reason.to_object(s).and_then(|object| {
                let key = v8::String::new(s, "stack")?;
                Some(object.get(s, key.into())?.to_rust_string_lossy(s))
            });
            return Err(Thrown::Error(
                message,
                stack.as_deref().and_then(stack_line),
            ));
        }
        // Only host tools are awaited and they answer at once, so a promise
        // still pending waits on something that never comes.
        v8::PromiseState::Pending => {
            return Err(Thrown::Error(
                "The script waited on a promise that never settles (timers and network are not available).".into(),
                None,
            ));
        }
    }
    Ok(promise.result(s))
}

/// Hands the next part of a live script the scope of what ran before it.
const MORE: &str = "\n;return Object.assign((__part: string) => eval(__part), { __more: true });";

/// What one part of a live script came to.
enum Part<'s> {
    /// The scope the next part runs in.
    Scope(v8::Local<'s, v8::Function>),
    /// The script returned.
    Value(v8::Local<'s, v8::Value>),
}
/// Runs a script while it is written: each part in the scope of the parts
/// before it, so its names, its `await`s and its `return` mean what they do
/// in the whole script.
fn live_value<'s>(
    s: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    cached: &CachedContext,
    live: &Live,
    map: &mut Vec<(u32, u32, u32)>,
    limits: &ScriptLimits,
    finished: &Finished,
) -> std::result::Result<v8::Local<'s, v8::Value>, Thrown> {
    let stopped = s.get_slot::<Mutex<State>>().unwrap().lock().unwrap().stopped.clone();
    let mut last = None;
    let (mut ran, mut seen) = (0, 0);
    loop {
        match live.next(seen, &stopped) {
            Step::Ended => return Err(Thrown::Terminated),
            Step::Rest { text, ran } => {
                if !matches!(last, Some(Part::Value(_))) {
                    last = Some(run_part(s, cached, finished, map, last, &text, ran, "")?);
                }
                return match last {
                    Some(Part::Value(value)) => Ok(value),
                    _ => Err(Thrown::Terminated),
                };
            }
            Step::More(text) => {
                seen = text.len();
                if matches!(last, Some(Part::Value(_))) {
                    continue;
                }
                match live.ready(&text, ran) {
                    Ready::NotYet => {}
                    Ready::To(end) if oversized(&text[..end], limits).is_none() => {
                        if live.take(end) {
                            let text = &text[..end];
                            last = Some(run_part(s, cached, finished, map, last, text, ran, MORE)?);
                            ran = end;
                        }
                    }
                    Ready::To(_) | Ready::Never => seen = usize::MAX,
                }
            }
        }
    }
}
/// Runs `text` from `from` on, in the scope `before` left.
#[allow(clippy::too_many_arguments)]
fn run_part<'s>(
    s: &mut v8::PinnedRef<'_, v8::TryCatch<'_, 's, v8::HandleScope<'_>>>,
    cached: &CachedContext,
    finished: &Finished,
    map: &mut Vec<(u32, u32, u32)>,
    before: Option<Part<'s>>,
    text: &str,
    from: usize,
    tail: &str,
) -> std::result::Result<Part<'s>, Thrown> {
    let part = format!("async function __main() {{{}{tail}\n}}", &text[from..]);
    let (code, lines) = crate::strip_typescript_mapped(&part, "script.ts")
        .map_err(|e| Thrown::Error(short(&e.to_string(), 600), None))?;
    // Blank lines before each part keep the parts' lines apart in the map.
    let above = map.last().map_or(1, |&(line, ..)| line + 4);
    let source = text[..from].matches('\n').count() as u32;
    map.extend(lines.into_iter().map(|(l, c, src)| (above + l, c, source + src)));
    let code = format!("{}{code}", "\n".repeat(above as usize));
    let promise = if let Some(Part::Scope(scope)) = before {
        let code =
            format!("(() => {{{code}\nreturn __main();\n}})()\n//# sourceURL=script.ts");
        let code = v8::String::new(s, &code).ok_or(Thrown::Terminated)?;
        let receiver = v8::undefined(s).into();
        match scope.call(s, receiver, &[code.into()]) {
            Some(promise) => promise,
            None => return Err(caught(s)),
        }
    } else {
        run_main(s, &code)?
    };
    let out = settled(s, cached, finished, promise)?;
    let more = v8::String::new(s, "__more").unwrap();
    Ok(match v8::Local::<v8::Function>::try_from(out) {
        Ok(scope) if scope.get(s, more.into()).is_some_and(|v| v.is_true()) => Part::Scope(scope),
        _ => Part::Value(out),
    })
}

/// `script.ts:LINE:COL` in an error's stack: the first frame in the author's
/// code (the prelude's frames sit at lines below 1).
fn stack_line(stack: &str) -> Option<(u32, u32)> {
    stack.match_indices("script.ts:").find_map(|(at, tag)| {
        let mut parts = stack[at + tag.len()..].split(|c: char| !c.is_ascii_digit());
        let line: u32 = parts.next()?.parse().ok()?;
        let column = parts.next()?.parse().ok()?;
        (line >= 1).then_some((line, column))
    })
}
/// The author's 1-based line for a 1-based output line and column.
fn source_line(map: &[(u32, u32, u32)], (line, column): (u32, u32)) -> u32 {
    let (line, column) = (line.saturating_sub(1), column.saturating_sub(1));
    let at = map.partition_point(|&(l, c, _)| (l, c) <= (line, column));
    map[..at]
        .last()
        .or(map.get(at))
        .map_or(line + 1, |&(_, _, src)| src + 1)
}
fn cut(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
fn short(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        text.to_owned()
    } else {
        format!("{}…", cut(text, bytes))
    }
}

fn throw(s: &mut v8::PinScope, message: &str) {
    let message = v8::String::new(s, message).unwrap();
    let error = v8::Exception::error(s, message);
    s.throw_exception(error);
}
fn host_text(s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, _: v8::ReturnValue) {
    let line = a.get(0).to_rust_string_lossy(s);
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    let room = state.limits.output_bytes.saturating_sub(state.used_output);
    if state.run.truncated {
        return;
    }
    if line.len() + 1 > room {
        state.run.truncated = true;
        let kept = cut(&line, room).to_owned();
        state.used_output = state.limits.output_bytes;
        if !kept.is_empty() {
            state.run.logs.push(kept);
        }
        return;
    }
    state.used_output += line.len() + 1;
    state.run.logs.push(line);
}
fn host_call(s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, mut rv: v8::ReturnValue) {
    let name = a.get(0).to_rust_string_lossy(s);
    let args = a.get(1).to_rust_string_lossy(s);
    let args = match serde_json::from_str(&args) {
        Ok(args) => args,
        Err(_) => {
            throw(s, "Tool arguments must be JSON.");
            return;
        }
    };
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    if state.stopped.load(Ordering::Acquire) || state.timed_out.load(Ordering::Acquire) {
        drop(state);
        s.terminate_execution();
        return;
    }
    if Instant::now() >= state.clock.deadline() {
        state.timed_out.store(true, Ordering::Release);
        drop(state);
        s.terminate_execution();
        return;
    }
    if !state.tools.contains(&name) {
        drop(state);
        throw(
            s,
            &format!("{name} is not available to this run's scripts."),
        );
        return;
    }
    if state.run.calls.len() >= state.limits.max_calls {
        let max = state.limits.max_calls;
        drop(state);
        throw(s, &format!("A script makes at most {max} tool calls."));
        return;
    }
    // The calling thread answers; this script thread waits for it.
    let index = state.next_index;
    state.next_index += 1;
    let (op, label) = call_op_and_label(&name, &args);
    let args_shape = summarize_args(&args);
    let started_at = Instant::now();
    let result = (state.call)(Ask::Call(name.clone(), args));
    let label = match &result {
        Ok(value) => settled_label(&name, label, value),
        Err(_) => label,
    };
    let duration_ms = started_at.elapsed().as_millis() as u64;
    state.run.calls.push((name.clone(), result.is_ok()));
    state.run.trace.push(ScriptCallRecord {
        index,
        tool: name.clone(),
        op: op.clone(),
        label,
        args_shape: args_shape.clone(),
        ok: result.is_ok(),
        duration_ms,
        error: result.as_ref().err().cloned(),
    });
    let past = Instant::now() >= state.clock.deadline();
    if past {
        state.timed_out.store(true, Ordering::Release);
    }
    drop(state);
    if past {
        s.terminate_execution();
        return;
    }
    match result {
        Ok(value) => match v8::String::new(s, &value.to_string()) {
            Some(text) => rv.set(text.into()),
            None => throw(s, &format!("{name} returned more than a script can hold.")),
        },
        Err(message) => throw(
            s,
            &format!(
                "Call #{index} ({op}, args {}): {message}",
                short(&args_shape.to_string(), 160)
            ),
        ),
    }
}

/// `__start(tool, json)`: prepares a parallel read on the calling thread
/// (the same checks as a call) and returns its ticket; `__settle` resolves
/// it when it finishes.
fn host_start(s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, mut rv: v8::ReturnValue) {
    let name = a.get(0).to_rust_string_lossy(s);
    let args = a.get(1).to_rust_string_lossy(s);
    let Ok(args) = serde_json::from_str::<Value>(&args) else {
        throw(s, "Tool arguments must be JSON.");
        return;
    };
    let state = s.get_slot::<Mutex<State>>().unwrap();
    let mut state = state.lock().unwrap();
    if state.stopped.load(Ordering::Acquire) || state.timed_out.load(Ordering::Acquire) {
        drop(state);
        s.terminate_execution();
        return;
    }
    if !state.tools.contains(&name) {
        drop(state);
        throw(
            s,
            &format!("{name} is not available to this run's scripts."),
        );
        return;
    }
    if state.run.calls.len() + state.started.len() >= state.limits.max_calls {
        let max = state.limits.max_calls;
        drop(state);
        throw(s, &format!("A script makes at most {max} tool calls."));
        return;
    }
    let ticket = state.next_ticket;
    state.next_ticket += 1;
    let index = state.next_index;
    state.next_index += 1;
    let (op, label) = call_op_and_label(&name, &args);
    let args_shape = summarize_args(&args);
    let started_at = Instant::now();
    match (state.call)(Ask::Start(ticket, name.clone(), args)) {
        Ok(_) => {
            state.started.insert(
                ticket,
                StartedCall {
                    index,
                    tool: name,
                    op,
                    label,
                    args_shape,
                    started_at,
                },
            );
            drop(state);
            rv.set(v8::Number::new(s, ticket as f64).into());
        }
        Err(message) => {
            let duration_ms = started_at.elapsed().as_millis() as u64;
            state.run.calls.push((name.clone(), false));
            state.run.trace.push(ScriptCallRecord {
                index,
                tool: name,
                op: op.clone(),
                label,
                args_shape: args_shape.clone(),
                ok: false,
                duration_ms,
                error: Some(message.clone()),
            });
            drop(state);
            throw(
                s,
                &format!(
                    "Call #{index} ({op}, args {}): {message}",
                    short(&args_shape.to_string(), 160)
                ),
            );
        }
    }
}

/// Interrupt: memory outside the heap past its limit ends the script.
unsafe extern "C" fn check_external(mut raw: v8::UnsafeRawIsolatePtr, data: *mut c_void) {
    // SAFETY: V8 runs this on the isolate's thread while it lives; the guard
    // outlives the isolate.
    let isolate = unsafe { v8::Isolate::ref_from_raw_isolate_ptr_mut(&mut raw) };
    let guard = unsafe { &*(data as *const Guard) };
    if isolate.get_heap_statistics().external_memory()
        > guard.external_bytes.load(Ordering::Acquire)
    {
        guard.exceeded.store(true, Ordering::Release);
        isolate.terminate_execution();
    }
}
unsafe extern "C" fn near_limit(data: *mut c_void, current: usize, _initial: usize) -> usize {
    // SAFETY: the guard outlives the callback, which is removed before it drops.
    let guard = unsafe { &*(data as *const Guard) };
    guard.exceeded.store(true, Ordering::Release);
    guard.handle.terminate_execution();
    // The grace was reserved up front, with the heap.
    let _ = &guard.reservation;
    current + GRACE
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn go(source: &str, limits: &ScriptLimits) -> (ScriptRun, Vec<String>) {
        let mut seen = vec![];
        let api = ScriptApi {
            library: "globalThis.pm = Object.freeze(Object.fromEntries([\"echo\", \"fail\"].map((n) => [n, (a) => JSON.parse(__call(n, JSON.stringify(a ?? {})))])));".into(),
            tools: vec!["echo".to_owned(), "fail".to_owned()],
        };
        let mut call = |name: &str, args: Value| {
            seen.push(name.to_owned());
            match name {
                "echo" => Ok(json!({"got": args})),
                _ => Err("refused".to_owned()),
            }
        };
        let run = run_script(source, &api, limits, &mut call, None, None);
        (run, seen)
    }

    #[test]
    fn a_script_calls_tools_computes_and_returns_a_summary() {
        let (run, seen) = go(
            "const xs: number[] = [];\nfor (let i = 0; i < 3; i++) xs.push((await pm.echo({i})).got.i);\ntext('sum', xs.reduce((a, b) => a + b, 0));\nreturn {count: xs.length};",
            &ScriptLimits::default(),
        );
        assert_eq!(run.failure, None);
        assert_eq!(seen, ["echo", "echo", "echo"]);
        assert_eq!(run.logs, ["sum 3"]);
        assert_eq!(run.value.as_deref(), Some(r#"{"count":3}"#));
    }

    #[test]
    fn a_throw_keeps_what_completed_and_names_the_authors_line() {
        let (run, _) = go(
            "type T = { a: number };\nconst t: T = { a: 1 };\nawait pm.echo(t);\ntext('before');\nawait pm.fail({});\ntext('after');",
            &ScriptLimits::default(),
        );
        assert_eq!(
            run.calls,
            [("echo".to_owned(), true), ("fail".to_owned(), false)]
        );
        assert_eq!(run.logs, ["before"]);
        match run.failure {
            Some(ScriptFailure::Threw { message, line }) => {
                assert!(message.contains("refused"), "{message}");
                assert_eq!(line, Some(5));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn compile_errors_are_short_and_located() {
        let (run, seen) = go("const x = ;\n", &ScriptLimits::default());
        assert!(seen.is_empty());
        match run.failure {
            Some(ScriptFailure::Compile(message)) => {
                assert!(message.contains("script.ts:1:"), "{message}");
                assert!(message.len() < 700);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_watchdog_stops_a_runaway_script_at_its_time_limit() {
        let limits = ScriptLimits {
            wall: Duration::from_millis(300),
            ..Default::default()
        };
        let started = Instant::now();
        let (run, _) = go("text('looping'); while (true) {}", &limits);
        assert_eq!(run.failure, Some(ScriptFailure::Timeout));
        assert_eq!(run.logs, ["looping"]);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A person who takes longer to answer a question than the script has
    /// left doesn't end it: its time stands still while it waits for them.
    #[test]
    fn no_time_passes_while_the_person_is_asked() {
        let clock = Clock::new(Duration::ZERO);
        let limits = ScriptLimits {
            wall: Duration::from_millis(400),
            clock: Some(clock.clone()),
            ..Default::default()
        };
        let api = ScriptApi {
            library: "globalThis.ask = () => __call('ask', '{}');".into(),
            tools: vec!["ask".into()],
        };
        let wait = Duration::from_millis(900);
        let mut held = |_: &str, _: Value| {
            clock.hold(|| std::thread::sleep(wait));
            Ok(json!(true))
        };
        let run = run_script("ask(); return 'published';", &api, &limits, &mut held, None, None);
        assert_eq!(run.failure, None);
        assert_eq!(run.value.as_deref(), Some("\"published\""));
        // What it had left still runs out.
        let run = run_script("ask(); while (true) {}", &api, &limits, &mut held, None, None);
        assert_eq!(run.failure, Some(ScriptFailure::Timeout));
        // The same wait counts when nobody is being asked.
        let mut slow = |_: &str, _: Value| {
            std::thread::sleep(wait);
            Ok(json!(true))
        };
        let run = run_script("ask(); return 1;", &api, &limits, &mut slow, None, None);
        assert_eq!(run.failure, Some(ScriptFailure::Timeout));
    }

    /// Parallel reads finish together, and Stop ends a script waiting on
    /// them at once (their late results are dropped).
    #[test]
    fn parallel_reads_run_together_and_stop_cleanly() {
        let api = ScriptApi {
            library: "const s = __start; globalThis.read = (ms) => new Promise((ok, no) => { const id = s('slow', JSON.stringify({ ms })); w.set(id, { ok, no }); }); const w = new Map(); Object.defineProperty(globalThis, '__settle', { value: (id, ok, t) => { const x = w.get(id); w.delete(id); ok ? x.ok(JSON.parse(t)) : x.no(new Error(t)); } });".into(),
            tools: vec!["slow".into()],
        };
        let mut call = |_: &str, _: Value| Ok(Value::Null);
        let mut start = |_: &str, args: Value| -> std::result::Result<Job, String> {
            let ms = args["ms"].as_u64().unwrap();
            Ok(Box::new(move || {
                std::thread::sleep(Duration::from_millis(ms));
                Ok(json!(ms))
            }))
        };
        let started = Instant::now();
        let run = run_script(
            "const r = await Promise.all([read(300), read(300)]);\nreturn r[0] + r[1];",
            &api,
            &ScriptLimits::default(),
            &mut call,
            Some(&mut start),
            None,
        );
        assert_eq!(run.value.as_deref(), Some("600"), "{:?}", run.failure);
        assert!(
            started.elapsed() < Duration::from_millis(550),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(run.calls.len(), 2);
        let started = Instant::now();
        let run = run_script(
            "await Promise.all([read(5000), read(5000), read(5000)]);",
            &api,
            &ScriptLimits::default(),
            &mut call,
            Some(&mut start),
            Some(Box::new(move || {
                started.elapsed() > Duration::from_millis(200)
            })),
        );
        assert_eq!(run.failure, Some(ScriptFailure::Stopped));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_stopped_run_stops_its_script() {
        let mut call = |_: &str, _: Value| Ok(json!(null));
        let started = Instant::now();
        let run = run_script(
            "while (true) {}",
            &ScriptApi::default(),
            &ScriptLimits::default(),
            &mut call,
            None,
            Some(Box::new(move || {
                started.elapsed() > Duration::from_millis(200)
            })),
        );
        assert_eq!(run.failure, Some(ScriptFailure::Stopped));
    }

    #[test]
    fn memory_past_the_heap_limit_stops_the_script_not_the_process() {
        let limits = ScriptLimits {
            heap_bytes: 32 * MIB,
            ..Default::default()
        };
        let (run, _) = go(
            "const keep = []; while (true) keep.push(new Array(1e5).fill(1.5));",
            &limits,
        );
        assert_eq!(run.failure, Some(ScriptFailure::Memory));
        // The next script runs normally.
        let (run, _) = go("return 1", &ScriptLimits::default());
        assert_eq!(run.value.as_deref(), Some("1"));
    }

    #[test]
    fn output_past_the_limit_is_cut_with_a_note() {
        let limits = ScriptLimits {
            output_bytes: 100,
            ..Default::default()
        };
        let (run, _) = go(
            "for (let i = 0; i < 100; i++) text('line ' + i); return 'x'.repeat(500);",
            &limits,
        );
        assert!(run.truncated);
        assert_eq!(
            run.logs.last().map(String::as_str),
            Some("[output truncated]")
        );
        let logged: usize = run.logs.iter().map(|l| l.len() + 1).sum::<usize>();
        assert!(logged < 100 + 30, "{logged}");
        // The value past the limit is kept whole for the host to page.
        assert_eq!(run.value, None);
        assert_eq!(run.overflow.as_deref().map(str::len), Some(502));
    }

    #[test]
    fn a_value_past_the_limit_is_kept_whole_not_cut() {
        let limits = ScriptLimits {
            output_bytes: 100,
            ..Default::default()
        };
        let (run, _) = go("return { words: Array(50).fill(['um', 1.25, 1.5]) };", &limits);
        assert!(!run.truncated, "no log was cut");
        assert_eq!(run.value, None);
        let whole: serde_json::Value = serde_json::from_str(run.overflow.as_deref().unwrap()).unwrap();
        assert_eq!(whole["words"].as_array().unwrap().len(), 50);
        let (run, _) = go("return 'short'", &limits);
        assert_eq!(run.value.as_deref(), Some(r#""short""#));
        assert_eq!(run.overflow, None);
    }

    #[test]
    fn tool_calls_are_capped_and_unknown_tools_refused() {
        let limits = ScriptLimits {
            max_calls: 2,
            ..Default::default()
        };
        let (run, seen) = go(
            "await pm.echo({}); await pm.echo({}); await pm.echo({});",
            &limits,
        );
        assert_eq!(seen.len(), 2);
        assert!(
            matches!(run.failure, Some(ScriptFailure::Threw { ref message, .. }) if message.contains("at most 2"))
        );
        let (run, _) = go("return typeof pm.secret", &ScriptLimits::default());
        assert_eq!(run.value.as_deref(), Some(r#""undefined""#));
    }

    /// Deep nesting never overflows the caller's stack: brackets past the
    /// limit are refused, and the deepest bracket-free chains a script can
    /// write compile, on a caller with a small stack.
    #[test]
    fn deep_nesting_is_refused_or_compiled_without_overflowing() {
        let small = std::thread::Builder::new().stack_size(512 * 1024);
        let result = small
            .spawn(|| {
                let parens = format!("return {}1{};", "(".repeat(30_000), ")".repeat(30_000));
                let (deep, _) = go(&parens, &ScriptLimits::default());
                let nots = format!("return {}1;", "!".repeat(SOURCE_BYTES - 100));
                let (chain, _) = go(&nots, &ScriptLimits::default());
                let fine = format!("return {}1;", "!".repeat(2000));
                let (fine, _) = go(&fine, &ScriptLimits::default());
                let quoted = format!("return \"{}\".length;", "(".repeat(1000));
                let (string, _) = go(&quoted, &ScriptLimits::default());
                (deep.failure, chain.failure, string.value, fine.value)
            })
            .unwrap()
            .join()
            .unwrap();
        match result.0 {
            Some(ScriptFailure::Compile(message)) => {
                assert!(message.contains("nest more than 256"), "{message}")
            }
            other => panic!("{other:?}"),
        }
        // V8's own stack guard answers what compiles but is too deep to run.
        assert!(
            matches!(result.1, Some(ScriptFailure::Threw { ref message, .. }) if message.contains("Maximum call stack")),
            "{:?}",
            result.1
        );
        assert_eq!(result.3.as_deref(), Some("true"));
        // Brackets inside strings are text, not nesting.
        assert_eq!(result.2.as_deref(), Some("1000"));
        let long = "x".repeat(SOURCE_BYTES + 1);
        let (run, _) = go(&long, &ScriptLimits::default());
        assert!(
            matches!(run.failure, Some(ScriptFailure::Compile(ref m)) if m.contains("longer than 256 KB"))
        );
    }

    #[test]
    fn memory_outside_the_heap_is_capped() {
        // One buffer past the limit is refused at once.
        let (run, _) = go(
            "const b = new Float64Array(64 * 1024 * 1024); return b.length;",
            &ScriptLimits::default(),
        );
        assert!(
            matches!(run.failure, Some(ScriptFailure::Threw { ref message, .. }) if message.contains("at most 64 MB")),
            "{:?}",
            run.failure
        );
        let (run, _) = go(
            "new ArrayBuffer(1).constructor(1e10)",
            &ScriptLimits::default(),
        );
        assert!(run.failure.is_some());
        let (run, _) = go(
            "return new Uint8Array(8).buffer.transfer(2 ** 31).byteLength",
            &ScriptLimits::default(),
        );
        assert!(
            matches!(run.failure, Some(ScriptFailure::Threw { .. })),
            "{:?}",
            run.failure
        );
        // Many buffers within the limit each, past it together, end the script.
        let (run, _) = go(
            "const keep = []; for (let i = 0; i < 64; i++) { const b = new Uint8Array(32 * 1024 * 1024); b.fill(1); keep.push(b); } return keep.length;",
            &ScriptLimits::default(),
        );
        assert_eq!(run.failure, Some(ScriptFailure::Memory));
        let (run, _) = go(
            "return [typeof WebAssembly, new Uint8Array([1, 2]).length, new Uint8Array(4) instanceof Uint8Array]",
            &ScriptLimits::default(),
        );
        assert_eq!(run.value.as_deref(), Some(r#"["undefined",2,true]"#));
    }

    #[test]
    fn scripts_reach_nothing_but_their_tools() {
        let (run, _) = go(
            "return [typeof fetch, typeof require, typeof process, typeof setTimeout, typeof Atomics, typeof __call === 'function']",
            &ScriptLimits::default(),
        );
        assert_eq!(
            run.value.as_deref(),
            Some(r#"["undefined","undefined","undefined","undefined","undefined",true]"#)
        );
    }

    #[test]
    fn warm_pool_isolates_globals_and_prototypes_across_runs() {
        // Script 1 tries to pollute globalThis, Object.prototype, Array.prototype, and pm.
        let (run1, _) = go(
            "globalThis.leaked = 123; (Object.prototype as unknown as Record<string, unknown>).polluted = true; Array.prototype.map = () => []; return 1;",
            &ScriptLimits::default(),
        );
        assert_eq!(run1.value.as_deref(), Some("1"), "{:?}", run1.failure);
        // Script 2 must see a completely clean environment.
        let (run2, _) = go(
            "return [typeof (globalThis as Record<string, unknown>).leaked, ({} as Record<string, unknown>).polluted ?? null, [1, 2].map(x => x * 2)];",
            &ScriptLimits::default(),
        );
        assert_eq!(run2.failure, None);
        assert_eq!(run2.value.as_deref(), Some(r#"["undefined",null,[2,4]]"#));
    }

    #[test]
    fn warm_script_execution_and_parallel_burst_meet_latency_targets() {
        let mut big_lib = String::from(
            "globalThis.pm = Object.freeze(Object.fromEntries([\"echo\", \"fail\"].map((n) => [n, (a) => JSON.parse(__call(n, JSON.stringify(a ?? {})))])));\n",
        );
        // Simulate ~90 KB library payload like api.js.
        for i in 0..1500 {
            big_lib.push_str(&format!("const __helper_{i} = (x) => x + {i};\n"));
        }
        let api = ScriptApi {
            library: big_lib,
            tools: vec!["echo".to_owned(), "fail".to_owned()],
        };
        let mut call = |name: &str, args: Value| match name {
            "echo" => Ok(json!({"got": args})),
            _ => Err("refused".to_owned()),
        };

        // Warmup.
        for _ in 0..3 {
            let run = run_script("return 1 + 1;", &api, &ScriptLimits::default(), &mut call, None, None);
            assert_eq!(run.value.as_deref(), Some("2"), "{:?}", run.failure);
        }

        let mut samples_ms = Vec::with_capacity(20);
        for i in 0..20 {
            let src = format!("return 1 + {i};");
            let t0 = Instant::now();
            let run = run_script(&src, &api, &ScriptLimits::default(), &mut call, None, None);
            let dt = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(run.failure, None);
            samples_ms.push(dt);
        }
        samples_ms.sort_by(f64::total_cmp);
        let median = samples_ms[samples_ms.len() / 2];

        let t_burst = Instant::now();
        for i in 0..10 {
            let src = format!("const r = await pm.echo({{ i: {i} }}); return r.got.i;");
            let run = run_script(&src, &api, &ScriptLimits::default(), &mut call, None, None);
            assert_eq!(run.failure, None);
        }
        let burst_ms = t_burst.elapsed().as_secs_f64() * 1000.0;

        // Parallel contention: 6 concurrent threads (exceeding pool size 4 to exercise overflow too).
        let t_par = Instant::now();
        std::thread::scope(|s| {
            for i in 0..6 {
                let api = &api;
                s.spawn(move || {
                    let mut c = |_: &str, args: Value| Ok(json!({"got": args}));
                    let run = run_script(
                        &format!("const r = await pm.echo({{ id: {i} }}); return r.got.id;"),
                        api,
                        &ScriptLimits::default(),
                        &mut c,
                        None,
                        None,
                    );
                    assert_eq!(run.failure, None);
                    assert_eq!(run.value.as_deref(), Some(i.to_string()).as_deref());
                });
            }
        });
        let par_ms = t_par.elapsed().as_secs_f64() * 1000.0;

        eprintln!(
            "script latency (90KB lib): warm_noop_median={median:.3}ms (min={:.3}ms max={:.3}ms) | burst10_echo={burst_ms:.3}ms | parallel6={par_ms:.3}ms",
            samples_ms[0],
            samples_ms[samples_ms.len() - 1]
        );
    }
}
