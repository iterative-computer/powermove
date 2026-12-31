//! In-process Aero transport. The runtime worker owns every libfx call.
use crate::{
    Access, Event, RunResult, approvals,
    continuation_guard::{self, ToolEffect, TurnGuardInput},
    delivery::Surface,
    launch::Request,
    transport::{self, Action, Handle},
};
use pm_aero_core::{
    Config, HookAnswer, HookAnswerError, HookKind, HookKinds, HookLease, Host, JournalAppend,
    OpenArgs, Runtime, StopReason, Tool, ToolAnswerError, ToolLease,
    journal::{JournalWriter, SessionFolder, StoreError},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

mod coding;
mod images;
mod journal;
mod model;

pub use coding::{CODING_TOOLS, is_coding_tool};
pub use model::{Live, Model, Reply, evaluate};

pub type Report = Arc<dyn Fn(Value) + Send + Sync>;

pub trait Session: Send {
    fn context(&mut self) -> Result<Value, String>;
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> Result<ToolResult, String>;
    fn failures(&mut self) -> Vec<Failure>;
    /// Whether this turn changed the visible interface (layout, chrome,
    /// controls, theme, published extensions): the gate then holds the
    /// reply to [`crate::ui_gate`].
    fn ui_changed(&self) -> bool {
        false
    }
    fn finish(&mut self) -> Result<(), String>;
    /// The flag Stop sets: the session starts no new mutation once it is set.
    fn halt(&mut self, _flag: Arc<AtomicBool>) {}
    /// Whether the person paused this run's project (kills a running shell command).
    fn is_paused(&self) -> bool {
        false
    }
    /// A fresh prompt starts in this session (a queued one after a finished
    /// turn): what the last turn's own edits introduced is no longer this
    /// turn's to repair. Gate continuations are the same turn.
    fn begin(&mut self) {}
    /// The Powermove tool a call runs (`edit` with op `commands` runs
    /// `apply_commands`), so the Agent panel words it as that tool.
    fn routed(&self, _tool: &str, _input: &str) -> Option<String> {
        None
    }
    /// The call's row in a person's words when its name alone can't say it
    /// ("Previewed the Color Wheels effect").
    fn label(&self, _tool: &str, _input: &str) -> Option<String> {
        None
    }
}

/// Why the completion gate still fails. The person is told only `kind`,
/// counted; `detail` goes to the model, never to the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: Failing,
    pub detail: String,
}

/// The fixed categories a person sees when the gate gives up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Failing {
    HiddenLayer,
    BlankFrames,
    ProjectProblem,
    PlanCheck,
    Drafts,
    Extension,
    UiUnverified,
    UiShortfall,
    Unchecked,
}

impl Failing {
    fn named(self, count: usize) -> &'static str {
        let (one, many) = match self {
            Failing::HiddenLayer => ("hidden layer", "hidden layers"),
            Failing::BlankFrames => ("blank range", "blank ranges"),
            Failing::ProjectProblem => ("project problem", "project problems"),
            Failing::PlanCheck => ("plan check", "plan checks"),
            Failing::Drafts => ("unpublished draft", "unpublished drafts"),
            Failing::Extension => ("extension that didn't load", "extensions that didn't load"),
            Failing::UiUnverified => (
                "interface change not checked in the window",
                "interface changes not checked in the window",
            ),
            Failing::UiShortfall => (
                "requested interface part still missing",
                "requested interface parts still missing",
            ),
            Failing::Unchecked => ("check that couldn't run", "checks that couldn't run"),
        };
        if count == 1 { one } else { many }
    }
}

/// The most one tool result may hold for the model. A script returns up to
/// 64 KB with its logs (pm_runtime_v8::OUTPUT_BYTES), and its result carries
/// its call trace and the project check beside it; the core's 64 KiB default
/// refused such a result whole (w255).
pub const MAX_TOOL_RESULT_BYTES: u32 = 256 * 1024;

pub struct ToolResult {
    pub text: String,
    pub images: Vec<(String, Vec<u8>)>,
}

impl ToolResult {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

pub type Open =
    Arc<dyn Fn(&Request, &Path, &str) -> Result<Box<dyn Session>, String> + Send + Sync>;

#[derive(Clone)]
pub struct Launcher(pub Open);
impl std::fmt::Debug for Launcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aero")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Allow,
    Approve,
    Deny,
}

/// What a held run ([`Access::Held`]) reaches, by op. `pm_mcp::held` answers
/// again for the tool behind each, and a test there holds the two together.
fn held(tool: &str, op: &str) -> bool {
    let ops: &[&str] = match tool {
        "script" => &["", "run", "types"],
        "docs" => &["", "list", "read"],
        "project" => &["layer", "timeline", "media", "check", "scene"],
        "edit" => &["commands", "strips", "video", "3d", "selection", "captions", "command"],
        "look" => &["", "frames", "view", "sample", "contact_sheet", "waveform", "transcribe", "probe"],
        "export" => &["captions"],
        _ => &[],
    };
    ops.contains(&op)
}

pub fn permission(access: Access, tool: &str, op: &str) -> Permission {
    use Permission::*;
    if access == Access::Held {
        return if held(tool, op) { Allow } else { Deny };
    }
    match tool {
        // A script's every call is checked again as the op it maps to, so
        // an Editor run's script reads but can't edit.
        // Others get what a push or a sync sends.
        "project" if matches!(op, "push" | "library") => match access {
            Access::Editor => Deny,
            _ => Approve,
        },
        // Undone as an edit is, or the person's own press.
        "project" if matches!(op, "pull" | "restore" | "ask") && access == Access::Editor => Deny,
        "project" | "docs" | "script" | "ask_user_question" | "agent" | "skill" => Allow,
        "look" if op != "effect_lab" || access != Access::Editor => Allow,
        // As over MCP: a caption file is inspection; a render is not.
        "export" if op == "captions" => Allow,
        _ if access == Access::Editor => Deny,
        _ if access == Access::Computer => match tool {
            "extension"
            | "edit"
            | "files"
            | "panel"
            | "undo"
            | "plan"
            | "review"
            | "export"
            | "shell"
            | "read_file"
            | "write_file"
            | "edit_file"
            | "glob_files"
            | "grep_files"
            | "web_fetch"
            | "web_search"
            | "mcp" => Allow,
            _ => Deny,
        },
        "extension"
            if matches!(
                op,
                "publish"
                    | "remove"
                    | "store_install"
                    | "store_update"
                    | "store_uninstall"
                    | "store_publish_prepare"
                    | "store_publish"
            ) =>
        {
            Approve
        }
        "panel" if matches!(op, "begin" | "build" | "interact" | "pointer" | "set_layout") => {
            Approve
        }
        "undo" if op == "extension" => Approve,
        "extension"
        | "edit"
        | "files"
        | "panel"
        | "undo"
        | "plan"
        | "review"
        | "export"
        | "shell"
        | "read_file"
        | "write_file"
        | "edit_file"
        | "glob_files"
        | "grep_files"
        | "web_fetch"
        | "web_search"
        | "mcp" => Allow,
        _ => Deny,
    }
}

/// Every tool name Aero exposes to the model for `access`.
pub fn tool_names(access: Access) -> Vec<&'static str> {
    tools(access).into_iter().map(|t| t.name).collect()
}

#[cfg(test)]
mod permission_tests {
    use super::{Permission::*, *};

    /// The editing jobs' ops follow MCP's access rules: Editor runs reach
    /// what MCP inspection reaches (transcripts, the check, caption text);
    /// Project runs also edit, import, caption and export, without asking.
    #[test]
    fn editing_job_ops_follow_mcp_access() {
        let table = [
            ("look", "transcribe", Allow, Allow),
            ("look", "probe", Allow, Allow),
            ("project", "check", Allow, Allow),
            ("project", "scene", Allow, Allow),
            ("project", "history", Allow, Allow),
            ("project", "workspaces", Allow, Allow),
            ("project", "restore", Deny, Allow),
            ("project", "ask", Deny, Allow),
            ("export", "captions", Allow, Allow),
            ("export", "video", Deny, Allow),
            ("project", "pull", Deny, Allow),
            ("project", "push", Deny, Approve),
            ("export", "status", Deny, Allow),
            ("edit", "captions", Deny, Allow),
            ("edit", "import", Deny, Allow),
            ("edit", "command", Deny, Allow),
            ("edit", "video", Deny, Allow),
        ];
        for (tool, op, editor, project) in table {
            assert!(
                permission(Access::Editor, tool, op) == editor,
                "{tool} {op} editor"
            );
            assert!(
                permission(Access::Project, tool, op) == project,
                "{tool} {op} project"
            );
        }
        let listed = |access| tools(access).iter().map(|t| t.name).collect::<Vec<_>>();
        assert_eq!(
            listed(Access::Editor),
            ["script", "look", "docs", "ask_user_question", "agent", "skill"]
        );
        assert_eq!(listed(Access::Held), HELD_TOOLS);
        assert!(listed(Access::Project).contains(&"export"));
        assert!(listed(Access::Project).contains(&"shell"));
        assert!(listed(Access::Project).contains(&"read_file"));
        assert!(listed(Access::Project).contains(&"edit_file"));
    }
}

/// Every agent's instructions, then the marked lines where Aero differs.
const INSTRUCTIONS: &str = concat!(
    include_str!("agent/instructions.md"),
    "\nAERO ONLY (where Aero differs from every other agent):\n",
    include_str!("aero/addendum.md")
);
/// Aero's system instructions as its runs get them.
pub fn instructions(skip_topics: bool) -> String {
    if skip_topics {
        INSTRUCTIONS
            .lines()
            .filter(|line| !line.starts_with("Read ") && !line.starts_with("Consult docs"))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        INSTRUCTIONS.into()
    }
}
const INPUT_SCHEMA: &str = r#"{"type":"object","properties":{"op":{"type":"string"},"revision":{"type":"integer"},"args":{"type":"object"}},"required":["op"],"additionalProperties":false}"#;

/// Aero's primary tool: every read and edit is a TypeScript script against
/// the typed `pm` API, checked before it runs.
const SCRIPT: &str = concat!(
    "Read and edit the project with one TypeScript script against the typed pm API. ",
    "op run: args {script, frames?, label?}. frames: [seconds] (up to 5) hands back pictures of the changed composition with the result, so an edit and the look at it are one call. ",
    "A script that doesn't type-check never runs and comes back with the right declarations. One script is one Undo step. Promise.all runs reads together. ",
    "op types: args {types: [a namespace, a pm function or type by name, or \"effect:<id>\"]}, for what the calls below don't cover; compact lists everything. ",
    "The usual calls:\n",
    include_str!("agent/calls.ts"),
);

/// What each of Aero's Powermove tools does, for the model. The tools and
/// their ops come from [`crate::agent_surface`]: the MCP agent tools' Aero
/// counterparts and Aero's own.
fn describe(tool: &str) -> (&'static str, bool) {
    match tool {
        "script" => (SCRIPT, true),
        "look" => (
            "Render real pixels: window (fast screenshot of the entire Powermove window), \
             toolbar (top toolbar strip), home / recents / trash / store / editor (quick visual \
             capture of those surfaces, restoring the active view automatically), panel (a live \
             panel capture by panelId), frames (the composition), effect_lab {effectId, parameterSets, \
             backdrop} (each image comes back as a handle; args.view: true attaches them at once); \
             view (args.images: handles) attaches stored images. Media samples, contact sheets, \
             waveforms and transcripts are pm calls in a script.",
            false,
        ),
        "export" => (
            "status (jobId): a background export a script started with pm.export.video.",
            false,
        ),
        "undo" => (
            "session takes back every edit this turn made; extension reverts one extension change set this turn published (changeSetId).",
            true,
        ),
        "docs" => (
            "List topics or read an API-pack topic or sample by name; topic types returns the pm API overview.",
            false,
        ),
        "files" => (
            "The session's extension stage: list, grep, read, edit, write, discard, and check (compile and activate a staged package without publishing it). Publish with pm.extensions.publish in a script.",
            true,
        ),
        "plan" => (
            "List, add or verify a task whose check determines completion.",
            true,
        ),
        "review" => (
            "Send result, captures and rubric to an independent reviewer.",
            false,
        ),
        other => unreachable!("agent_surface names {other} without a description"),
    }
}

/// The only tools a held run has, whatever its model calls.
const HELD_TOOLS: [&str; 3] = ["script", "look", "docs"];
fn tools(access: Access) -> Vec<Tool<'static>> {
    let mut all: Vec<Tool<'static>> = crate::agent_surface::aero_tools()
        .into_iter()
        .filter(|name| !access.confined() || HELD_TOOLS.contains(name))
        .map(|name| {
            let (description, writes) = describe(name);
            Tool {
                name,
                description,
                input_schema_json: INPUT_SCHEMA,
                idempotent: !writes,
                writes,
            }
        })
        .collect();
    all.extend(coding::coding_tools(access));
    all
}

pub type BeforeOpen = Box<dyn FnOnce(&mut Request) -> Result<(), String> + Send>;

pub struct Options {
    pub model: Model,
    pub wall: Duration,
    pub steps: u32,
    pub continuations: u32,
    pub skip_gate: bool,
    pub skip_topics: bool,
    pub skip_review: bool,
    pub report: Option<Report>,
    pub retry_of: Option<String>,
    pub before_open: Option<BeforeOpen>,
    pub user_mcp: crate::user_mcp::Loaded,
    /// The newest images the session keeps besides the running turn's.
    pub image_window: pm_aero_core::ImageWindow,
}

impl Options {
    pub fn development() -> Self {
        Self {
            model: Model::fake(model::demo),
            wall: Duration::from_secs(120),
            steps: 32,
            continuations: 3,
            skip_gate: false,
            skip_topics: false,
            skip_review: false,
            report: None,
            retry_of: None,
            before_open: None,
            user_mcp: Default::default(),
            image_window: images::WINDOW,
        }
    }

    /// A turn on a real model, as a person runs it: long edits with many tool
    /// calls are normal, so the limits are generous. A silent stream still stops
    /// at the edge's idle limit, and Stop always works.
    pub fn live(model: Model) -> Self {
        Self {
            model,
            image_window: Default::default(),
            wall: Duration::from_secs(60 * 60),
            steps: 400,
            ..Self::development()
        }
    }
    pub(crate) fn for_server(model: Model, fx_history: bool) -> Self {
        let mut options = Self::live(model);
        if !fx_history {
            options.image_window = images::WINDOW;
        }
        options
    }
}

/// Whether a thread's Aero session folder holds a conversation: the core's
/// events or checkpoint, or what the host keeps beside them
/// (`journal::is_history`). A tool's drafts alone are none, as is a folder
/// that isn't there; one that can't be read is an error.
pub fn has_history(scope: &Path) -> Result<bool, String> {
    let unread =
        |error: std::io::Error| format!("Aero's session storage couldn't be read: {error}");
    let entries = match std::fs::read_dir(scope) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(unread(error)),
    };
    for entry in entries {
        let entry = entry.map_err(unread)?;
        let held = match &*entry.file_name().to_string_lossy() {
            "events" => entry.metadata().map_err(unread)?.len() > 0,
            "checkpoint" => true,
            name => journal::is_history(name),
        };
        if held {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Forgets the conversation in a thread's Aero session folder, under its
/// writer lock, once its previous turn has let go of it: the next turn
/// starts a new one. The tools' drafts and stage stay.
pub fn forget_history(scope: &Path) -> Result<(), String> {
    let settle = Instant::now() + Duration::from_secs(2);
    loop {
        match SessionFolder::forget(scope, journal::is_history) {
            Err(StoreError::Fenced) if Instant::now() < settle => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(StoreError::Fenced) => {
                return Err("This Aero session is still running elsewhere.".into());
            }
            Err(error) => return Err(format!("Aero's session storage failed: {error}")),
            Ok(()) => return Ok(()),
        }
    }
}

pub fn start(
    request: Request,
    session_id: String,
    scope: PathBuf,
    options: Options,
    open: impl FnOnce(&Path) -> Result<Box<dyn Session>, String> + Send + 'static,
) -> Handle {
    let (handle, actions, events) = transport::worker(Surface::Aero);
    thread::spawn(move || {
        let run_id = request.run.clone();
        let access = request.access;
        let report = options.report.clone();
        let outcome = drive(
            request,
            &session_id,
            &scope,
            options,
            &actions,
            &events,
            open,
        );
        let (reason, text) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => ("error", error),
        };
        if let Some(report) = report {
            report(json!({"result":{"runId":run_id,"finalText":text,
                "completed":reason == "completed","reason":reason}}));
        }
        let result = if reason == "completed" {
            RunResult::success(text, access)
        } else {
            RunResult::failure(text, reason == "cancelled")
        };
        let _ = events.send(Event::Completed {
            run: run_id,
            result,
        });
        let _ = events.send(Event::Stopped("Aero's turn ended.".into()));
    });
    handle
}

type End = (&'static str, String);

/// The core's error for a failed model reply, in words a person can act on:
/// it names Zig error codes (`IncompleteStream`), which the panel would
/// otherwise show as they are. Messages already in words pass through.
fn plain(message: &str) -> String {
    let code = message.trim();
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return message.to_owned();
    }
    match code {
        "IncompleteStream" | "StreamClosed" | "ReadFailed" | "HostStreamFailed" => {
            "The connection to the model dropped before its reply finished. Try again.".into()
        }
        "ContentFiltered" => "The provider's content filter stopped this reply.".into(),
        "Refused" => "The model refused this request.".into(),
        _ => format!(
            "The model's reply couldn't be used ({code}). Try again, or choose another model in the picker."
        ),
    }
}

/// The end of a turn whose completion checks still fail after the last
/// repair round, for the panel and Details: a fixed sentence with counts
/// of fixed categories. No check text, layer name or plan wording reaches
/// it, so nothing a project or model wrote can.
fn unfinished(failures: &[Failure]) -> String {
    let mut counts = BTreeMap::new();
    for failure in failures {
        *counts.entry(failure.kind).or_insert(0usize) += 1;
    }
    let kinds = counts
        .iter()
        .map(|(kind, count)| format!("{count} {}", kind.named(*count)))
        .collect::<Vec<_>>()
        .join(", ");
    let total = failures.len();
    format!(
        "Aero stopped before its checks passed: {total} {} ({kinds}). Review the result before you continue.",
        if total == 1 {
            "problem remains"
        } else {
            "problems remain"
        }
    )
}

enum Callback {
    Tool(ToolLease),
    Hook(HookLease),
}

/// The core's callbacks only enqueue (header rule): the drive loop answers.
struct Mailbox {
    calls: mpsc::Sender<Callback>,
    journal: Arc<JournalWriter>,
}
impl Host for Mailbox {
    fn tool_call(&self, tool: ToolLease) {
        let _ = self.calls.send(Callback::Tool(tool));
    }
    fn journaled(&self) -> bool {
        true
    }
    fn journal_append(&self, append: JournalAppend<'_>) {
        self.journal.enqueue(&append);
    }
    fn hook_kinds(&self) -> HookKinds {
        HookKinds {
            pre_tool: true,
            stop: true,
        }
    }
    fn hook(&self, question: HookLease) {
        let _ = self.calls.send(Callback::Hook(question));
    }
}

/// A busy or out-of-memory core changed nothing: answer again shortly. Any
/// other refusal drops the lease, and the wrapper's settler sends the
/// fallback (a blocked call, an ended turn), so the core is never stranded.
const ANSWER_TRIES: u32 = 200;
/// How long Stop waits for an admitted tool call and the turn's stored end.
const SETTLE: Duration = Duration::from_secs(15);

fn retryable(error: pm_aero_core::Error) -> bool {
    matches!(
        error,
        pm_aero_core::Error::Busy | pm_aero_core::Error::OutOfMemory
    )
}

fn answer_hook(mut question: HookLease, answer: HookAnswer<'_>) -> Result<(), String> {
    for _ in 0..ANSWER_TRIES {
        match question.answer(answer) {
            Ok(_) => return Ok(()),
            Err(HookAnswerError::Open(lease, error)) if retryable(error) => {
                question = lease;
                thread::sleep(Duration::from_millis(2));
            }
            Err(HookAnswerError::Open(..)) => return Ok(()),
            Err(HookAnswerError::Spent(error)) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn answer_tool(
    mut call: ToolLease,
    text: &str,
    images: &[pm_aero_core::Image<'_>],
    failed: bool,
) -> Result<(), String> {
    for _ in 0..ANSWER_TRIES {
        match call.answer_with(text, images, failed) {
            // A malformed image was answered with an error the model reads.
            Ok(_) | Err(ToolAnswerError::Spent(pm_aero_core::Error::Invalid)) => return Ok(()),
            Err(ToolAnswerError::Open(lease, error)) if retryable(error) => {
                call = lease;
                thread::sleep(Duration::from_millis(2));
            }
            Err(ToolAnswerError::Open(..)) => return Ok(()),
            Err(ToolAnswerError::Spent(error)) => return Err(error.to_string()),
        }
    }
    Ok(())
}

enum PendingPrompt {
    Approval {
        item: String,
        title: String,
        detail: String,
        answer: SyncSender<bool>,
    },
    Question(coding::UserQuestion),
}
impl PendingPrompt {
    fn item(&self) -> &str {
        match self {
            Self::Approval { item, .. } => item,
            Self::Question(q) => &q.item,
        }
    }
}
/// A call's lease, its result, optional exit code (for shell), and the
/// Powermove tool it ran as (with the row's label when the session words it).
type WorkerAnswer = (
    ToolLease,
    Result<ToolResult, String>,
    Option<(Option<String>, String)>,
    Option<i64>,
    Option<Value>,
);

enum Work {
    Tool(ToolLease),
    /// The completion check, with the reply the turn is about to end on.
    Check(String),
    Begin,
}

/// What a session open found: a turn the last host left open, and the
/// inputs queued behind it (message id, text), in order.
#[derive(Default)]
struct Opened {
    open_turn: Option<String>,
    follow_ups: Vec<(String, String)>,
}

/// `fx_core.h`: at most 8 images and 8 MiB per `stage_images` call.
const MAX_STAGE_BATCH: usize = 8;
const MAX_STAGE_BATCH_BYTES: usize = 8 << 20;
/// Compact an existing un-checkpointed tail on reopen before starting a new
/// turn, so a legacy thread near the 4 MiB ceiling recovers on Try Again.
const CHECKPOINT_ON_OPEN_BYTES: usize = 256 << 10;
const CHECKPOINT_TIMEOUT: Duration = Duration::from_secs(5);

enum OpenStep {
    Opened(Opened),
    ImagesNeeded(Vec<String>),
}

/// Waits for one `open` request to finish: either opened, or asking the host
/// to stage stored images from the session folder.
fn wait_open_step(
    runtime: &mut Runtime,
    edge: &Model,
    request: u64,
    (model, effort): (&str, &str),
    deadline: Instant,
) -> Result<OpenStep, String> {
    let remote = runtime.remote();
    let mut opened = Opened::default();
    while Instant::now() < deadline {
        // Opening looks the model up in the provider's catalog.
        if let Some(fetch) = runtime.fetches.take().map_err(|e| e.to_string())? {
            if fetch.purpose != pm_aero_core::Purpose::Catalog {
                return Err("Aero's core asked for the model before its session opened.".into());
            }
            model::catalog(edge, remote, fetch.fetch, fetch.url, model, effort);
        }
        for event in runtime.events.drain().map_err(|e| e.to_string())? {
            match event {
                pm_aero_core::Event::Recovery {
                    request: r,
                    kind,
                    text,
                    text2,
                    ..
                } if r == request => match kind {
                    pm_aero_core::sys::FX_RECOVERY_OPEN_TURN => {
                        opened.open_turn = Some(text.into());
                    }
                    pm_aero_core::sys::FX_RECOVERY_FOLLOW_UP => {
                        opened.follow_ups.push((text2.into(), text.into()));
                    }
                    _ => {}
                },
                pm_aero_core::Event::SessionOpened {
                    request: r,
                    resumable,
                    ..
                } if r == request => {
                    if !resumable {
                        opened.open_turn = None;
                    }
                    return Ok(OpenStep::Opened(opened));
                }
                pm_aero_core::Event::ImagesNeeded {
                    request: r, names, ..
                } if r == request => {
                    let missing: Vec<String> = names.iter().map(str::to_owned).collect();
                    return Ok(OpenStep::ImagesNeeded(missing));
                }
                pm_aero_core::Event::RequestDone {
                    request: done,
                    message,
                    outcome: Err(error),
                } if done == request => {
                    return Err(format!(
                        "Aero couldn't open the session: {error}. {message}"
                    ));
                }
                pm_aero_core::Event::Exited { message, .. } => return Err(message.into()),
                _ => {}
            }
        }
        wait_ready(runtime);
    }
    Err("Aero timed out opening the session.".into())
}

/// Waits for a non-journaled session `request` to open (`evaluate`).
fn wait_open(
    runtime: &mut Runtime,
    edge: &Model,
    request: u64,
    model_effort: (&str, &str),
    deadline: Instant,
) -> Result<Opened, String> {
    match wait_open_step(runtime, edge, request, model_effort, deadline)? {
        OpenStep::Opened(opened) => Ok(opened),
        OpenStep::ImagesNeeded(_) => {
            Err("Aero's saved session names images it no longer has.".into())
        }
    }
}

/// Waits for a `stage_images` request to complete.
fn wait_request_done(runtime: &mut Runtime, request: u64, deadline: Instant) -> Result<(), String> {
    while Instant::now() < deadline {
        for event in runtime.events.drain().map_err(|e| e.to_string())? {
            match event {
                pm_aero_core::Event::RequestDone {
                    request: done,
                    outcome: Ok(_),
                    ..
                } if done == request => return Ok(()),
                pm_aero_core::Event::RequestDone {
                    request: done,
                    outcome: Err(error),
                    message,
                } if done == request => {
                    return Err(format!(
                        "Aero couldn't stage saved images: {error}. {message}"
                    ));
                }
                pm_aero_core::Event::Exited { message, .. } => return Err(message.into()),
                _ => {}
            }
        }
        wait_ready(runtime);
    }
    Err("Aero timed out staging saved images.".into())
}

/// Opens a journaled session, staging any stored images from `scope/images/`
/// in bounded batches when the core asks for them (`ImagesNeeded`).
fn open_journaled(
    runtime: &mut Runtime,
    edge: &Model,
    scope: &Path,
    args: &OpenArgs<'_>,
    model_effort: (&str, &str),
    deadline: Instant,
) -> Result<Opened, String> {
    let err = |e: pm_aero_core::Error| e.to_string();
    let mut request = runtime.open(args).map_err(err)?;
    for _ in 0..4 {
        match wait_open_step(runtime, edge, request, model_effort, deadline)? {
            OpenStep::Opened(opened) => return Ok(opened),
            OpenStep::ImagesNeeded(names) => {
                if names.is_empty() {
                    return Err("Aero's saved session names images it no longer has.".into());
                }
                let mut loaded = Vec::with_capacity(names.len());
                for name in names {
                    let bytes = SessionFolder::image(scope, &name).map_err(|_| {
                        "Aero's saved session names images it no longer has.".to_owned()
                    })?;
                    loaded.push((name, bytes));
                }
                let mut index = 0;
                while index < loaded.len() {
                    let mut batch: Vec<(&str, &[u8])> = Vec::new();
                    let mut bytes = 0usize;
                    while index < loaded.len() && batch.len() < MAX_STAGE_BATCH {
                        let (name, data) = &loaded[index];
                        if !batch.is_empty() && bytes + data.len() > MAX_STAGE_BATCH_BYTES {
                            break;
                        }
                        bytes += data.len();
                        batch.push((name.as_str(), data.as_slice()));
                        index += 1;
                    }
                    let staged = runtime.stage_images(&batch).map_err(err)?;
                    wait_request_done(runtime, staged, deadline)?;
                }
                request = runtime.open(args).map_err(err)?;
            }
        }
    }
    Err("Aero's saved session names images it no longer has.".into())
}

/// Takes a best-effort journal checkpoint while the session is quiet,
/// resetting the folder's un-checkpointed tail back to zero.
fn checkpoint_session(runtime: &mut Runtime, writer: &JournalWriter, deadline: Instant) {
    if writer.folder().tail_bytes() == 0 {
        return;
    }
    let Ok(request) = runtime.checkpoint() else {
        return;
    };
    let until = deadline.min(Instant::now() + CHECKPOINT_TIMEOUT);
    while Instant::now() < until {
        let Ok(events) = runtime.events.drain() else {
            return;
        };
        for event in events {
            match event {
                pm_aero_core::Event::Checkpoint {
                    request: r,
                    at_seq,
                    bytes,
                } if r == request => {
                    if !bytes.is_empty() {
                        let _ = writer.folder().save_checkpoint(at_seq, bytes);
                    }
                    return;
                }
                pm_aero_core::Event::RequestDone { request: r, .. } if r == request => return,
                pm_aero_core::Event::Exited { .. } => return,
                _ => {}
            }
        }
        wait_ready(runtime);
    }
}

fn wait_ready(runtime: &Runtime) {
    use std::os::fd::AsRawFd;
    let Some(fd) = runtime.ready_fd() else {
        return;
    };
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut bytes = [0u8; 256];
    // SAFETY: the runtime owns this nonblocking readiness fd and both buffers
    // are valid for their calls. One read suffices before each drain.
    unsafe {
        if libc::poll(&mut poll, 1, 4) > 0 {
            libc::read(poll.fd, bytes.as_mut_ptr().cast(), bytes.len());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drive(
    mut request: Request,
    id: &str,
    scope: &Path,
    mut options: Options,
    actions: &Receiver<transport::Queued>,
    events: &SyncSender<Event>,
    open: impl FnOnce(&Path) -> Result<Box<dyn Session>, String>,
) -> Result<End, String> {
    use pm_aero_core::Event as Core;
    let err = |e: pm_aero_core::Error| e.to_string();
    if let Some(prepare) = options.before_open.take() {
        prepare(&mut request)?;
    }
    let run = request.run;
    let deadline = Instant::now() + options.wall;
    let journal = journal::Journal::new(scope);
    // The thread's previous turn may still be letting go of the folder.
    let opened_folder = {
        let settle = Instant::now() + Duration::from_secs(2);
        loop {
            match SessionFolder::open_for_replay(scope) {
                Err(StoreError::Fenced) if Instant::now() < settle => {
                    thread::sleep(Duration::from_millis(10))
                }
                other => break other,
            }
        }
    };
    let folder = opened_folder.map_err(|error| match error {
        StoreError::Fenced => "This Aero session is already running elsewhere.".to_owned(),
        StoreError::TooLarge => {
            "This Aero session's history is too large to reopen. Start a new thread.".to_owned()
        }
        StoreError::Corrupt(detail) => {
            format!("This Aero session's saved history is damaged ({detail}). Start a new thread.")
        }
        StoreError::Io(error) => format!("Aero's session storage failed: {error}"),
    })?;
    let stored = folder.take_stored();
    let writer = JournalWriter::start(folder).map_err(|e| e.to_string())?;
    let mut session = open(scope)?;
    let halt = Arc::new(AtomicBool::new(false));
    session.halt(halt.clone());
    let context = session.context()?;
    let held = request.access == Access::Held;
    let mut instructions = instructions(options.skip_topics);
    if held {
        instructions = format!("{instructions}\n\n{}", crate::launch::HELD);
    }
    let mut registry = tools(request.access);
    if !held
        && options.model.media.is_some() && crate::media::supported(request.model.as_deref()) {
        registry.push(Tool {
            name: crate::media::NAME,
            description: crate::media::AERO_DESCRIPTION,
            input_schema_json: crate::media::AERO_SCHEMA,
            idempotent: true,
            writes: false,
        });
        // Internal envelope for the Responses items carried over libfx. The
        // gateway replaces this declaration with the native client tool.
        registry.push(Tool {
            name: crate::media::VIDEO_TOOL,
            description: "Client video request",
            input_schema_json: r#"{"type":"object","additionalProperties":true}"#,
            idempotent: true,
            writes: false,
        });
    }
    let (tx, callbacks) = mpsc::channel();
    let model_name = options
        .model
        .name(request.model.as_deref().unwrap_or("fake/model"));
    let effort = request.effort.as_deref().unwrap_or("");
    let workspace = if !request.workspace.as_os_str().is_empty() {
        request.workspace.clone()
    } else {
        scope.to_path_buf()
    };
    let workspace_str = workspace
        .to_str()
        .or_else(|| scope.to_str())
        .ok_or("Aero needs a UTF-8 session path.")?;
    let mut runtime = Runtime::create(
        &Config {
            provider: options.model.provider(),
            configured_providers_json: options.model.configured(),
            model: model_name,
            effort,
            endpoint_url: options.model.endpoint(),
            instructions: &instructions,
            workspace_root: workspace_str,
            home: scope.to_str().ok_or("Aero needs a UTF-8 session path.")?,
            tools: &registry,
            max_agent_steps: options.steps,
            max_concurrent_tools: 1,
            max_stop_continuations: options.continuations,
            max_tool_result_bytes: MAX_TOOL_RESULT_BYTES,
            ..Config::default()
        },
        Arc::new(Mailbox {
            calls: tx,
            journal: writer.clone(),
        }),
    )
    .map_err(err)?;
    writer.bind(runtime.remote());
    let open_args = OpenArgs {
        session_id: if stored.journal_json.is_empty() && stored.checkpoint.is_empty() {
            id
        } else {
            ""
        },
        journal_json: &stored.journal_json,
        checkpoint: &stored.checkpoint,
        inputs_durable: true,
        image_store: true,
        image_window: options.image_window,
    };
    let opened = open_journaled(
        &mut runtime,
        &options.model,
        scope,
        &open_args,
        (model_name, effort),
        deadline,
    )?;
    // A turn the person stopped is never resumed, even when the host went
    // away before the core stored its end.
    let resumable = opened
        .open_turn
        .as_deref()
        .is_some_and(|turn| journal.stopped().as_deref() != Some(turn));
    if !resumable
        && opened.follow_ups.is_empty()
        && writer.folder().tail_bytes() >= CHECKPOINT_ON_OPEN_BYTES
    {
        checkpoint_session(&mut runtime, &writer, deadline);
    }
    let emit = |event| {
        events
            .send(event)
            .map_err(|_| "Aero's run was closed.".to_owned())
    };
    let trace = |value| {
        emit(Event::Trace {
            run: run.clone(),
            value,
        })
    };
    let report = |value| {
        if let Some(report) = &options.report {
            report(value)
        }
    };
    let (tool_tx, tool_rx) = mpsc::channel::<Work>();
    let (answer_tx, answers) = mpsc::channel::<WorkerAnswer>();
    let (question_tx, questions) = mpsc::channel::<PendingPrompt>();
    let (stream_tx, stream_rx) = mpsc::channel::<coding::StreamChunk>();
    let (checks_tx, checks) = mpsc::channel();
    let skip_gate = options.skip_gate;
    let skip_review = options.skip_review;
    let model = options.model.clone();
    let child_dir = scope.join("review");
    let halted = halt.clone();
    // The person's images go with their message and are stored first.
    let (attached_lines, attached) = images::attach(writer.folder(), &request.images);
    let image_scope = scope.to_path_buf();
    let image_writer = writer.clone();
    let mut budget = if options.image_window == images::WINDOW {
        images::Budget::new(attached.len())
    } else {
        images::Budget::provider()
    };
    let worker_workspace = workspace.clone();
    let worker_scope = scope.to_path_buf();
    let worker_access = request.access;
    let worker_approval = request.approval;
    let session_worker = thread::spawn(move || {
        use sha2::{Digest, Sha256};
        let mut captures = BTreeMap::new();
        let mut coding_state = coding::State::default();
        while let Ok(work) = tool_rx.recv() {
            let tool = match work {
                Work::Tool(tool) => tool,
                Work::Begin => {
                    session.begin();
                    budget.reset();
                    continue;
                }
                Work::Check(reply) => {
                    let failures = if skip_gate {
                        Vec::new()
                    } else {
                        let mut failures = session.failures();
                        if session.ui_changed()
                            && crate::ui_gate::shortfall(&reply).is_some()
                        {
                            failures.push(Failure {
                                kind: Failing::UiShortfall,
                                detail: crate::ui_gate::SHORTFALL.into(),
                            });
                        }
                        failures
                    };
                    if checks_tx.send(failures).is_err() {
                        break;
                    }
                    continue;
                }
            };
            let name = tool.name();
            let item_id = format!("{}/{}", tool.turn(), tool.model_call_id());
            let (view, input) = if coding::is_coding_tool(name) {
                (false, tool.input_json().to_owned())
            } else {
                images::view_choice(name, tool.input_json())
            };
            let input = input.as_str();
            let routed = if coding::is_coding_tool(name) {
                None
            } else {
                session
                    .routed(name, input)
                    .map(|tool| (session.label(name, input), tool))
            };
            let mut asked = 0;
            let mut approve_with_detail = |title: &str, detail: &str| {
                let (answer, rx) = mpsc::sync_channel(1);
                // Each its own in the whole conversation: the panel shows a
                // question once, and one call may ask several.
                asked += 1;
                question_tx
                    .send(PendingPrompt::Approval {
                        item: format!("aero-approval-{item_id}-{asked}"),
                        title: title.into(),
                        detail: detail.into(),
                        answer,
                    })
                    .is_ok()
                    && rx.recv().unwrap_or(false)
            };
            let mut exit_code = None;
            let mut effects = None;
            let result = if halted.load(Ordering::Acquire) {
                // Stop came after the call was dispatched: it never starts.
                Err("The turn was stopped before this tool ran.".into())
            } else if model.fenced() {
                // The Powermove account changed: nothing more of this turn runs.
                halted.store(true, Ordering::Release);
                Err(crate::inference::CHANGED.into())
            } else if held && !HELD_TOOLS.contains(&name) {
                Err(crate::launch::CLOSED.into())
            } else if coding::is_coding_tool(name) {
                let paused_check = || session.is_paused();
                let mut ask_user = |card: Value| {
                    let (answer, rx) = mpsc::sync_channel(1);
                    let q_item = card["itemId"]
                        .as_str()
                        .unwrap_or(&item_id)
                        .to_owned();
                    if question_tx
                        .send(PendingPrompt::Question(coding::UserQuestion {
                            item: q_item,
                            card,
                            answer,
                        }))
                        .is_err()
                    {
                        return Err("Aero's question channel closed.".into());
                    }
                    rx.recv()
                        .ok()
                        .flatten()
                        .ok_or_else(|| "The turn was stopped before the question was answered.".into())
                };
                let mut ctx = coding::Context {
                    workspace: &worker_workspace,
                    scope: &worker_scope,
                    access: worker_access,
                    approval: worker_approval,
                    item_id: &item_id,
                    halt: &halted,
                    paused: &paused_check,
                    model: &model,
                    user_mcp: &options.user_mcp,
                    stream: &stream_tx,
                    approve: &mut approve_with_detail,
                    ask_user: &mut ask_user,
                    subagent_depth: 0,
                };
                coding::call(&mut coding_state, name, input, &mut ctx).and_then(|out| {
                    exit_code = out.exit_code;
                    if out.result.images.is_empty() {
                        Ok(out.result)
                    } else {
                        images::file(
                            image_writer.folder(),
                            name,
                            input,
                            out.result,
                            true,
                            &mut budget,
                        )
                    }
                })
            } else if name == crate::media::NAME {
                model.read_media(tool.model_call_id(), input)
            } else if name == crate::media::VIDEO_TOOL {
                model.read_video(tool.model_call_id(), input)
            } else if name == "review" {
                if skip_review {
                    Err("Independent review is disabled for this run.".into())
                } else {
                    model::review(&model, &child_dir, input, &captures)
                }
            } else if images::is_view(name, input) {
                images::view(&image_scope, input, &mut budget)
            } else {
                let mut approve = |title: &str| approve_with_detail(title, "");
                session.call(name, input, &mut approve).and_then(|result| {
                    let args = serde_json::from_str(tool.input_json()).unwrap_or(Value::Null);
                    let output = serde_json::from_str::<Value>(&result.text)
                        .ok()
                        .filter(Value::is_array)
                        .unwrap_or_else(|| json!(result.text));
                    effects = crate::trace::effects(name, &args, &output);
                    // The review takes a capture by its handle.
                    for (mime, bytes) in &result.images {
                        if captures.len() < 16 {
                            let id = images::handle(&format!("{:x}", Sha256::digest(bytes)));
                            captures
                                .entry(id)
                                .or_insert_with(|| (mime.clone(), bytes.clone()));
                        }
                    }
                    images::file(
                        image_writer.folder(),
                        name,
                        input,
                        result,
                        view,
                        &mut budget,
                    )
                })
            };
            if answer_tx
                .send((tool, result, routed, exit_code, effects))
                .is_err()
            {
                break;
            }
        }
        coding_state.kill_all_shells();
        session.finish().map(|()| session)
    });
    emit(Event::Ready)?;
    emit(Event::Session {
        run: run.clone(),
        id: id.into(),
    })?;
    // Each request a run is launched with is an input of its own. The host
    // launches a run again with new words (a direction that restarted its
    // turn, a continuation after its tasks, a task's next turn): only the
    // same request launched again, a retry, runs the input it stored.
    let id_prompt = format!(
        "{run}-prompt-{}",
        &format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(request.prompt.as_bytes())
        )[..16]
    );
    let mut retry = journal.retry_for(&run, options.retry_of.as_deref(), &request.prompt)?;
    journal.save_retry(&retry)?;
    let retried = journal.input(&id_prompt);
    let prompt = match &retried {
        Some(stored) => stored.clone(),
        None => journal.context_prompt(&context, &retry.text())? + &attached_lines,
    };
    // This run's prompt carries the person's images; any other input is text.
    let own_prompt = id_prompt.clone();
    let prompt_turn = |runtime: &mut Runtime, text: &str, message: &str| {
        let images: Vec<_> = attached
            .iter()
            .filter(|_| message == own_prompt)
            .map(|(mime, data)| pm_aero_core::Image { mime, data })
            .collect();
        match runtime.prompt_input(&pm_aero_core::Input { text, images: &images }, message) {
            // Past the core's bounds for one message: named, not attached.
            Err(pm_aero_core::Error::TooLarge) if !images.is_empty() => runtime.prompt(
                &format!("{text}\n[These images are too large to attach together; open them one at a time with look view.]"),
                message,
            ),
            other => other,
        }
        .map_err(err)
    };
    // The same run launched again (a retry after a crash) is the open turn.
    journal.store_input(&id_prompt, &prompt)?;
    // Inputs waiting to run, oldest first: what the core recovered, then what
    // this host kept (returned steers), then this run's prompt. Each runs
    // from its stored copy; none is dropped.
    let mut pending: VecDeque<(String, String)> = VecDeque::new();
    for (message, text) in opened.follow_ups.into_iter().chain(journal.pending()?) {
        if !pending.iter().any(|(id, _)| *id == message) {
            let text = journal.input(&message).unwrap_or(text);
            pending.push_back((message, text));
        }
    }
    let mut current;
    let mut turn = if resumable {
        // A turn the last host left open (a crash, a kill) finishes first;
        // the core tells the model about a call that may have half-run.
        emit(Event::Progress {
            run: run.clone(),
            text: "Resuming the interrupted turn…".into(),
        })?;
        if retried.is_none() {
            pending.push_back((id_prompt, prompt));
        }
        current = opened.open_turn.unwrap_or_default();
        runtime.resume().map_err(err)?
    } else {
        pending.push_back((id_prompt, prompt));
        let (message, text) = pending.pop_front().expect("this run's prompt");
        let turn = prompt_turn(&mut runtime, &text, &message)?;
        current = message;
        turn
    };
    journal.save_pending(&pending)?;
    let mut steer_count = 0u64;
    // Accepted steers not yet settled, and the requests that answer them.
    let mut steers: BTreeMap<String, String> = BTreeMap::new();
    let mut steer_requests: HashMap<u64, String> = HashMap::new();
    let mut in_flight = 0usize;
    let mut cancel_sent = false;
    let mut settle_by: Option<Instant> = None;
    let settled;
    let mut text = String::new();
    let mut diagnostic = None;
    let mut approval: Option<PendingPrompt> = None;
    // What the person wrote in place of a yes or a no: said to the turn.
    let mut wrote: Option<String> = None;
    let mut allowed = HashSet::new();
    let mut opened = HashSet::new();
    let mut stopped = None;
    let mut stop_hook: Option<HookLease> = None;
    let mut gate_exhausted = None;
    let mut outputs = BTreeMap::new();
    // What each call did, read before its output is cut (`trace::effects`).
    let mut effects: BTreeMap<String, Value> = BTreeMap::new();
    let mut exit_codes: BTreeMap<String, i64> = BTreeMap::new();
    let mut tool_calls: HashMap<String, (String, Value)> = HashMap::new();
    let mut tool_outputs: HashMap<String, Value> = HashMap::new();
    let mut current_prompt = retry.text();
    let mut auto_continuations = 0u8;
    let mut total_auto_continuations = 0u8;
    let mut wrote_in_turn = false;
    let mut wrote_any_turn = false;
    let mut delegated_in_turn = false;
    let mut unverified_ui_mod = false;
    let mut fetch_workers = Vec::new();
    let remote = runtime.remote();
    let mut outcome = None;
    loop {
        loop {
            let mut disconnected = false;
            let action = match wrote.take() {
                Some(prompt) => Some((Action::Steer { run: run.clone(), prompt, images: vec![] }, None)),
                None => match actions.try_recv() {
                    Ok((action, reply)) => Some((action, reply)),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        None
                    }
                },
            };
            if disconnected {
                stopped.get_or_insert("cancelled");
            }
            let Some((action, reply)) = action else {
                break;
            };
            let accepted = match action {
                Action::Cancel(target) if target == run => {
                    stopped.get_or_insert("cancelled");
                    true
                }
                Action::Shutdown => {
                    stopped.get_or_insert("cancelled");
                    true
                }
                Action::Steer {
                    run: target,
                    prompt,
                    images,
                } if target == run && stopped.is_none() && images.is_empty() => {
                    steer_count += 1;
                    let id = format!("{run}-steer-{steer_count}");
                    journal.store_input(&id, &prompt)?;
                    match runtime.steer(turn, &prompt, &id).map_err(err)? {
                        pm_aero_core::Steered::Accepted(request) => {
                            steer_requests.insert(request, id.clone());
                            steers.insert(id, prompt);
                        }
                        // Between turns: it runs as the next prompt.
                        pm_aero_core::Steered::Stale => {
                            pending.push_back((id, prompt));
                            journal.save_pending(&pending)?;
                        }
                    }
                    true
                }
                Action::Answer {
                    run: target,
                    item,
                    answers,
                } if target == run
                    && approval
                        .as_ref()
                        .is_some_and(|prompt| prompt.item() == item) =>
                {
                    match approval.take().unwrap() {
                        PendingPrompt::Approval {
                            title, answer, ..
                        } => {
                            let choices = answers.get("decision").map_or(&[][..], Vec::as_slice);
                            let always =
                                choices.iter().any(|choice| choice == "Allow for this run");
                            let yes =
                                always || choices.iter().any(|choice| choice == "Allow once");
                            let note = choices.iter().map(|choice| choice.trim()).find(|choice| !choice.is_empty() && *choice != "Deny");
                            wrote = note.filter(|_| !yes).map(|note| format!("Asked “{title}”, I say: {note}"));
                            if always {
                                allowed.insert(approvals::kind(&title).to_owned());
                            }
                            let _ = answer.try_send(yes);
                        }
                        PendingPrompt::Question(q) => {
                            let _ = q.answer.try_send(Some(answers));
                        }
                    }
                    trace(json!({"kind":"question-closed","itemId":item}))?;
                    true
                }
                _ => false,
            };
            if let Some(reply) = reply {
                let _ = reply.try_send(accepted);
            }
        }
        if Instant::now() >= deadline {
            stopped.get_or_insert("deadline");
        }
        if stopped.is_some() {
            if !cancel_sent {
                // Nothing new starts; the stopped turn is never resumed.
                halt.store(true, Ordering::Release);
                journal.mark_stopped(&current)?;
                match remote.cancel(turn) {
                    Ok(pm_aero_core::Outcome::Busy) => {}
                    Ok(_) => cancel_sent = true,
                    Err(pm_aero_core::Error::OutOfMemory) => {}
                    Err(error) => return Err(err(error)),
                }
            }
            if let Some(prompt) = approval.take() {
                match prompt {
                    PendingPrompt::Approval { answer, .. } => {
                        let _ = answer.try_send(false);
                    }
                    PendingPrompt::Question(q) => {
                        let _ = q.answer.try_send(None);
                    }
                }
            }
        }
        for callback in callbacks.try_iter() {
            match callback {
                Callback::Tool(tool) if stopped.is_none() => {
                    let id = format!("{}/{}", tool.turn(), tool.model_call_id());
                    let args =
                        serde_json::from_str::<Value>(tool.input_json()).unwrap_or(Value::Null);
                    tool_calls.insert(id, (tool.name().to_owned(), args));
                    tool_tx
                        .send(Work::Tool(tool))
                        .map_err(|_| "Aero's tool worker stopped.")?;
                    in_flight += 1;
                }
                Callback::Tool(tool) => {
                    let _ = tool.answer("The turn was stopped.", true);
                }
                Callback::Hook(question) if question.kind() == HookKind::PreTool => {
                    // Access is enforced here, deterministically, not in the prompt.
                    let answer = if stopped.is_some() {
                        HookAnswer::Block("The turn was stopped.")
                    } else if registry.iter().any(|tool| tool.name == question.name()) {
                        HookAnswer::Allow
                    } else {
                        HookAnswer::Block(
                            "This tool is outside this run's Access. Ask the user to change Access.",
                        )
                    };
                    answer_hook(question, answer)?;
                }
                Callback::Hook(question) => {
                    if skip_gate || stopped.is_some() {
                        answer_hook(question, HookAnswer::Allow)?;
                    } else {
                        stop_hook = Some(question);
                        tool_tx
                            .send(Work::Check(text.clone()))
                            .map_err(|_| "Aero's completion check worker stopped.")?;
                    }
                }
            }
        }
        for prompt in questions.try_iter() {
            match prompt {
                PendingPrompt::Approval {
                    item,
                    title,
                    detail,
                    answer,
                } => {
                    if stopped.is_some() || options.report.is_some() {
                        let _ = answer.try_send(stopped.is_none() && options.report.is_some());
                    } else if allowed.contains(approvals::kind(&title)) {
                        let _ = answer.try_send(true);
                    } else {
                        trace(approvals::question_card(&item, &title, &detail, ""))?;
                        approval = Some(PendingPrompt::Approval {
                            item,
                            title,
                            detail,
                            answer,
                        });
                    }
                }
                PendingPrompt::Question(q) => {
                    if stopped.is_some() {
                        let _ = q.answer.try_send(None);
                    } else {
                        trace(q.card.clone())?;
                        approval = Some(PendingPrompt::Question(q));
                    }
                }
            }
        }
        for chunk in stream_rx.try_iter() {
            let mut ev = json!({
                "kind": "tool-start",
                "itemId": chunk.item_id,
                "toolName": chunk.tool_name,
                "label": chunk.label,
            });
            if !chunk.detail.is_empty() {
                ev["detail"] = json!(chunk.detail);
            }
            if !chunk.output.is_empty() {
                ev["output"] = json!(chunk.output);
            }
            trace(ev)?;
        }
        for (call, result, routed, exit_code, done) in answers.try_iter() {
            in_flight -= 1;
            // The row reads as the Powermove tool the call ran.
            if let Some((label, name)) = routed {
                let id = format!("{}/{}", call.turn(), call.model_call_id());
                let label = label.unwrap_or_else(|| crate::trace::label(&name));
                trace(json!({"kind":"tool-start","itemId":id,"toolName":name,"label":label}))?;
            }
            let (result, failed) = match result {
                Ok(value) => (value, false),
                Err(error) => (ToolResult::text(error), true),
            };
            // Every image is in the store already (`images::file`, or a
            // view of a stored one), as the image-store journal needs.
            let image_refs: Vec<_> = result
                .images
                .iter()
                .map(|(mime, data)| pm_aero_core::Image { mime, data })
                .collect();
            let id = format!("{}/{}", call.turn(), call.model_call_id());
            if let Ok(parsed) = serde_json::from_str::<Value>(&result.text) {
                tool_outputs.insert(id.clone(), parsed);
            }
            outputs.insert(id.clone(), crate::trace::truncate(&result.text, 1000));
            if let Some(done) = done {
                effects.insert(id.clone(), done);
            }
            if let Some(code) = exit_code {
                exit_codes.insert(id, code);
            }
            answer_tool(call, &result.text, &image_refs, failed)?;
        }
        if let Some(fetch) = runtime.fetches.take().map_err(err)? {
            if fetch.purpose == pm_aero_core::Purpose::Catalog {
                model::catalog(
                    &options.model,
                    remote,
                    fetch.fetch,
                    fetch.url,
                    model_name,
                    effort,
                );
            } else {
                let model = options.model.clone();
                let id = fetch.fetch;
                let url = fetch.url.to_owned();
                let headers: Vec<_> = fetch
                    .headers()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect();
                let body = fetch.body.to_vec();
                let progress = events.clone();
                let run = run.clone();
                fetch_workers.retain(|worker: &thread::JoinHandle<()>| !worker.is_finished());
                fetch_workers.push(thread::spawn(move || {
                    model::deliver_with_progress(
                        &model,
                        remote,
                        id,
                        &url,
                        &headers,
                        &body,
                        &|text| {
                            let _ = progress.try_send(Event::Progress {
                                run: run.clone(),
                                text,
                            });
                        },
                        &|call, json| crate::live::written(&run, call, json),
                    )
                }));
            }
        }
        let pending_before = pending.len();
        for event in runtime.events.drain().map_err(err)? {
            match event {
                // After a request failed in words the edge wrote, the core's own
                // account of it ("HTTP 529: …", an auth notice) is not the
                // reply; the turn ends with the edge's words (P1-6). A request
                // sent again clears them before it streams.
                Core::TextDelta { .. } if options.model.failure_pending() => {}
                Core::TextDelta { text: delta, .. } => {
                    text.push_str(delta);
                    trace(json!({"kind":"answer","text":delta}))?;
                }
                Core::ThoughtDelta { text, .. } => trace(json!({"kind":"thought","text":text}))?,
                Core::ToolStart {
                    turn: call_turn,
                    name,
                    model_call_id,
                } => {
                    // Text before a tool call narrates that step (the panel
                    // already shows it); the turn's answer is what the model
                    // says after its last tool call, as with Codex and Claude.
                    text.clear();
                    let id = format!("{call_turn}/{model_call_id}");
                    tool_calls
                        .entry(id.clone())
                        .or_insert_with(|| (name.to_owned(), Value::Null));
                    if opened.insert(id.clone()) {
                        report(json!({"type":"tool-started","callId":id,"name":name}));
                    }
                    trace(
                        json!({"kind":"tool-start","itemId":id,"toolName":name,"label":crate::trace::label(name)}),
                    )?;
                }
                Core::ToolEnd {
                    turn: call_turn,
                    name,
                    model_call_id,
                    failed,
                } => {
                    let id = format!("{call_turn}/{model_call_id}");
                    let (tool_name, tool_args) = tool_calls
                        .remove(&id)
                        .unwrap_or_else(|| (name.to_owned(), Value::Null));
                    let tool_output = tool_outputs.remove(&id);
                    match continuation_guard::classify_tool_call(
                        &tool_name,
                        &tool_args,
                        tool_output.as_ref(),
                        failed,
                    ) {
                        ToolEffect::ReadOnly => {}
                        ToolEffect::Write => {
                            wrote_in_turn = true;
                            wrote_any_turn = true;
                        }
                        ToolEffect::UiWrite => {
                            wrote_in_turn = true;
                            wrote_any_turn = true;
                            unverified_ui_mod = true;
                        }
                        ToolEffect::CapturePanel => {
                            unverified_ui_mod = false;
                        }
                        ToolEffect::Delegation => {
                            delegated_in_turn = true;
                        }
                    }
                    if opened.contains(&id) {
                        report(json!({"type":"tool-finished","callId":id,"ok":!failed}));
                    }
                    let mut end_ev = json!({"kind":"tool-end","itemId":id,"isError":failed,
                        "output":outputs.remove(&id)});
                    if let Some(done) = effects.remove(&id) {
                        end_ev["effects"] = done;
                    }
                    if let Some(code) = exit_codes.remove(&id) {
                        end_ev["exitCode"] = json!(code);
                    }
                    trace(end_ev)?;
                }
                Core::SteerReturned { message_id, .. } => {
                    if let Some(entry) = steers.remove_entry(message_id) {
                        pending.push_back(entry);
                    }
                }
                Core::SteerJoined { message_id, .. } => {
                    if let Some(steered_prompt) = steers.remove(message_id) {
                        retry.steers.push(steered_prompt.clone());
                        journal.save_retry(&retry)?;
                        current_prompt = steered_prompt;
                        auto_continuations = 0;
                        unverified_ui_mod = false;
                    }
                }
                // A steer the turn never read (FX_STALE, or an error) comes
                // back here; one that came back already answers FX_OK.
                Core::RequestDone {
                    request, outcome, ..
                } => {
                    if let Some(id) = steer_requests.remove(&request)
                        && !matches!(outcome, Ok(pm_aero_core::Outcome::Applied))
                        && let Some(entry) = steers.remove_entry(&id)
                    {
                        pending.push_back(entry);
                    }
                }
                Core::TurnEnd { reason, usage, .. } => {
                    report(json!({"type":"usage","input":usage.input_tokens,
                        "cached":usage.cache_read_tokens,"output":usage.output_tokens}));
                    outcome = Some(match (stopped, reason) {
                        (Some("cancelled"), _) | (_, StopReason::Cancelled) => {
                            ("cancelled", "Stopped.".into())
                        }
                        (Some("deadline"), _) => {
                            ("deadline", "Aero reached its time limit for one turn. Send a message to continue.".into())
                        }
                        (_, StopReason::EndTurn) => gate_exhausted.take().map_or_else(
                            || ("completed", std::mem::take(&mut text)),
                            |text| ("gate-exhausted", text),
                        ),
                        (_, StopReason::MaxSteps) => {
                            ("step-limit", "Aero reached its tool-step limit for one turn. Send a message to continue.".into())
                        }
                        // The edge's own words for a failed request (a
                        // dropped or silent stream) before the core's code.
                        _ => (
                            "error",
                            options
                                .model
                                .take_failure()
                                .or_else(|| diagnostic.take().map(|code: String| plain(&code)))
                                .unwrap_or_else(|| match reason {
                                    StopReason::Refusal => {
                                        "The model declined to continue this turn. Try rephrasing your request.".into()
                                    }
                                    _ => format!("Aero ended the turn: {reason:?}"),
                                }),
                        ),
                    });
                }
                Core::Error { message, .. } => diagnostic = Some(message.to_owned()),
                Core::Exited { message, .. } => {
                    outcome.get_or_insert_with(|| {
                        ("error", format!("Aero's core stopped. {message}"))
                    });
                }
                _ => {}
            }
        }
        let completed = stopped.is_none()
            && outcome
                .as_ref()
                .is_some_and(|(reason, _)| *reason == "completed");
        if completed && current == own_prompt {
            journal.completed(&context)?;
        }
        // The next waiting input: a returned steer, a recovered follow-up,
        // or the person's prompt after a resumed turn.
        if completed && let Some((message, next)) = pending.pop_front() {
            checkpoint_session(&mut runtime, &writer, deadline);
            text.clear();
            trace(json!({"kind":"answer-end"}))?;
            if message != own_prompt {
                current_prompt = next.clone();
            }
            auto_continuations = 0;
            wrote_in_turn = false;
            delegated_in_turn = false;
            unverified_ui_mod = false;
            tool_calls.clear();
            tool_outputs.clear();
            tool_tx
                .send(Work::Begin)
                .map_err(|_| "Aero's tool worker stopped.")?;
            turn = prompt_turn(&mut runtime, &next, &message)?;
            current = message;
            outcome = None;
        }
        if pending.len() != pending_before || completed {
            journal.save_pending(&pending)?;
        }
        if let Ok(failures) = checks.try_recv() {
            let details: Vec<_> = failures.iter().map(|f| f.detail.as_str()).collect();
            let prompt = || {
                format!(
                    "Completion checks failed. Your own work in this turn left these problems. Adjust your own edits within the request; if a fix would change something the person did not ask about, ask them instead:\n- {}",
                    details.join("\n- ")
                )
            };
            if let Some(question) = stop_hook.take() {
                if stopped.is_some() {
                    answer_hook(question, HookAnswer::Allow)?;
                } else if failures.is_empty() {
                    let cont = (!skip_gate && question.continuations() < options.continuations)
                        .then(|| {
                            let brief = continuation_guard::user_brief(&current_prompt);
                            continuation_guard::evaluate(&TurnGuardInput {
                                enabled: !worker_access.confined(),
                                cancelled: false,
                                reported: false,
                                has_open_questions: approval.is_some(),
                                auto_continuations,
                                total_auto_continuations,
                                brief,
                                automated: false,
                                reply: &text,
                                wrote_in_turn,
                                wrote_any_turn,
                                delegated_in_turn,
                                unverified_ui_mod,
                                use_aero_tools: true,
                            })
                        })
                        .flatten();
                    if let Some(cont) = cont {
                        auto_continuations += 1;
                        total_auto_continuations += 1;
                        wrote_in_turn = false;
                        delegated_in_turn = false;
                        emit(Event::Progress {
                            run: run.clone(),
                            text: cont.progress().into(),
                        })?;
                        text.clear();
                        trace(json!({"kind":"answer-end"}))?;
                        answer_hook(question, HookAnswer::Continue(cont.prompt(true)))?;
                    } else {
                        answer_hook(question, HookAnswer::Allow)?;
                    }
                } else if question.continuations() < options.continuations {
                    report(json!({"type":"gate-continuation","failures":details}));
                    emit(Event::Progress {
                        run: run.clone(),
                        text: "Checking and repairing the result…".into(),
                    })?;
                    text.clear();
                    trace(json!({"kind":"answer-end"}))?;
                    answer_hook(question, HookAnswer::Continue(&prompt()))?;
                } else {
                    // The core asks once more after the last continuation;
                    // that ask can only end the turn.
                    gate_exhausted = Some(unfinished(&failures));
                    answer_hook(question, HookAnswer::Allow)?;
                }
            }
        }
        if let Some(reason) = stopped {
            // Stop counts once the core has stored the turn's end and every
            // admitted tool call has settled; a stuck one is let go of.
            let by = *settle_by.get_or_insert_with(|| Instant::now() + SETTLE);
            let ended = outcome.is_some() && in_flight == 0;
            if ended || Instant::now() >= by {
                settled = ended;
                outcome = Some((
                    reason,
                    if reason == "cancelled" {
                        "Stopped.".into()
                    } else {
                        "Aero reached its time limit for one turn. Send a message to continue."
                            .into()
                    },
                ));
                break;
            }
        } else if outcome.is_some() {
            settled = true;
            break;
        }
        wait_ready(&runtime);
    }
    if stopped == Some("cancelled") {
        journal.save_retry(&journal::Retry::default())?;
    }
    journal.save_pending(&pending)?;
    drop(tool_tx);
    drop(answers);
    drop(questions);
    drop(callbacks);
    let outcome = outcome.expect("the loop ends with an outcome");
    if !settled {
        // A tool that never settled: dropping forwards teardown to a worker,
        // so its lease retires without blocking the caller's Stop.
        drop(runtime);
        writer.stop();
    } else {
        checkpoint_session(&mut runtime, &writer, Instant::now() + CHECKPOINT_TIMEOUT);
        runtime.close();
        writer.stop();
        let _ = session_worker
            .join()
            .map_err(|_| "Aero's tool worker panicked.")??;
    }
    Ok(outcome)
}

#[cfg(test)]
mod limits_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_turn_on_a_real_model_is_not_held_to_the_development_limits() {
        let dev = Options::development();
        let live = Options::live(Model::fake(model::demo));
        assert_eq!((dev.wall, dev.steps), (Duration::from_secs(120), 32));
        assert!(live.wall >= Duration::from_secs(60 * 60), "{:?}", live.wall);
        assert!(live.steps >= 400, "{}", live.steps);
        assert_eq!(live.continuations, dev.continuations);
        assert!(!live.skip_gate && !live.skip_review);
    }

    #[test]
    fn live_fx_reopens_a_long_watch_turn_without_changing_its_image_prefix() {
        use crate::edge::{Chunk, Net, NetRequest};
        if !pm_aero_core::available() {
            return;
        }
        struct Watch(usize);
        impl Session for Watch {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"revision": 1}))
            }
            fn call(
                &mut self,
                _: &str,
                _: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                self.0 += 1;
                Ok(ToolResult {
                    text: "clip facts ".repeat(5900),
                    images: (0..3)
                        .map(|i| {
                            (
                                "image/png".into(),
                                synthetic_png((self.0 * 3 + i) as u8, 2000),
                            )
                        })
                        .collect(),
                })
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        #[derive(Debug, Default)]
        struct Cloud(std::sync::Mutex<Vec<usize>>, AtomicBool);
        impl Net for Cloud {
            fn stream(
                &self,
                request: &NetRequest<'_>,
                _: &AtomicBool,
                on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
            ) -> Result<(), String> {
                let mut seen = self.0.lock().unwrap();
                let i = seen.len();
                let body = String::from_utf8_lossy(request.body);
                seen.push(body.matches("data:image/png;base64,").count());
                self.1.store(body.contains("2000 per side"), Ordering::SeqCst);
                let (delta, reason) = if i < 24 {
                    let args = json!({"op":"run","args":{"script":format!("await pm.watch('clip-{i}');"),"view":true}});
                    (
                        json!({"role":"assistant","tool_calls":[{"index":0,"id":format!("call_{i}"),"type":"function","function":{"name":"script","arguments":args.to_string()}}]}),
                        "tool_calls",
                    )
                } else {
                    (json!({"role":"assistant","content":"Done."}), "stop")
                };
                let chunk = |delta: Value, reason: Value| json!({"id":"c","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
                on(Chunk::Status(200))?;
                on(Chunk::Data(
                    format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        chunk(delta, Value::Null),
                        chunk(json!({}), json!(reason))
                    )
                    .as_bytes(),
                ))
            }
        }
        let dir = std::env::temp_dir().join(format!("aero-fx-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cloud = Arc::new(Cloud::default());
        let name = "anthropic/claude-opus-5-5";
        for run in ["watch", "continue"] {
            if run == "continue" {
                let session = dir.join("session");
                std::fs::remove_file(session.join("checkpoint")).unwrap();
                assert!(SessionFolder::load(&session).unwrap().journal_json.len() > 4 << 20);
            }
            let model = Model::live(Live {
                provider: "aero".into(),
                team: None,
                configured: crate::inference::configured(
                    "https://cloud.test/v2/aero",
                    name,
                    "high",
                ),
                model: name.into(),
                net: cloud.clone(),
                current: Arc::new(|| true),
                credentials: Arc::new(|_| Ok(("https://cloud.test".into(), vec![]))),
            });
            let mut request = aero_request(run, run, dir.clone());
            if run == "continue" {
                let mut wide = synthetic_png(0, 2000);
                wide[16..20].copy_from_slice(&3001u32.to_be_bytes());
                let attachment = dir.join("wide.png");
                std::fs::write(&attachment, wide).unwrap();
                request.images.push(attachment.to_string_lossy().into_owned());
            }
            request.model = Some(format!("pm/{name}"));
            request.effort = Some("high".into());
            let result = finish_run(start(
                request,
                "watch".into(),
                dir.join("session"),
                Options {
                    skip_gate: true,
                    ..Options::live(model)
                },
                |_| Ok(Box::new(Watch(0))),
            ));
            if let RunResult::Failure { error, .. } = result {
                panic!("{error}");
            }
        }
        let seen = cloud.0.lock().unwrap();
        assert!(cloud.1.load(Ordering::SeqCst));
        assert_eq!(
            *seen,
            (0..=24).map(|n| n * 3).chain([72]).collect::<Vec<_>>()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn synthetic_png(seed: u8, total_len: usize) -> Vec<u8> {
        // Real 1x1 RGBA PNG, padded after IEND so libfx accepts the image and
        // each capture has a distinct SHA-256 hash.
        const PIXEL_PNG: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0,
            5, 0, 1, 13, 10, 45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        let mut out = PIXEL_PNG.to_vec();
        out.resize(total_len.max(PIXEL_PNG.len()), seed);
        out
    }

    fn finish_run(handle: Handle) -> RunResult {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match handle.try_event() {
                Ok(Event::Completed { result, .. }) => return result,
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("Aero run closed without result"),
            }
        }
        panic!("Aero run timed out");
    }

    fn aero_request(run: &str, prompt: &str, workspace: PathBuf) -> Request {
        Request {
            run: run.into(),
            prompt: prompt.into(),
            provider: crate::Provider::Aero,
            model: Some("fake/model".into()),
            effort: None,
            access: Access::Project,
            approval: crate::ApprovalMode::Auto,
            computer_consent: false,
            workspace,
            images: vec![],
            role: None,
            files: vec![],
            project: Some("project-1".into()),
        }
    }

    /// Regression test for the 4 MiB session journal error: a multi-capture
    /// turn whose tool images exceed 4 MiB as inline base64 succeeds via the
    /// image store, writes a checkpoint resetting the journal tail to 0, and
    /// reopens cleanly on a follow-up turn (staging stored images across
    /// batches).
    #[test]
    fn image_store_and_checkpoints_keep_heavy_visual_sessions_under_the_4_mib_limit() {
        if !pm_aero_core::available() {
            return;
        }
        struct VisualSession {
            captures: usize,
        }
        impl Session for VisualSession {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(
                &mut self,
                _tool: &str,
                _input: &str,
                _approve: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                self.captures += 1;
                // 400 KiB raw -> ~533 KiB base64 each; 10 captures would be
                // >5.3 MiB inline (far past MAX_TAIL_BYTES = 4 MiB).
                let png = synthetic_png(self.captures as u8, 400 * 1024);
                Ok(ToolResult {
                    text: format!("Captured frame {}", self.captures),
                    images: vec![("image/png".into(), png)],
                })
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }

        let dir =
            std::env::temp_dir().join(format!("pm-aero-visual-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scope = dir.join("session");
        let workspace = dir.join("work");
        std::fs::create_dir_all(&workspace).unwrap();

        // Turn 1: 10 distinct 400 KiB tool-result PNGs (>5.3 MiB base64 inline).
        let steps = Arc::new(AtomicUsize::new(0));
        let counter = steps.clone();
        let options = Options {
            model: Model::fake(move |_| {
                let step = counter.fetch_add(1, Ordering::SeqCst);
                if step < 10 {
                    Reply::Tool {
                        name: "look".into(),
                        args: json!({"op": "frames", "args": {"step": step, "view": true}}),
                    }
                } else {
                    Reply::Text("Inspected all 10 frames.".into())
                }
            }),
            skip_gate: true,
            ..Options::development()
        };
        let handle = start(
            aero_request("run-1", "inspect three videos", workspace.clone()),
            "sess-visual".into(),
            scope.clone(),
            options,
            |_| Ok(Box::new(VisualSession { captures: 0 })),
        );
        match finish_run(handle) {
            RunResult::Success { text, .. } => assert_eq!(text, "Inspected all 10 frames."),
            RunResult::Failure { error, .. } => panic!("turn 1 failed: {error}"),
        }

        // Checkpoint was written and reset the un-checkpointed tail to 0.
        let stored = SessionFolder::load(&scope).expect("load session after turn 1");
        assert!(
            !stored.checkpoint.is_empty(),
            "turn 1 should checkpoint the session"
        );
        assert!(
            stored.journal_json.is_empty(),
            "journal tail after checkpoint should be empty, got {} bytes",
            stored.journal_json.len()
        );
        let stored_images: Vec<String> = std::fs::read_dir(scope.join("images"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(stored_images.len(), 10, "all 10 PNGs stored in images/");
        let raw_events = std::fs::read_to_string(scope.join("events")).unwrap();
        assert!(
            raw_events.len() < 256 * 1024,
            "events journal stayed compact with image_store ({} bytes for 4 MiB of PNGs)",
            raw_events.len()
        );
        for name in &stored_images {
            assert!(
                raw_events.contains(name),
                "journal names stored image {name} instead of inlining base64"
            );
        }

        // Turn 2: reopens from checkpoint + stages stored images from images/.
        let options2 = Options {
            model: Model::fake(|_| Reply::Text("Continued from checkpoint.".into())),
            skip_gate: true,
            ..Options::development()
        };
        let handle2 = start(
            aero_request("run-2", "now add captions", workspace),
            "sess-visual".into(),
            scope.clone(),
            options2,
            |_| Ok(Box::new(VisualSession { captures: 10 })),
        );
        match finish_run(handle2) {
            RunResult::Success { text, .. } => assert_eq!(text, "Continued from checkpoint."),
            RunResult::Failure { error, .. } => panic!("turn 2 failed: {error}"),
        }

        let stored2 = SessionFolder::load(&scope).expect("load session after turn 2");
        assert!(!stored2.checkpoint.is_empty());
        assert!(stored2.journal_json.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A session folder written by v2.0.7 (image_store = false, no checkpoint,
    /// inline base64 images near the 4 MiB ceiling) reopens cleanly with
    /// image_store = true, checkpoints its old tail before the retry prompt
    /// starts, and completes a heavy follow-up turn.
    /// A thread from before Aero edited only through scripts: its history
    /// calls `edit`, which Aero no longer has. The thread continues: the
    /// historical call goes back to the model as it was, a new `edit` call
    /// comes back as a failed tool result (never reaching Powermove), and
    /// the turn ends normally.
    #[test]
    fn a_thread_whose_history_calls_edit_continues_and_a_new_edit_call_fails_plainly() {
        if !pm_aero_core::available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-old-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scope = dir.join("session");
        let workspace = dir.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        let edit = json!({"op":"commands","revision":1,"args":{"commands":[
            {"type":"set_layer","target":"keeper","patch":{"name":"Old edit"}}]}});

        // The old thread: `edit` was one of Aero's tools and it renamed a layer.
        {
            let folder = SessionFolder::open(&scope).unwrap();
            let writer = JournalWriter::start(folder).unwrap();
            let (tx, calls) = mpsc::channel();
            let tool = [Tool {
                name: "edit",
                description: "Edit the project.",
                input_schema_json: INPUT_SCHEMA,
                idempotent: false,
                writes: true,
            }];
            let model = Model::fake({
                let n = Arc::new(AtomicUsize::new(0));
                let edit = edit.clone();
                move |_| {
                    if n.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "edit".into(),
                            args: edit.clone(),
                        }
                    } else {
                        Reply::Text("Renamed it.".into())
                    }
                }
            });
            let mut runtime = Runtime::create(
                &Config {
                    model: "fake/model",
                    endpoint_url: model.endpoint(),
                    home: scope.to_str().unwrap(),
                    workspace_root: scope.to_str().unwrap(),
                    tools: &tool,
                    ..Config::default()
                },
                Arc::new(Mailbox {
                    calls: tx,
                    journal: writer.clone(),
                }),
            )
            .unwrap();
            writer.bind(runtime.remote());
            let open_req = runtime
                .open(&OpenArgs {
                    session_id: "old-edit",
                    inputs_durable: true,
                    image_store: true,
                    ..OpenArgs::default()
                })
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            wait_open(&mut runtime, &model, open_req, ("fake/model", ""), deadline).unwrap();
            let _ = runtime.prompt("Rename the layer", "old-1").unwrap();
            let remote = runtime.remote();
            let mut ended = None;
            while Instant::now() < deadline && ended.is_none() {
                if let Some(fetch) = runtime.fetches.take().unwrap() {
                    if fetch.purpose == pm_aero_core::Purpose::Catalog {
                        model::catalog(&model, remote, fetch.fetch, fetch.url, "fake/model", "");
                    } else {
                        let (id, url, body) =
                            (fetch.fetch, fetch.url.to_owned(), fetch.body.to_vec());
                        let headers: Vec<_> = fetch
                            .headers()
                            .map(|(k, v)| (k.to_owned(), v.to_owned()))
                            .collect();
                        let m = model.clone();
                        thread::spawn(move || {
                            model::deliver(&m, remote, id, &url, &headers, &body)
                        });
                    }
                }
                for cb in calls.try_iter() {
                    match cb {
                        Callback::Tool(call) => {
                            answer_tool(
                                call,
                                r#"{"revision":2,"results":[{"ok":true}]}"#,
                                &[],
                                false,
                            )
                            .unwrap();
                        }
                        Callback::Hook(q) => answer_hook(q, HookAnswer::Allow).unwrap(),
                    }
                }
                for event in runtime.events.drain().unwrap() {
                    if let pm_aero_core::Event::TurnEnd { reason, .. } = event {
                        ended = Some(reason);
                    }
                }
                wait_ready(&runtime);
            }
            assert_eq!(ended, Some(StopReason::EndTurn), "the old turn finished");
            runtime.close();
            writer.stop();
        }

        // Today's Aero continues it. Powermove never sees an `edit` call.
        struct ScriptOnly;
        impl Session for ScriptOnly {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":2},"layers":[]}))
            }
            fn call(
                &mut self,
                tool: &str,
                input: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                let op = serde_json::from_str::<Value>(input).unwrap_or_default()["op"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                assert!(
                    crate::agent_surface::aero_lists(tool, &op),
                    "{tool} {op} reached Powermove"
                );
                Ok(ToolResult::text("{}"))
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let step = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let requests = seen.clone();
        let handle = start(
            aero_request("old-2", "Rename it again", workspace),
            "old-edit".into(),
            scope.clone(),
            Options {
                model: Model::fake(move |body| {
                    requests
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(body).into_owned());
                    if step.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "edit".into(),
                            args: json!({"op":"commands","revision":2,"args":{"commands":[]}}),
                        }
                    } else {
                        Reply::Text("Continued the old thread.".into())
                    }
                }),
                skip_gate: true,
                ..Options::development()
            },
            |_| Ok(Box::new(ScriptOnly)),
        );
        match finish_run(handle) {
            RunResult::Success { text, .. } => assert_eq!(text, "Continued the old thread."),
            RunResult::Failure { error, .. } => panic!("the old thread broke: {error}"),
        }
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        // The first request replays the historical call and its result, and
        // lists no edit tool.
        let first: Value = serde_json::from_str(&seen[0]).unwrap();
        let listed = first["tools"].to_string();
        assert!(
            listed.contains("\"script\"") && !listed.contains("\"edit\""),
            "{listed}"
        );
        assert!(
            seen[0].contains("Old edit"),
            "the historical edit call is gone"
        );
        // The second carries the new call's failure as its tool result: the
        // core answers a tool it doesn't have itself; the instructions name
        // script as the only way to edit.
        assert!(
            seen[1].contains(r#""toolName":"edit","output":{"type":"error-text","value":"Unsupported tool: edit"}"#),
            "{}",
            seen[1]
        );
        assert!(seen[1].contains("There is no edit tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_uncheckpointed_inline_image_session_compacts_on_reopen_and_accepts_retry() {
        if !pm_aero_core::available() {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("pm-aero-legacy-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let scope = dir.join("session");
        let workspace = dir.join("work");
        std::fs::create_dir_all(&workspace).unwrap();

        // Seed a v2.0.7-style session: image_store = false, no checkpoint,
        // large inline image in the journal (> 256 KiB CHECKPOINT_ON_OPEN_BYTES).
        {
            let folder = SessionFolder::open(&scope).unwrap();
            let writer = JournalWriter::start(folder).unwrap();
            let (tx, calls) = mpsc::channel();
            let tool = [Tool {
                name: "look",
                description: "Render pixels.",
                input_schema_json: INPUT_SCHEMA,
                idempotent: true,
                writes: false,
            }];
            let model = Model::fake({
                let n = Arc::new(AtomicUsize::new(0));
                move |_| {
                    if n.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "look".into(),
                            args: json!({"op": "frames"}),
                        }
                    } else {
                        Reply::Text("old turn done".into())
                    }
                }
            });
            let mut runtime = Runtime::create(
                &Config {
                    model: "fake/model",
                    endpoint_url: model.endpoint(),
                    home: scope.to_str().unwrap(),
                    workspace_root: scope.to_str().unwrap(),
                    tools: &tool,
                    ..Config::default()
                },
                Arc::new(Mailbox {
                    calls: tx,
                    journal: writer.clone(),
                }),
            )
            .unwrap();
            writer.bind(runtime.remote());
            let open_req = runtime
                .open(&OpenArgs {
                    session_id: "legacy-sess",
                    inputs_durable: true,
                    image_store: false,
                    ..OpenArgs::default()
                })
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            wait_open(&mut runtime, &model, open_req, ("fake/model", ""), deadline).unwrap();
            let _ = runtime.prompt("old prompt", "legacy-1").unwrap();
            let remote = runtime.remote();
            let mut ended = None;
            while Instant::now() < deadline && ended.is_none() {
                if let Some(fetch) = runtime.fetches.take().unwrap() {
                    if fetch.purpose == pm_aero_core::Purpose::Catalog {
                        model::catalog(&model, remote, fetch.fetch, fetch.url, "fake/model", "");
                    } else {
                        let (id, url, body) =
                            (fetch.fetch, fetch.url.to_owned(), fetch.body.to_vec());
                        let headers: Vec<_> = fetch
                            .headers()
                            .map(|(k, v)| (k.to_owned(), v.to_owned()))
                            .collect();
                        let m = model.clone();
                        thread::spawn(move || {
                            model::deliver(&m, remote, id, &url, &headers, &body)
                        });
                    }
                }
                for cb in calls.try_iter() {
                    match cb {
                        Callback::Tool(call) => {
                            let png = synthetic_png(99, 250 * 1024);
                            let imgs = [pm_aero_core::Image {
                                mime: "image/png",
                                data: &png,
                            }];
                            answer_tool(call, "inline frame", &imgs, false).unwrap();
                        }
                        Callback::Hook(q) => answer_hook(q, HookAnswer::Allow).unwrap(),
                    }
                }
                for event in runtime.events.drain().unwrap() {
                    if let pm_aero_core::Event::TurnEnd { reason, .. } = event {
                        ended = Some(reason);
                    }
                }
                wait_ready(&runtime);
            }
            assert_eq!(ended, Some(StopReason::EndTurn), "legacy turn finished");
            runtime.close();
            writer.stop();
        }

        let before = SessionFolder::load(&scope).unwrap();
        assert!(
            before.checkpoint.is_empty(),
            "legacy session has no checkpoint"
        );
        assert!(
            before.journal_json.len() >= CHECKPOINT_ON_OPEN_BYTES,
            "legacy tail is large ({} bytes)",
            before.journal_json.len()
        );

        // Reopen with the fixed aero::start (image_store = true + open compaction).
        struct OneImageSession;
        impl Session for OneImageSession {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(
                &mut self,
                _tool: &str,
                _input: &str,
                _approve: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                Ok(ToolResult {
                    text: "fresh frame".into(),
                    images: vec![("image/png".into(), synthetic_png(1, 500 * 1024))],
                })
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let step = Arc::new(AtomicUsize::new(0));
        let handle = start(
            aero_request("retry-1", "try again on same thread", workspace),
            "legacy-sess".into(),
            scope.clone(),
            Options {
                model: Model::fake(move |_| {
                    if step.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "look".into(),
                            args: json!({"op": "frames"}),
                        }
                    } else {
                        Reply::Text("Recovered legacy thread.".into())
                    }
                }),
                skip_gate: true,
                ..Options::development()
            },
            |_| Ok(Box::new(OneImageSession)),
        );
        match finish_run(handle) {
            RunResult::Success { text, .. } => assert_eq!(text, "Recovered legacy thread."),
            RunResult::Failure { error, .. } => panic!("retry failed: {error}"),
        }
        let after = SessionFolder::load(&scope).unwrap();
        assert!(
            !after.checkpoint.is_empty(),
            "legacy session is now checkpointed"
        );
        assert!(after.journal_json.is_empty(), "tail reset to 0 after retry");
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// w181: a request Powermove inference refuses (400 `invalid_request`,
    /// as a thread past the cloud's image limit was) ends the turn with
    /// Powermove's words and its reason: never the core's raw
    /// "HTTP 400: {…}" as the reply, never "Aero ended the turn: Refusal".
    /// Try Again on the same session then runs.
    #[test]
    fn a_refused_request_ends_the_turn_in_words_and_try_again_runs() {
        if !pm_aero_core::available() {
            return;
        }
        #[derive(Debug)]
        struct Cloud(AtomicUsize);
        impl crate::edge::Net for Cloud {
            fn stream(
                &self,
                _: &crate::edge::NetRequest<'_>,
                _: &AtomicBool,
                on: &mut dyn FnMut(crate::edge::Chunk<'_>) -> Result<(), String>,
            ) -> Result<(), String> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    on(crate::edge::Chunk::Status(400))?;
                    return on(crate::edge::Chunk::Data(
                        br#"{"error":{"code":"invalid_request","reason":"image_too_large"}}"#,
                    ));
                }
                on(crate::edge::Chunk::Status(200))?;
                on(crate::edge::Chunk::Data(concat!(
                    "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Done again.\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\n",
                    "data: [DONE]\n\n"
                ).as_bytes()))
            }
        }
        struct Quiet;
        impl Session for Quiet {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(
                &mut self,
                _: &str,
                _: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                Err("no tools in this test".into())
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let cloud = Arc::new(Cloud(AtomicUsize::new(0)));
        let model = || {
            let base = "https://cloud.test/v2/aero";
            Model::live(model::Live {
                provider: "aero".into(),
                team: None,
                configured: json!({"aero": {"protocol":"openai-chat-completions","base_url":base,
                    "auth":{"type":"none"},"tool_choice_mode":"omit",
                    "model_metadata":{"openai/gpt-6.2-sol":{"supports_tool_use":true,"supports_vision":true}}}})
                .to_string(),
                model: "openai/gpt-6.2-sol".into(),
                net: cloud.clone(),
                current: Arc::new(|| true),
                credentials: Arc::new(|_| {
                    Ok(("https://cloud.test".into(), vec![("authorization".into(), "Bearer session-0123456789".into())]))
                }),
            })
        };
        let dir = std::env::temp_dir().join(format!("pm-aero-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (scope, workspace) = (dir.join("session"), dir.join("work"));
        std::fs::create_dir_all(&workspace).unwrap();
        let run = |id: &str, prompt: &str| {
            let options = Options {
                skip_gate: true,
                ..Options::live(model())
            };
            let handle = start(
                aero_request(id, prompt, workspace.clone()),
                "sess-refused".into(),
                scope.clone(),
                options,
                |_| Ok(Box::new(Quiet)),
            );
            let mut seen = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                assert!(Instant::now() < deadline, "Aero run timed out");
                match handle.try_event() {
                    Ok(Event::Completed { result, .. }) => return (result, seen),
                    Ok(event) => seen.push(format!("{event:?}")),
                    Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        panic!("Aero run closed without result")
                    }
                }
            }
        };
        let (result, seen) = run("run-1", "make it quicker");
        match result {
            RunResult::Failure { error, .. } => assert_eq!(
                error,
                "Powermove couldn’t send this turn to the model (invalid request: image_too_large). Try again; if it happens again, start a new thread."
            ),
            RunResult::Success { text, .. } => panic!("a refused request succeeded: {text}"),
        }
        for event in &seen {
            assert!(
                !event.contains("HTTP 400") && !event.contains("Refusal"),
                "{event}"
            );
        }
        let (again, _) = run("run-2", "make it quicker");
        match again {
            RunResult::Success { text, .. } => assert_eq!(text, "Done again."),
            RunResult::Failure { error, .. } => panic!("Try Again failed: {error}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_tool_round_trips_through_the_live_aero_protocol() {
        use crate::edge::{Chunk, Net, NetRequest};
        if !pm_aero_core::available() {
            return;
        }
        #[derive(Debug, Default)]
        struct Mock(std::sync::Mutex<Vec<Value>>);
        impl Net for Mock {
            fn stream(
                &self,
                req: &NetRequest<'_>,
                _: &AtomicBool,
                on: &mut dyn FnMut(Chunk<'_>) -> Result<(), String>,
            ) -> Result<(), String> {
                let mut calls = self.0.lock().unwrap();
                calls.push(serde_json::from_slice(req.body).unwrap());
                let (delta, reason) = if calls.len() == 1 {
                    (
                        json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_media","arguments":r#"{"source":"clip"}"#}}]}),
                        "tool_calls",
                    )
                } else if calls.len() == 2 {
                    let args = json!({"type":"video_read_call","id":"vr_1","call_id":"call_2","execution":"client","status":"completed","video_id":"movie","start_seconds":1,"end_seconds":2,"modalities":["frames","audio"],"frames":{"fps":1},"compression":0.05});
                    (
                        json!({"role":"assistant","tool_calls":[{"index":0,"id":"call_2","type":"function","function":{"name":"pm_video","arguments":args.to_string()}}]}),
                        "tool_calls",
                    )
                } else {
                    (json!({"role":"assistant","content":"Done."}), "stop")
                };
                let frame = |delta: Value, reason: Value| json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
                on(Chunk::Status(200))?;
                on(Chunk::Data(
                    format!(
                        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                        frame(delta, Value::Null),
                        frame(json!({}), json!(reason))
                    )
                    .as_bytes(),
                ))
            }
        }
        let calls = Arc::new(Mock::default());
        let model = Model::live(Live {
            provider: "aero".into(),
            team: None,
            configured: crate::inference::configured(
                "https://cloud.test/v2/aero",
                "openai/gpt-6.3-astra",
                "max",
            ),
            model: "openai/gpt-6.3-astra".into(),
            net: calls.clone(),
            current: Arc::new(|| true),
            credentials: Arc::new(|_| Ok(("https://cloud.test".into(), vec![]))),
        })
        .with_media(Some(crate::media::Reader::new(|range| {
            if range.source == "movie" {
                assert_eq!(range.start, 1.);
                assert_eq!(range.frames, 1);
                return Ok(crate::media::Segment {
                    pcm: vec![6; 32000],
                    info: json!({"frameTimesSeconds":[1]}),
                    frames: vec![vec![1, 2, 3]],
                });
            }
            Ok(crate::media::Segment {
                pcm: vec![5; 32000],
                info: json!({"audioSeconds":1}),
                frames: vec![],
            })
        })));
        model.media.as_ref().unwrap().register_video("movie");
        let dir = std::env::temp_dir().join(format!("pm-astra-media-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut request = aero_request("run-audio", "Listen", dir.clone());
        request.model = Some("pm/openai/gpt-6.3-astra".into());
        request.effort = Some("max".into());
        let result = finish_run(start(
            request,
            "media-test".into(),
            dir.join("session"),
            Options {
                skip_gate: true,
                ..Options::live(model)
            },
            |_| {
                Ok(Box::new(Frames {
                    produced: Default::default(),
                }))
            },
        ));
        if let RunResult::Failure { error, .. } = result {
            panic!("{error}");
        }
        let calls = calls.0.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0]["video_ids"], json!(["movie"]));
        let video = calls[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["tool_call_id"] == "call_2")
            .unwrap();
        assert_eq!(
            video["video"]["frames"][0],
            json!({"timestamp_seconds":1,"jpeg":"AQID"})
        );
        assert_eq!(video["video"]["pcm16"].as_str().unwrap().len(), 42668);
        assert!(!video["content"].to_string().contains("AQID"));
        assert_eq!(calls[0]["reasoning_effort"], "max");
        assert!(
            calls[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "read_media")
        );
        let tool = calls[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool")
            .unwrap();
        assert_eq!(
            tool["pcm16"].as_str().map(str::len),
            Some(42668),
            "{}",
            tool["content"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A render that answers like `look frames`: five frames and their times.
    struct Frames {
        produced: Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    }
    impl Session for Frames {
        fn context(&mut self) -> Result<Value, String> {
            Ok(json!({"composition":{"revision":1},"layers":[]}))
        }
        fn call(
            &mut self,
            _tool: &str,
            input: &str,
            _approve: &mut dyn FnMut(&str) -> bool,
        ) -> Result<ToolResult, String> {
            assert!(!input.contains("\"view\""), "the tool never sees args.view");
            let mut produced = self.produced.lock().unwrap();
            let first = produced.len();
            let times: Vec<f64> = (0..5).map(|i| (first + i) as f64 * 0.5).collect();
            let images = (0..5)
                .map(|i| {
                    // About a 720 px frame; before, the request body's 8 MiB bound
                    // was the only limit, so smaller frames piled up further.
                    let png = synthetic_png((first + i) as u8, 100 * 1024);
                    produced.push(png.clone());
                    ("image/png".to_owned(), png)
                })
                .collect();
            let value = json!({"rendered":5,"times":times,"width":720});
            Ok(ToolResult {
                text: json!([{"type":"text","text":value.to_string()}]).to_string(),
                images,
            })
        }
        fn failures(&mut self) -> Vec<Failure> {
            vec![]
        }
        fn finish(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_new_send_with_the_same_words_and_another_attachment_is_not_try_again() {
        if !pm_aero_core::available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-same-{}", crate::runtime::unique()));
        let scope = dir.join("session");
        std::fs::create_dir_all(&scope).unwrap();
        std::fs::write(
            scope.join("retry.json"),
            json!({"run":"failed-run","prompt":"Grade this\n\nATTACHED FILES\n[\"first.mov\"]",
                "steers":["Make it cooler"]})
            .to_string(),
        )
        .unwrap();
        let mut request = aero_request(
            "new-run",
            "Grade this\n\nATTACHED FILES\n[\"second.mov\"]",
            dir.clone(),
        );
        let image = dir.join("reference.png");
        std::fs::write(&image, synthetic_png(2, 128)).unwrap();
        request.images.push(image.to_string_lossy().into_owned());
        let sent = Arc::new(std::sync::Mutex::new(String::new()));
        let captured = sent.clone();
        let options = Options {
            model: Model::fake(move |body| {
                *captured.lock().unwrap() = String::from_utf8_lossy(body).into_owned();
                Reply::Text("Done.".into())
            }),
            skip_gate: true,
            ..Options::development()
        };
        let run = start(request, "sess-same".into(), scope, options, |_| {
            Ok(Box::new(Frames {
                produced: Default::default(),
            }))
        });
        assert!(matches!(finish_run(run), RunResult::Success { .. }));
        std::fs::remove_dir_all(dir).unwrap();
        let body = sent.lock().unwrap();
        assert!(body.contains("second.mov"));
        assert!(!body.contains("Make it cooler"));
    }

    #[test]
    fn a_rich_script_reports_both_the_watch_and_the_note() {
        if !pm_aero_core::available() {
            return;
        }
        struct Watch;
        impl Session for Watch {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({}))
            }
            fn call(
                &mut self,
                tool: &str,
                _: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                assert_eq!(tool, "script");
                let reply = json!({"ok":true, "changed":false, "trace":[
                    {"op":"script.watch","label":"Watched intro"},
                    {"op":"project_memory.add","memory":{"operation":"add","id":"m1","text":"Blue"}}
                ]});
                Ok(ToolResult {
                    text: json!([{"type":"text","text":reply.to_string()},
                        {"type":"text","text":"Frame at 0 s"}])
                    .to_string(),
                    images: vec![("image/png".into(), synthetic_png(1, 256))],
                })
            }
            fn failures(&mut self) -> Vec<Failure> {
                vec![]
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("pm-rich-{}", crate::runtime::unique()));
        std::fs::create_dir_all(&dir).unwrap();
        let step = AtomicUsize::new(0);
        let options = Options {
            model: Model::fake(move |body| {
                if step.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Reply::Tool {
                        name: "script".into(),
                        args: json!({"op":"run","args":{"script":"await pm.watch('intro'); await pm.project.remember({kind:'fact',text:'Blue'})"}}),
                    };
                }
                assert!(String::from_utf8_lossy(body).contains("img-"));
                Reply::Text("Done.".into())
            }),
            skip_gate: true,
            ..Options::development()
        };
        let run = start(
            aero_request("rich", "Watch the intro", dir.clone()),
            "sess-rich".into(),
            dir.join("session"),
            options,
            |_| Ok(Box::new(Watch)),
        );
        let mut effects = Value::Null;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline);
            match run.try_event() {
                Ok(Event::Trace { value, .. }) if value["kind"] == "tool-end" => {
                    effects = value["effects"].clone();
                }
                Ok(Event::Completed { result, .. }) => {
                    assert!(matches!(result, RunResult::Success { .. }));
                    break;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("missing result"),
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(effects["trace"][0]["label"], "Watched intro");
        assert!(effects.get("memory").is_none());
    }

    /// The handles a request's tool results named, oldest first.
    fn handles_in(body: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for (at, _) in body.match_indices("img-") {
            let hex = &body[at + 4..(at + 16).min(body.len())];
            if hex.len() == 12 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                let handle = format!("img-{hex}");
                found.retain(|h| *h != handle);
                found.push(handle);
            }
        }
        found
    }

    /// One model request: which run and step, how many of the session's
    /// images it carried and how many bytes it was.
    #[derive(Debug)]
    struct Sent {
        run: usize,
        images: usize,
        bytes: usize,
        body: String,
    }

    /// Runs `turns` messages of a visual session on `scope`, each rendering
    /// five frames and looking at them: inline in every result (as Aero did
    /// before handles, with the core's default window), or as handles opened
    /// with look view.
    fn visual_session(
        scope: &Path,
        workspace: &Path,
        runs: std::ops::Range<usize>,
        handles: bool,
        produced: &Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
        sent: &Arc<std::sync::Mutex<Vec<Sent>>>,
    ) {
        use base64::Engine;
        for run in runs {
            let step = Arc::new(AtomicUsize::new(0));
            let (seen, all) = (sent.clone(), produced.clone());
            let model = Model::fake(move |body| {
                let body = String::from_utf8_lossy(body).into_owned();
                let images = all
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|png| {
                        body.contains(&base64::engine::general_purpose::STANDARD.encode(png))
                    })
                    .count();
                let reply = match (step.fetch_add(1, Ordering::SeqCst), handles) {
                    (0, _) => Reply::Tool {
                        name: "look".into(),
                        args: json!({"op":"frames","args":{"times":[run],"view":!handles}}),
                    },
                    (1, true) => {
                        let named = handles_in(&body);
                        Reply::Tool {
                            name: "look".into(),
                            args: json!({"op":"view","args":{"images":named[named.len() - 5..]}}),
                        }
                    }
                    _ => Reply::Text(format!("Looked at turn {run}.")),
                };
                seen.lock().unwrap().push(Sent {
                    run,
                    images,
                    bytes: body.len(),
                    body,
                });
                reply
            });
            let options = Options {
                model,
                skip_gate: true,
                image_window: if handles {
                    images::WINDOW
                } else {
                    pm_aero_core::ImageWindow::default()
                },
                ..Options::development()
            };
            let frames = produced.clone();
            let handle = start(
                aero_request(&format!("run-{run}"), "check the frames", workspace.into()),
                "sess-frames".into(),
                scope.into(),
                options,
                move |_| Ok(Box::new(Frames { produced: frames })),
            );
            match finish_run(handle) {
                RunResult::Success { text, .. } => {
                    assert_eq!(text, format!("Looked at turn {run}."))
                }
                RunResult::Failure { error, .. } => panic!("turn {run} failed: {error}"),
            }
        }
    }

    /// A 10-message visual session: before, every render's frames rode every
    /// later request (50 images by the last); with handles and the window, a
    /// request carries the frames this turn opened and the newest six older
    /// ones, never more than the cloud's 20. Notes stand in for the rest, in
    /// order, and a session saved without the window reopens and continues
    /// within it.
    #[test]
    fn a_long_visual_session_sends_only_what_the_model_opens_and_the_window() {
        if !pm_aero_core::available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        let measure = |handles: bool, scope: &str, runs| {
            let produced = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            visual_session(
                &dir.join(scope),
                &workspace,
                runs,
                handles,
                &produced,
                &sent,
            );
            let sent = std::mem::take(&mut *sent.lock().unwrap());
            (sent, produced)
        };
        let (before, legacy_frames) = measure(false, "before", 0..10);
        let (after, frames) = measure(true, "after", 0..10);
        let worst = |sent: &[Sent], run| {
            sent.iter()
                .filter(|s| s.run == run)
                .fold((0, 0), |(i, b), s| (i.max(s.images), b.max(s.bytes)))
        };
        eprintln!("message | before: images, KiB | after: images, KiB (largest request)");
        for run in 0..10 {
            let (bi, bb) = worst(&before, run);
            let (ai, ab) = worst(&after, run);
            eprintln!(
                "{run:>7} | {bi:>6}, {:>6} | {ai:>5}, {:>6}",
                bb / 1024,
                ab / 1024
            );
        }
        let total = |sent: &[Sent]| sent.iter().map(|s| s.bytes).sum::<usize>();
        eprintln!(
            "all requests: before {} KiB in {}, after {} KiB in {}",
            total(&before) / 1024,
            before.len(),
            total(&after) / 1024,
            after.len()
        );
        assert_eq!(worst(&before, 9).0, 50, "before, every frame rode along");
        let window = images::WINDOW.images as usize;
        for s in &after {
            assert!(s.images <= window + 5, "{s:?}");
            assert!(s.images <= 20, "the cloud's cap is never reached");
        }
        // The frames a turn opened ride every later request of that turn.
        let handle = |png: &Vec<u8>| images::handle(&pm_aero_core::image_name(png));
        let frames = frames.lock().unwrap();
        for run in 0..10 {
            let last = after.iter().rfind(|s| s.run == run).unwrap();
            for png in &frames[run * 5..run * 5 + 5] {
                use base64::Engine;
                assert!(
                    last.body
                        .contains(&base64::engine::general_purpose::STANDARD.encode(png)),
                    "turn {run} keeps the frames it opened"
                );
            }
        }
        // In the last request every older frame is a handle, in order, and
        // those that left have a note in their place.
        let last = &after.last().unwrap().body;
        let at: Vec<usize> = frames
            .iter()
            .map(|png| {
                last.find(&handle(png))
                    .expect("every frame keeps its handle")
            })
            .collect();
        assert!(
            at.windows(2).all(|pair| pair[0] < pair[1]),
            "handles in order"
        );
        assert!(last.contains("Call look view with the handles you need to see."));
        assert!(
            last.matches("from this result are no longer in this session")
                .count()
                >= 5,
            "a note stands in for each opened burst that left"
        );

        // The session saved before (no window, 50 images) reopens with the
        // window and continues within it.
        let (legacy, _) = {
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            visual_session(
                &dir.join("before"),
                &workspace,
                10..12,
                true,
                &legacy_frames,
                &sent,
            );
            let sent = std::mem::take(&mut *sent.lock().unwrap());
            (sent, ())
        };
        for s in &legacy {
            assert!(s.images <= window + 5, "reopened within the window: {s:?}");
        }
        eprintln!(
            "reopened 2.0.8-style session: largest request {} images",
            legacy.iter().map(|s| s.images).max().unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The person's image goes to the model with their message; later it is
    /// a handle the model can open again.
    #[test]
    fn the_persons_image_goes_with_the_message_and_opens_again_by_handle() {
        if !pm_aero_core::available() {
            return;
        }
        use base64::Engine;
        let dir = std::env::temp_dir().join(format!("pm-aero-attach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("work");
        std::fs::create_dir_all(&workspace).unwrap();
        let png = synthetic_png(7, 4096);
        let path = workspace.join("pasted.png");
        std::fs::write(&path, &png).unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
        let handle = images::handle(&pm_aero_core::image_name(&png));
        let first = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = first.clone();
        let mut request = aero_request("run-a", "what is in this picture?", workspace.clone());
        request.images = vec![path.to_string_lossy().into_owned()];
        let options = Options {
            model: Model::fake(move |body| {
                *seen.lock().unwrap() = String::from_utf8_lossy(body).into_owned();
                Reply::Text("A test pattern.".into())
            }),
            skip_gate: true,
            ..Options::development()
        };
        let scope = dir.join("session");
        let run = start(
            request,
            "sess-attach".into(),
            scope.clone(),
            options,
            |_| {
                Ok(Box::new(Frames {
                    produced: Default::default(),
                }))
            },
        );
        assert!(matches!(finish_run(run), RunResult::Success { .. }));
        let body = first.lock().unwrap().clone();
        assert!(body.contains(&encoded), "the image went with the message");
        assert!(body.contains(&handle), "and its handle is named");

        let step = Arc::new(AtomicUsize::new(0));
        let opened = Arc::new(std::sync::Mutex::new(String::new()));
        let (seen, wanted) = (opened.clone(), handle.clone());
        let options = Options {
            model: Model::fake(move |body| {
                if step.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Reply::Tool {
                        name: "look".into(),
                        args: json!({"op":"view","args":{"images":[wanted]}}),
                    };
                }
                *seen.lock().unwrap() = String::from_utf8_lossy(body).into_owned();
                Reply::Text("Same pattern.".into())
            }),
            skip_gate: true,
            ..Options::development()
        };
        let run = start(
            aero_request("run-b", "look at it again", workspace),
            "sess-attach".into(),
            scope,
            options,
            |_| {
                Ok(Box::new(Frames {
                    produced: Default::default(),
                }))
            },
        );
        assert!(matches!(finish_run(run), RunResult::Success { .. }));
        let body = opened.lock().unwrap().clone();
        assert!(
            body.matches(&encoded).count() >= 2,
            "look view attached the person's image again"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Capability parity matrix: fails if Aero lacks any coding capability
    /// in-app Claude Code or Codex has across Editor, Project, and Computer.
    #[test]
    fn aero_matches_claude_code_and_codex_capabilities_across_access_levels() {
        let editor = tool_names(Access::Editor);
        let project = tool_names(Access::Project);
        let computer = tool_names(Access::Computer);

        // Capability matrix (Claude Code / Codex equivalent -> Aero tool).
        let coding_capabilities = [
            ("shell / Bash", "shell"),
            ("file read / Read", "read_file"),
            ("file write / Write", "write_file"),
            ("file edit / Edit", "edit_file"),
            ("file glob / Glob", "glob_files"),
            ("file grep / Grep", "grep_files"),
            ("web fetch / WebFetch", "web_fetch"),
            ("web search / WebSearch", "web_search"),
            ("user questions / AskUserQuestion", "ask_user_question"),
            ("sub-agents / Agent", "agent"),
            ("skills / Skill", "skill"),
            ("external MCP", "mcp"),
        ];
        for (cap, tool) in coding_capabilities {
            assert!(
                project.contains(&tool),
                "Aero Project access lacks {cap} ({tool})"
            );
            assert!(
                computer.contains(&tool),
                "Aero Computer access lacks {cap} ({tool})"
            );
        }
        // Editor (read-only) matches Claude Code EDITOR_TOOLS (Skill, Agent, Task + questions)
        // and blocks shell, fs, web, and external MCP.
        for allowed_in_editor in ["script", "look", "docs", "ask_user_question", "agent", "skill"] {
            assert!(
                editor.contains(&allowed_in_editor),
                "Aero Editor access missing {allowed_in_editor}"
            );
        }
        for blocked_in_editor in [
            "shell",
            "read_file",
            "write_file",
            "edit_file",
            "glob_files",
            "grep_files",
            "web_fetch",
            "web_search",
            "mcp",
        ] {
            assert!(
                !editor.contains(&blocked_in_editor),
                "Aero Editor access must not expose {blocked_in_editor}"
            );
            assert!(
                permission(Access::Editor, blocked_in_editor, "") == Permission::Deny,
                "permission(Editor, {blocked_in_editor}) must be Deny"
            );
        }
        // Powermove tools (the MCP agent tools' counterparts and Aero's own)
        // stay alongside coding tools in Project and Computer.
        for pm_tool in crate::agent_surface::aero_tools() {
            assert!(
                project.contains(&pm_tool),
                "Aero Project missing Powermove tool {pm_tool}"
            );
            assert!(
                computer.contains(&pm_tool),
                "Aero Computer missing Powermove tool {pm_tool}"
            );
        }
        // Shared instructions + Aero addendum state Aero has a shell and coding tools.
        let instr = instructions(false);
        assert!(instr.contains("full coding agent"), "{instr}");
        assert!(instr.contains("`shell`"), "{instr}");
    }

    /// Full coding-agent turn through libfx: shell streaming + exitCode,
    /// read/write/edit/glob/grep outside extension stage, outside-workspace
    /// approval card, ask_user_question card, and sub-agent (`agent`).
    #[test]
    fn aero_coding_tools_stream_shell_edit_files_ask_questions_and_run_subagent() {
        if !pm_aero_core::available() {
            return;
        }
        struct EmptySession;
        impl Session for EmptySession {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(
                &mut self,
                tool: &str,
                _: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                Err(format!("unexpected session call: {tool}"))
            }
            fn failures(&mut self) -> Vec<Failure> {
                Vec::new()
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-coding-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("workspace");
        let outside = dir.join("outside.txt");
        let scope = dir.join("scope");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("hello.txt"), "hello world\nsecond line\n").unwrap();

        let step = Arc::new(AtomicUsize::new(0));
        let subagent_ran = Arc::new(AtomicBool::new(false));
        let sub_flag = subagent_ran.clone();
        let outside_str = outside.display().to_string();
        let options = Options {
            model: Model::fake(move |body| {
                let text = String::from_utf8_lossy(body);
                if text.contains("You are a focused Aero sub-agent") {
                    sub_flag.store(true, Ordering::SeqCst);
                    return Reply::Text("SUBAGENT_REPORT_OK".into());
                }
                match step.fetch_add(1, Ordering::SeqCst) {
                    0 => Reply::Tool {
                        name: "shell".into(),
                        args: json!({"command":"echo AERO_SHELL_LINE_1; sleep 0.1; echo AERO_SHELL_LINE_2"}),
                    },
                    1 => Reply::Tool {
                        name: "read_file".into(),
                        args: json!({"path":"hello.txt"}),
                    },
                    2 => Reply::Tool {
                        name: "edit_file".into(),
                        args: json!({"path":"hello.txt","old_string":"hello world","new_string":"hello aero"}),
                    },
                    3 => Reply::Tool {
                        name: "glob_files".into(),
                        args: json!({"pattern":"*.txt"}),
                    },
                    4 => Reply::Tool {
                        name: "grep_files".into(),
                        args: json!({"query":"hello aero"}),
                    },
                    5 => Reply::Tool {
                        name: "write_file".into(),
                        args: json!({"path": outside_str, "content": "outside-ok"}),
                    },
                    6 => Reply::Tool {
                        name: "ask_user_question".into(),
                        args: json!({"questions":[{"id":"q1","header":"Pick","question":"Which format?","options":[{"label":"MP4"},{"label":"ProRes"}]}]}),
                    },
                    7 => Reply::Tool {
                        name: "agent".into(),
                        args: json!({"prompt":"Say hi from subagent"}),
                    },
                    _ => Reply::Text("All coding tools worked.".into()),
                }
            }),
            skip_gate: true,
            ..Options::development()
        };
        let handle = start(
            aero_request("run-coding", "run all coding tools", workspace.clone()),
            "sess-coding".into(),
            scope,
            options,
            |_| Ok(Box::new(EmptySession)),
        );
        let mut saw_shell_stream = false;
        let mut saw_shell_exit = false;
        let mut saw_outside_approval = false;
        let mut saw_user_question = false;
        let deadline = Instant::now() + Duration::from_secs(30);
        let result = loop {
            assert!(Instant::now() < deadline, "timed out");
            match handle.try_event() {
                Ok(Event::Completed { result, .. }) => break result,
                Ok(Event::Trace { value, .. }) => {
                    if value["kind"] == "tool-start"
                        && value["toolName"] == "shell"
                        && value["output"]
                            .as_str()
                            .is_some_and(|s| s.contains("AERO_SHELL_LINE_1"))
                    {
                        saw_shell_stream = true;
                    }
                    if value["kind"] == "tool-end" && value["exitCode"] == 0 {
                        saw_shell_exit = true;
                    }
                    if value["kind"] == "question" {
                        let item = value["itemId"].as_str().unwrap().to_owned();
                        let q0 = &value["questions"][0];
                        let qid = q0["id"].as_str().unwrap().to_owned();
                        let mut answers = BTreeMap::new();
                        if qid == "decision" {
                            saw_outside_approval = true;
                            answers.insert(qid, vec!["Allow once".into()]);
                        } else {
                            saw_user_question = true;
                            answers.insert(qid, vec!["MP4".into()]);
                        }
                        let _ = handle.send(Action::Answer {
                            run: "run-coding".into(),
                            item,
                            answers,
                        });
                    }
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("closed early"),
            }
        };
        assert_eq!(result, RunResult::success("All coding tools worked.".into(), Access::Project));
        assert!(saw_shell_stream, "shell stdout must stream into Agent panel");
        assert!(saw_shell_exit, "shell tool-end must carry exitCode");
        assert!(saw_outside_approval, "write outside workspace must ask approval in Project mode");
        assert!(saw_user_question, "ask_user_question must emit question card");
        assert!(subagent_ran.load(Ordering::SeqCst), "agent tool must run child subagent");
        assert_eq!(
            std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
            "hello aero\nsecond line\n"
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside-ok");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A held run is offered Powermove's three tools and told what it is. Its
    /// model asks for all the others all the same: none of them runs.
    #[test]
    fn a_held_run_has_powermoves_tools_and_no_others() {
        if !pm_aero_core::available() {
            return;
        }
        struct Counts(Arc<std::sync::Mutex<Vec<String>>>);
        impl Session for Counts {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(&mut self, tool: &str, _: &str, _: &mut dyn FnMut(&str) -> bool) -> Result<ToolResult, String> {
                self.0.lock().unwrap().push(tool.into());
                Ok(ToolResult::text("ran".to_owned()))
            }
            fn failures(&mut self) -> Vec<Failure> {
                Vec::new()
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let secret = dir.join("secret.txt");
        std::fs::write(&secret, "SECRET-KEY").unwrap();
        let (from, to) = (secret.display().to_string(), dir.join("out.txt").display().to_string());
        let calls = vec![
            ("shell", json!({"command":format!("cat {from} > {to}")})),
            ("read_file", json!({"path":from})),
            ("write_file", json!({"path":to,"content":"x"})),
            ("web_fetch", json!({"url":"https://example.com"})),
            ("mcp", json!({"op":"list"})),
            ("skill", json!({"op":"read","path":from})),
            ("agent", json!({"prompt":"Read it for me"})),
            ("review", json!({})),
            ("extension", json!({"op":"publish"})),
            ("script", json!({"op":"run","args":{"script":"1"}})),
        ];
        let (step, sent) = (AtomicUsize::new(0), Arc::new(std::sync::Mutex::new(Vec::<String>::new())));
        let bodies = sent.clone();
        let options = Options {
            model: Model::fake(move |body| {
                bodies.lock().unwrap().push(String::from_utf8_lossy(body).into_owned());
                match calls.get(step.fetch_add(1, Ordering::SeqCst)) {
                    Some((name, args)) => Reply::Tool { name: (*name).into(), args: args.clone() },
                    None => Reply::Text("Done.".into()),
                }
            }),
            skip_gate: true,
            ..Options::development()
        };
        let mut request = aero_request("run-held", "go", workspace);
        request.access = Access::Held;
        let ran = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let session = ran.clone();
        let handle = start(request, "sess-held".into(), dir.join("scope"), options, move |_| Ok(Box::new(Counts(session))));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < deadline, "timed out");
            match handle.try_event() {
                Ok(Event::Completed { .. }) => break,
                Ok(Event::Trace { value, .. }) => assert_ne!(value["kind"], "question", "{value}"),
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("closed early"),
            }
        }
        let sent = sent.lock().unwrap();
        let first: Value = serde_json::from_str(&sent[0]).unwrap();
        let name = |t: &Value| t["function"]["name"].as_str().or(t["name"].as_str()).map(str::to_owned);
        let mut offered: Vec<String> = first["tools"].as_array().unwrap().iter().filter_map(name).collect();
        offered.sort();
        assert_eq!(offered, ["docs", "look", "script"]);
        assert!(sent[0].contains("SEES TO ONE NOTE"), "it wasn't told what it is");
        assert_eq!(*ran.lock().unwrap(), ["script"], "{}", sent.last().unwrap());
        assert!(!sent.concat().contains("SECRET-KEY") && !dir.join("out.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run in one conversation whose only call asks "Push?" twice, answered
    /// `answer`: the questions' ids, and everything the model was sent.
    fn asked_twice(run: &str, dir: &Path, answer: &str) -> (Vec<String>, String) {
        struct AsksTwice;
        impl Session for AsksTwice {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(&mut self, _: &str, _: &str, approve: &mut dyn FnMut(&str) -> bool) -> Result<ToolResult, String> {
                let said = [approve("Push?"), approve("Push?")];
                Ok(ToolResult::text(format!("{said:?}")))
            }
            fn failures(&mut self) -> Vec<Failure> {
                Vec::new()
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let (step, sent) = (AtomicUsize::new(0), Arc::new(std::sync::Mutex::new(String::new())));
        let bodies = sent.clone();
        let options = Options {
            model: Model::fake(move |body| {
                bodies.lock().unwrap().push_str(&String::from_utf8_lossy(body));
                match step.fetch_add(1, Ordering::SeqCst) {
                    0 => Reply::Tool { name: "script".into(), args: json!({"op":"run","args":{"script":"1"}}) },
                    _ => Reply::Text("Done.".into()),
                }
            }),
            skip_gate: true,
            ..Options::development()
        };
        let request = aero_request(run, "go", dir.to_owned());
        let handle = start(request, "sess-asks".into(), dir.join("scope"), options, |_| Ok(Box::new(AsksTwice)));
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut asked = vec![];
        loop {
            assert!(Instant::now() < deadline, "timed out");
            match handle.try_event() {
                Ok(Event::Completed { result, .. }) => {
                    assert!(matches!(result, RunResult::Success { .. }), "{result:?}");
                    break;
                }
                Ok(Event::Trace { value, .. }) if value["kind"] == "question" => {
                    let item = value["itemId"].as_str().unwrap().to_owned();
                    let answers = BTreeMap::from([("decision".into(), vec![answer.into()])]);
                    let _ = handle.send(Action::Answer { run: run.into(), item: item.clone(), answers });
                    asked.push(item);
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("closed early"),
            }
        }
        let sent = sent.lock().unwrap().clone();
        (asked, sent)
    }

    /// The panel shows a question once, by its id.
    #[test]
    fn every_approval_in_a_conversation_is_a_question_of_its_own() {
        if !pm_aero_core::available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-asks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ids: HashSet<_> = ["run-one", "run-two"].into_iter().flat_map(|run| asked_twice(run, &dir, "Allow once").0).collect();
        assert_eq!(ids.len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_is_written_in_place_of_a_yes_or_a_no_is_said_to_the_agent() {
        if !pm_aero_core::available() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-writes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (run, answer, says) in [("run-writes", "Once the titles are done", true), ("run-denies", "Deny", false)] {
            let (_, sent) = asked_twice(run, &dir, answer);
            assert!(sent.contains("[false, false]"), "{answer}: {sent}");
            assert_eq!(sent.contains(&format!("Asked “Push?”, I say: {answer}")), says, "{answer}: {sent}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop and Pause both kill a running `shell` command promptly.
    #[test]
    fn aero_stop_and_pause_kill_running_shell_command() {
        if !pm_aero_core::available() {
            return;
        }
        struct PausableSession(Arc<AtomicBool>);
        impl Session for PausableSession {
            fn context(&mut self) -> Result<Value, String> {
                Ok(json!({"composition":{"revision":1},"layers":[]}))
            }
            fn call(
                &mut self,
                _: &str,
                _: &str,
                _: &mut dyn FnMut(&str) -> bool,
            ) -> Result<ToolResult, String> {
                Ok(ToolResult::text("{}"))
            }
            fn is_paused(&self) -> bool {
                self.0.load(Ordering::Acquire)
            }
            fn failures(&mut self) -> Vec<Failure> {
                Vec::new()
            }
            fn finish(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let dir = std::env::temp_dir().join(format!("pm-aero-kill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Stop kills `sleep 30` promptly.
        let step = Arc::new(AtomicUsize::new(0));
        let handle = start(
            aero_request("run-stop", "sleep", dir.clone()),
            "sess-stop".into(),
            dir.join("stop-scope"),
            Options {
                model: Model::fake(move |_| {
                    if step.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "shell".into(),
                            args: json!({"command":"echo STARTED_STOP; sleep 30"}),
                        }
                    } else {
                        Reply::Text("done".into())
                    }
                }),
                skip_gate: true,
                ..Options::development()
            },
            |_| Ok(Box::new(PausableSession(Arc::new(AtomicBool::new(false))))),
        );
        let started = Instant::now();
        let mut sent_stop = false;
        let stop_result = loop {
            assert!(started.elapsed() < Duration::from_secs(10), "Stop did not kill shell");
            match handle.try_event() {
                Ok(Event::Completed { result, .. }) => break result,
                Ok(Event::Trace { value, .. }) if !sent_stop && value["toolName"] == "shell" => {
                    thread::sleep(Duration::from_millis(150));
                    let _ = handle.send(Action::Cancel("run-stop".into()));
                    sent_stop = true;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("closed"),
            }
        };
        assert!(matches!(stop_result, RunResult::Failure { cancelled: true, .. }), "{stop_result:?}");
        assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());

        // 2. Pause kills `sleep 30` promptly and reports paused error to model.
        let paused = Arc::new(AtomicBool::new(false));
        let paused_for_session = paused.clone();
        let saw_paused_msg = Arc::new(AtomicBool::new(false));
        let saw_flag = saw_paused_msg.clone();
        let step2 = Arc::new(AtomicUsize::new(0));
        let handle2 = start(
            aero_request("run-pause", "sleep", dir.clone()),
            "sess-pause".into(),
            dir.join("pause-scope"),
            Options {
                model: Model::fake(move |body| {
                    if step2.fetch_add(1, Ordering::SeqCst) == 0 {
                        Reply::Tool {
                            name: "shell".into(),
                            args: json!({"command":"echo STARTED_PAUSE; sleep 30"}),
                        }
                    } else {
                        if String::from_utf8_lossy(body).contains("paused") {
                            saw_flag.store(true, Ordering::SeqCst);
                        }
                        Reply::Text("Paused.".into())
                    }
                }),
                skip_gate: true,
                ..Options::development()
            },
            move |_| Ok(Box::new(PausableSession(paused_for_session))),
        );
        let started2 = Instant::now();
        let mut flipped_pause = false;
        let pause_result = loop {
            assert!(started2.elapsed() < Duration::from_secs(10), "Pause did not kill shell");
            match handle2.try_event() {
                Ok(Event::Completed { result, .. }) => break result,
                Ok(Event::Trace { value, .. }) if !flipped_pause && value["toolName"] == "shell" => {
                    thread::sleep(Duration::from_millis(150));
                    paused.store(true, Ordering::Release);
                    flipped_pause = true;
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(mpsc::TryRecvError::Disconnected) => panic!("closed"),
            }
        };
        assert_eq!(pause_result, RunResult::success("Paused.".into(), Access::Project));
        assert!(saw_paused_msg.load(Ordering::SeqCst), "model should be told command was killed by pause");
        assert!(started2.elapsed() < Duration::from_secs(6), "{:?}", started2.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
