use crate::{Automation, Error, Result, catalog, commands, failure, json_value, success, views};
use pm_kernel::session::{ShellCall, ShellReply};
use pm_kernel::{ActorHistoryMark, Origin};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

mod cutout;
pub(crate) mod hold;
pub(crate) mod script;
pub(crate) use cutout::CUTOUT as SCRIPT_CUTOUT;
pub(crate) use script::{
    CARD as SCRIPT_CARD, MODEL as SCRIPT_MODEL, CODE3D as SCRIPT_CODE3D, FrameStore, PROGRESS as SCRIPT_PROGRESS, RESULT as SCRIPT_RESULT, SHOW as SCRIPT_SHOW,
    SKILLS as SCRIPT_SKILLS, STATE as SCRIPT_STATE, UI as SCRIPT_UI, WATCH as SCRIPT_WATCH,
};
#[path = "aero_tools.rs"]
pub mod aero_tools;
use hold::PendingHold;

/// Tools the running app answers on its main thread (`SurfaceHook`).
const PANEL_TOOLS: &[&str] = &[
    "panel_begin",
    "panel_build",
    "open_panel",
    "get_panel_state",
    "interact_panel",
    "capture_panel",
    "computer_use_panel",
    "set_panel_layout",
    "get_workspace_state",
    "list_commands",
    "run_command",
];
/// The shell's live docks and workspace replace the saved ones; panels the
/// window registered natively join the kernel's registrations.
fn live_layout(mut saved: Value, live: &Value) -> Value {
    if !live.is_object() {
        return saved;
    }
    for key in ["workspace", "docks", "window"] {
        if !live[key].is_null() {
            saved[key] = live[key].clone();
        }
    }
    let mut panels = saved["registeredPanels"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for panel in live["registeredPanels"].as_array().into_iter().flatten() {
        if !panels.iter().any(|p| p["id"] == panel["id"]) {
            panels.push(panel.clone());
        }
    }
    saved["registeredPanels"] = json!(panels);
    saved
}
/// Commands on the person's own view and transport (playhead, playback,
/// viewer and timeline view, selection, tabs): private to every agent session
/// (w197), reachable only through `pm.ui.present` when the person asks.
pub(crate) fn on_the_persons_view(command: &str) -> bool {
    // Link Clips and the source edits change the project (undoable), not
    // their view.
    if matches!(
        command,
        "timeline.toggleLink" | "timeline.insertClip" | "timeline.overwriteClip" | "timeline.appendClip"
    ) {
        return false;
    }
    command.starts_with("viewer.")
        || command.starts_with("timeline.")
        || command.starts_with("transport.")
        || matches!(
            command,
            "play"
                | "pause"
                | "fitView"
                | "fitComposition"
                | "fitComp"
                | "selectAll"
                | "deselect"
                | "nextTab"
                | "previousTab"
                | "gotoStart"
                | "gotoEnd"
                | "toggleLoop"
                | "stepFrames"
                | "shuttleForward"
                | "shuttleBackward"
                | "shuttleStop"
        )
}
/// App commands an in-app agent runs on its own: the parts of the app it
/// owns outright (the keymap, as Settings › Shortcuts writes it).
pub(crate) const AGENT_UI_COMMANDS: &[&str] = &[
    "shortcuts",
    // The look and extension lifecycle (looks slice 2): the person's own
    // controls, run for them on request; they touch no project.
    "look.reset",
    "look.choose",
    "extension.undo",
    "extension.setEnabled",
];
/// Where a session's `pm.state` is kept between sessions: its project and
/// the in-app agent run it belongs to (none for an external client).
fn state_key(project: &str, run: Option<&str>) -> String {
    format!("{project}\u{0}{}", run.unwrap_or_default())
}
/// The run (and its MCP access: "editor", "project" or [`crate::held::ACCESS`])
/// a grant token names.
fn agent(token: Option<&str>, host: &Automation) -> Option<(String, String)> {
    (host.agent_grants.as_ref()?)(token?)
}
/// What a session that runs with "editor" access is told of itself.
fn situation(held: bool) -> &'static str {
    if held {
        "This run sees to a client's note: read and change the open project with run_script and look with render_frames. Nothing else is open to it."
    } else {
        "Planning only: read with run_script and look with render_frames; edits are refused in this session."
    }
}
/// Main's orchestrator tools, answered by the window that runs the caller.
const ORCHESTRATION_TOOLS: &[&str] = &[
    "orchestrator_capabilities",
    "delegate_task",
    "task_status",
    "task_send",
    "task_cancel",
    "thread_watch",
    "thread_unwatch",
];
pub(crate) struct Transaction {
    /// The document as the run found it (shared with the kernel's
    /// publication, never copied), restored by a rollback.
    pub(crate) snapshot: pm_kernel::Snapshot,
    pub(crate) mark: ActorHistoryMark,
    pub(crate) revision: u64,
    pub(crate) changed: bool,
    pub(crate) interleaved: bool,
    pub(crate) label: String,
}
pub(crate) struct Active {
    pub(crate) project: Option<String>,
    pub(crate) document: Option<u64>,
    access: String,
    context: String,
    /// Only a live host-issued Agent-panel grant enables internal editing.
    internal: bool,
    /// A held run's session: an "editor" one that [`crate::held`] answers for.
    held: bool,
    baseline: u64,
    pub(crate) transaction: Option<Transaction>,
    workspace: Option<PathBuf>,
    /// The run's extension stage; renewed after each publication.
    stage: Option<crate::extensions::Stage>,
    run: String,
    publications: u32,
    /// What it published and has not removed since.
    published: std::collections::BTreeSet<String>,
    owner: Option<String>,
    committed: bool,
    external_actions: bool,
    /// Panel controls ran during this run (main's `panelActions`): their own
    /// editor Undo applies, so the run never snapshot-restores over them.
    panel_actions: bool,
    /// Private agent focus; never publish this into Interface selection.
    focus: Vec<String>,
    time: f64,
    /// A private `transport.seek` set `time`: it no longer follows the
    /// user's playhead (external sessions otherwise track it per call).
    own_time: bool,
    /// The person's last message, whose playhead and selection these are.
    pub(crate) asked: Option<pm_agents::launch::Asked>,
    pub(crate) default_comp: Option<String>,
    focus_comp: Option<String>,
    comp_focus: std::collections::HashMap<Option<String>, Vec<String>>,
    known_layers: std::collections::HashSet<String>,
}
impl Active {
    /// "Here" and "this" mean where the person was as they sent their
    /// message, not where playback has got to since: the run's time and
    /// selection start there, and move there again when they direct it.
    fn follow(&mut self, host: &Automation, token: Option<&str>) {
        let Some(asked) = token.and_then(|token| (host.agent_asked.as_ref()?)(token)) else {
            return;
        };
        if self.project.as_deref() != Some(&asked.project)
            || self.asked.as_ref().map(|a| a.message) == Some(asked.message)
        {
            return;
        }
        self.time = asked.time;
        self.own_time = false;
        self.focus = asked.selection.clone();
        self.asked = Some(asked);
    }
    fn editor_permits(&self, name: &str) -> bool {
        if self.held {
            crate::held::open(name)
        } else if self.internal {
            catalog::composition_names().iter().any(|tool| tool == name)
        } else {
            catalog::permits("inspection", name)
        }
    }
}
/// One connection owns one session and workspace. No session credential is
/// exposed in MCP results. Drop/disconnect attempts guarded rollback.
pub struct McpSession {
    pub(crate) host: Arc<Mutex<Automation>>,
    pub(crate) active: Option<Active>,
    /// The grant token of the provider run that launched this connection
    /// (`--agent-run`), resolved through the host on every use: a token that
    /// doesn't resolve (forged, or its run ended) refuses further calls.
    pub(crate) agent_token: Option<String>,
    pub(crate) writer: u32,
    closed: bool,
    pending: Option<PendingHold>,
    bypass_hold: bool,
    hold_note: Option<Value>,
    /// Its close rolled the run's edits back ([`Self::take_rolled_back`]).
    rolled_back: bool,
    panel_lease: Option<crate::panel_lease::Lease>,
    pub(crate) aero_project: Option<String>,
    /// The project this connection last created or opened outside a session:
    /// its next session works there, whichever window is in front by then.
    opened: Option<String>,
    aero_revision: Option<u64>,
    /// The record of what the file about to be imported was cut out of.
    cut_out_of: Option<Value>,
    /// While a script runs: when its time is up. Its calls wait at most
    /// until then, and nothing it asked for lands after.
    script_deadline: Option<std::time::Instant>,
    /// While a script runs: the clock its own time is counted on.
    script_clock: Option<Arc<pm_runtime_v8::Clock>>,
    /// The extensions a running script published. They stay installed when
    /// it fails, so the interface it goes back to keeps their panels.
    pub(crate) script_published: Vec<String>,
    /// While a script runs: Aero's Stop flag (if any), polled alongside
    /// `script_deadline` and `run_revoked()` during waits (pause, exports).
    script_halt: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// While a script runs that the model is still writing ([`crate::live`]).
    script_live: Option<Arc<pm_runtime_v8::Live>>,
    /// Set by the transport when this connection's client is gone mid-call:
    /// its script halts and rolls back (w223).
    connection_lost: Arc<std::sync::atomic::AtomicBool>,
    /// While a script starts a parallel read: the media and speech tools
    /// hand back their work in `deferred` (checked and prepared, not run).
    pub(crate) defer_reads: bool,
    pub(crate) deferred: Option<Box<dyn FnOnce() -> Result<Value> + Send>>,
    /// Images the running script showed (`pm.show`), for its result.
    pub(crate) script_shown: Vec<Value>,
    /// Frames `pm.show` couldn't show this run (past the cap, or unknown):
    /// said in the script's result, never only in pm.show's return.
    pub(crate) script_not_shown: usize,
    /// The script wrote staged extension files: what already runs is updated
    /// when it ends.
    pub(crate) script_wrote: bool,
    /// What the running script watched (`pm.watch`): each watch's digest,
    /// frames and sound, as content blocks for its result.
    pub(crate) script_watched: Vec<Value>,
    /// What the running script's watches spent of its room.
    pub(crate) script_watch_spent: crate::watch::Room,
    /// Seconds of sound this session's watches handed its model (a session
    /// outside a run's thread; a thread's count is the host's), and those
    /// the running script holds for its result, taken from the count of
    /// `heard_in` (its run's conversation, as found when they were taken).
    pub(crate) heard: f64,
    pub(crate) heard_held: f64,
    pub(crate) heard_in: Option<(String, std::path::PathBuf)>,
    /// The client's own name and version (`initialize`'s `clientInfo`):
    /// what a client Powermove didn't launch is handed (`pm.watch`).
    pub(crate) client: Option<(String, String)>,
    /// The session began by itself on an outside client's first tool call
    /// (no start_session): each edit is kept as it lands, one Undo step a
    /// script, and a disconnect keeps them. A session the client started
    /// itself still rolls back what it left unfinished.
    pub(crate) implicit: bool,
    /// Where the running call's progress lines go (`pm.progress`): the
    /// transport sets it around a call whose client asked for progress.
    pub(crate) progress_sink: Option<Box<dyn FnMut(Value) + Send>>,
    /// Host-side image bytes behind opaque frame handles during a script run
    /// (keeps pixels out of the V8 heap).
    pub(crate) script_frames: Arc<Mutex<FrameStore>>,
    /// Per-session bounded scratchpad (`pm.state`), persists across scripts
    /// in one session and clears when the session ends.
    pub(crate) script_state: std::collections::BTreeMap<String, Value>,
    /// The last script's returned value as JSON when it was too big to hand
    /// back whole (`pm.result.last()` / `pm.result.page(n)` read it).
    pub(crate) script_overflow: Option<String>,
    /// The last script, when it failed and left nothing: what `fix` edits.
    pub(crate) failed_script: Option<String>,
    /// The running script's starting focus, restored when it rolls back.
    pub(crate) script_focus: Option<script::FocusMark>,
    /// The open composition (id, name) at this session's last read: a read
    /// after the person opens another one says so.
    pub(crate) seen_comp: Option<(String, String)>,
    /// Aero's `edit captions`: a finished caption job hands back its
    /// command, which Aero writes as its own checked edit.
    aero_captions: bool,
    /// While `pm.ui.present` runs a command in the person's view.
    pub(crate) presenting: bool,
    /// What this run showed in the person's view (`pm.ui.present`), in order:
    /// the run's log of every time it acted on their view.
    pub(crate) presented: Vec<Value>,
    /// Live UI control plane (layout, theme, chrome, keymap, tools, viewport, timeline UI).
    pub(crate) control_plane: crate::control_plane::SessionControlPlane,
    /// Captured UI control-plane snapshot before a script runs, for atomic rollback.
    pub(crate) script_ui: Option<crate::control_plane::UiControlSnapshot>,
    /// Visible-interface verification: every UI mutation bumps the revision;
    /// a whole-window capture after it marks it verified. The completion
    /// gates (Aero's stop hook, host final verification) refuse to treat a
    /// UI change as done while `ui_revision > ui_verified_revision`.
    pub(crate) ui: UiVerification,
}
/// What this connection changed in the visible interface and whether the
/// agent has looked at the whole window since (see [`McpSession::note_ui_change`]).
#[derive(Clone, Debug, Default)]
pub struct UiVerification {
    pub revision: u64,
    pub verified_revision: u64,
    /// Distinct operations since the last verified capture (bounded).
    pub pending: Vec<String>,
}
impl UiVerification {
    pub fn unverified(&self) -> bool {
        self.revision > self.verified_revision
    }
}
/// Captures that show the whole window (or a whole-window surface), and so
/// verify interface changes. A single panel or the toolbar alone does not.
pub(crate) fn verifies_window(panel: &str) -> bool {
    matches!(
        panel.trim().to_ascii_lowercase().as_str(),
        "window" | "editor" | "home" | "recents" | "trash" | "store"
    )
}
/// Tools whose success changes what the person sees in the window.
pub(crate) fn changes_visible_ui(name: &str, args: &Value) -> bool {
    match name {
        "publish_extensions" | "set_panel_layout" => true,
        "panel_build" => args["event"] == "ready",
        _ => false,
    }
}
pub(crate) struct ScriptStaging {
    pub(crate) project: String,
    pub(crate) composition: Option<String>,
    pub(crate) base_revision: u64,
    pub(crate) virtual_revision: u64,
    pub(crate) base_snapshot: pm_kernel::Snapshot,
    pub(crate) store: pm_kernel::DocumentStore,
    pub(crate) gesture: Option<pm_kernel::GestureId>,
    pub(crate) runtime_state: pm_kernel::state::StateSnapshot,
    pub(crate) commands: Vec<pm_kernel::Command>,
    pub(crate) selection: Vec<String>,
    pub(crate) initial_selection: Vec<String>,
    pub(crate) known_layers: std::collections::HashSet<String>,
    pub(crate) label: String,
}
fn attach_hold_note(name: &str, result: &mut Value, pending: &mut Option<Value>) {
    let Some(note) = pending.take() else {
        return;
    };
    match result {
        Value::Object(fields) => {
            fields.insert("coeditNote".into(), note);
        }
        Value::Array(content)
            if [
                "render_frames",
                "render_effect_lab",
                "probe_media",
                "sample_media_frames",
                "media_contact_sheet",
                "media_waveform",
                "capture_panel",
                "computer_use_panel",
            ]
            .contains(&name) =>
        {
            content.push(json!({"type":"text","text":note.to_string()}));
        }
        _ => *pending = Some(note),
    }
}
#[cfg(test)]
mod coedit_notes {
    use super::*;
    #[test]
    fn image_results_keep_their_content_and_receive_a_text_note() {
        let mut value = json!([{"type":"image","data":"synthetic","mimeType":"image/png"}]);
        let original = value[0].clone();
        let mut note = Some(json!({"status":"applied"}));
        attach_hold_note("render_frames", &mut value, &mut note);
        assert_eq!(value[0], original);
        assert_eq!(value[1]["type"], "text");
        assert!(note.is_none());
    }
    #[test]
    fn plain_list_results_preserve_the_note_for_the_next_object_result() {
        let mut list = json!(["asset"]);
        let mut note = Some(json!({"status":"dropped"}));
        attach_hold_note("list_media", &mut list, &mut note);
        assert_eq!(list, json!(["asset"]));
        assert!(note.is_some());
        let mut next = json!({"revision":3});
        attach_hold_note("get_project_state", &mut next, &mut note);
        assert_eq!(next["coeditNote"]["status"], "dropped");
        assert!(note.is_none());
    }
}
fn next_writer() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
/// The tools that edit the open project.
const EDITS: [&str; 4] = ["apply_commands", "edit_layer_strips", "edit_video", "edit_3d"];
/// What the kernel answers an edit planned on an older revision.
const CHANGED: &str = "The project changed or has an open edit";

impl McpSession {
    pub fn new(host: Arc<Mutex<Automation>>) -> Self {
        Self {
            host,
            active: None,
            agent_token: None,
            writer: next_writer(),
            closed: false,
            pending: None,
            bypass_hold: false,
            hold_note: None,
            panel_lease: None,
            aero_project: None,
            opened: None,
            aero_revision: None,
            cut_out_of: None,
            aero_captions: false,
            rolled_back: false,
            script_deadline: None,
            script_clock: None,
            script_published: Vec::new(),
            script_halt: None,
            script_live: None,
            connection_lost: Arc::default(),
            defer_reads: false,
            deferred: None,
            script_shown: Vec::new(),
            script_not_shown: 0,
            script_wrote: false,
            script_watched: Vec::new(),
            script_watch_spent: crate::watch::Room::NONE,
            heard: 0.,
            heard_held: 0.,
            heard_in: None,
            client: None,
            implicit: false,
            progress_sink: None,
            script_frames: Arc::new(Mutex::new(FrameStore::default())),
            script_state: std::collections::BTreeMap::new(),
            script_overflow: None,
            failed_script: None,
            script_focus: None,
            seen_comp: None,
            presenting: false,
            presented: Vec::new(),
            control_plane: crate::control_plane::SessionControlPlane::default(),
            script_ui: None,
            ui: UiVerification::default(),
        }
    }
    /// Records a visible interface change (`what` is the op or tool name).
    /// Mirrors it into the run's host completion receipt so host final
    /// verification captures the window even for Claude Code / Codex runs.
    pub(crate) fn note_ui_change(&mut self, what: &str) {
        self.ui.revision += 1;
        if self.ui.pending.len() < 24 && !self.ui.pending.iter().any(|p| p == what) {
            self.ui.pending.push(what.to_owned());
        }
        let owner = self.active.as_ref().and_then(|a| a.owner.clone());
        if let Some(owner) = owner
            && let Ok(mut host) = self.host.lock()
        {
            host.completion_ui_change(&owner, what);
        }
    }
    /// Nothing is left to look at: the whole window was captured, or this
    /// run has no window it may capture.
    pub(crate) fn note_ui_capture(&mut self) {
        self.ui.verified_revision = self.ui.revision;
        self.ui.pending.clear();
        let owner = self.active.as_ref().and_then(|a| a.owner.clone());
        if let Some(owner) = owner
            && let Ok(mut host) = self.host.lock()
        {
            host.completion_ui_verified(&owner);
        }
    }
    /// Whether this run still has to capture the window it changed. A run
    /// without a project owes nothing while every window has a project.
    pub fn owes_ui_capture(&self) -> bool {
        if !self.ui.unverified() {
            return false;
        }
        if self.active.as_ref().is_none_or(|session| session.project.is_some()) {
            return true;
        }
        let surfaces = self.host.lock().ok().and_then(|host| host.surfaces.clone());
        !surfaces.is_some_and(|surfaces| {
            surfaces
                .call("get_panel_layout", None, &json!({}))
                .is_err_and(|e| e.is_no_window())
        })
    }
    /// The interface verification state (for completion gates).
    pub fn ui_verification(&self) -> &UiVerification {
        &self.ui
    }
    /// Whether this session's close rolled its edits back (the run ended
    /// without keeping them): asked once, after `close`.
    pub fn take_rolled_back(&mut self) -> bool {
        std::mem::take(&mut self.rolled_back)
    }
    /// What an agent sees, typed against this session's live registry.
    pub fn tools(&self) -> Value {
        let mut tools = crate::script::listing_for(&self.script_registry());
        if !matches!(self.held(), Ok(false)) {
            tools.as_array_mut().unwrap().retain(|tool| tool["name"].as_str().is_some_and(crate::held::open));
        }
        tools
    }
    /// Whether this is a held run's connection, by its token: read again at
    /// every call, never from what the session or its client says.
    fn held(&self) -> Result<bool> {
        if self.agent_token.is_none() {
            return Ok(false);
        }
        let host = self.host.lock().map_err(|_| Error::unavailable("headless host stopped"))?;
        Ok(agent(self.agent_token.as_deref(), &host).is_some_and(|(_, access)| access == crate::held::ACCESS))
    }
    /// Refuses what is closed to a held run, before anything else looks at it.
    pub(crate) fn check_held(&self, name: &str, args: &Value) -> Result<()> {
        if self.held()? { crate::held::check(name, args) } else { Ok(()) }
    }
    pub(crate) fn note_eval_playhead(&mut self, time: f64) {
        if let Some(active) = &mut self.active {
            active.time = time;
        }
    }

    pub fn set_agent_run(&mut self, token: &str) {
        self.agent_token = Some(token.to_owned());
    }
    /// The client's own name and version, as `initialize` gave them.
    pub fn set_client(&mut self, name: &str, version: &str) {
        self.client = Some((name.to_owned(), version.to_owned()));
    }
    /// The name this session's comments are signed with: the provider of a run
    /// Powermove launched, else what the client calls itself.
    fn comment_name(&self) -> String {
        if self.agent_token.as_deref().and_then(pm_agents::launch::grants::provider).is_some() {
            return agent_name(self.agent_token.as_deref()).to_owned();
        }
        let name = self.client.as_ref().map_or("", |(name, _)| name.trim());
        match name.to_ascii_lowercase() {
            n if n.contains("claude") => "Claude".into(),
            n if n.contains("codex") => "Codex".into(),
            n if n.is_empty() => "Agent".into(),
            _ => name.chars().take(40).collect(),
        }
    }
    /// Who watches through this session (`pm.watch`): a run Powermove
    /// launched by its provider and model, else the client by its name. GPT
    /// through Codex reads single frames; Claude, Aero and clients Powermove
    /// doesn't know read contact sheets. Only a model that hears gets sound;
    /// one that doesn't, or may not, gets what was said.
    pub(crate) fn viewer(&self) -> crate::watch::Viewer {
        use crate::watch::{Layout, Viewer};
        use pm_agents::{Provider, hearing::CODEX_PASSES, launch::grants};
        let viewer = |layout, hears: std::result::Result<String, String>| Viewer {
            reads: hears.as_ref().map_or(true, |how| how == CODEX_PASSES),
            layout,
            hears,
            sound_left: crate::watch::CONVERSATION_SOUND_SECONDS_MAX,
        };
        let token = self.agent_token.as_deref();
        if let Some(provider) = token.and_then(grants::provider) {
            return viewer(
                if provider == Provider::Chatgpt { Layout::Frames } else { Layout::Sheets },
                token.and_then(grants::hearing).unwrap_or_else(|| Err("this run's model is unknown".into())),
            );
        }
        let (name, version) = self.client.clone().unwrap_or_default();
        let name = name.to_ascii_lowercase();
        if name.contains("codex") {
            let mut parts = version.split('.').map(|p| p.trim().parse::<u32>().unwrap_or(0));
            let passes = (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (0, 169);
            return viewer(
                Layout::Frames,
                if passes {
                    Ok(CODEX_PASSES.into())
                } else {
                    Err(format!("Codex {version} passes no sound on (0.169 and later do)"))
                },
            );
        }
        viewer(
            Layout::Sheets,
            Err(if name.contains("claude") {
                "Claude models take text and images, not sound".into()
            } else {
                "this client isn't known to take sound".into()
            }),
        )
    }
    pub fn call(&mut self, name: &str, args: Value) -> Value {
        if std::env::var_os("PM_MCP_TIMING").as_deref() != Some(std::ffi::OsStr::new("1")) {
            return self.call_tool(name, args);
        }
        let started = std::time::Instant::now();
        let result = self.call_tool(name, args);
        let elapsed = started.elapsed();
        let bytes = serde_json::to_vec(&result).map_or(0, |buf| buf.len());
        let tool = if catalog::spec(name).is_some() {
            name
        } else {
            "unknown"
        };
        eprintln!(
            "pm_mcp tool={tool} elapsed_us={} result_bytes={bytes}",
            elapsed.as_micros()
        );
        result
    }
    /// Reads where the person was as they sent their last message, before a
    /// call and never inside a script: its own time stays where it put it.
    pub(crate) fn follow_the_person(&mut self) {
        if let Some(active) = &mut self.active
            && self.agent_token.is_some()
            && let Ok(host) = self.host.lock()
        {
            active.follow(&host, self.agent_token.as_deref());
        }
    }
    fn call_tool(&mut self, name: &str, args: Value) -> Value {
        self.follow_the_person();
        if name == crate::script::TOOL {
            return self.call_script(&args);
        }
        match self.dispatch(name, &args) {
            Ok(v) if name == "render_effect_lab" && v.is_array() => crate::effect_lab::result(v),
            Ok(v)
                if [
                    "render_frames",
                    "probe_media",
                    "sample_media_frames",
                    "media_contact_sheet",
                    "media_waveform",
                    "capture_panel",
                    "computer_use_panel",
                ]
                .contains(&name) =>
            {
                json!({"content":v,"isError":false})
            }
            Ok(v) => success(v),
            // Only new co-edit errors carry structured diagnostics. The
            // generic stdio failure contract remains verbatim message text.
            Err(e) if e.code == "target_removed" => json!({
                "content":[{"type":"text","text":json!({
                    "error":e.code,"status":"dropped","reason":e.message
                }).to_string()}],"isError":true
            }),
            Err(e) => failure(e),
        }
    }
    fn run_revoked(&self) -> bool {
        self.agent_token.as_deref().is_some_and(|token| {
            self.host.lock().map_or(true, |host| {
                host.agent_grants
                    .as_ref()
                    .is_some_and(|grants| grants(token).is_none())
            })
        })
    }
    /// See [`crate::transport::ToolConnection::lost_flag`].
    pub fn connection_lost(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.connection_lost.clone()
    }
    /// Project currently pinned to this MCP session (or Aero run), if any.
    pub fn active_project(&self) -> Option<&str> {
        self.active
            .as_ref()
            .and_then(|active| active.project.as_deref())
            .or(self.aero_project.as_deref())
    }
    fn script_halted(&self) -> bool {
        self.script_halt
            .as_ref()
            .is_some_and(|h| h.load(Ordering::Acquire))
    }
    /// Whether the person paused this session's project from the toolbar.
    pub fn is_paused(&self) -> bool {
        let Some(project) = self.active.as_ref().and_then(|s| s.project.as_deref()) else {
            return false;
        };
        let Ok(host) = self.host.lock() else {
            return false;
        };
        host.coedit_host()
            .is_some_and(|gate| gate.is_paused(project))
    }
    /// Called before the app acquires its session-transition fence.
    pub fn wait_for_pause(&self) -> Result<()> {
        if self.agent_token.is_none() {
            if self.script_late() {
                return Err(Error::invalid(
                    "The script ran past its time limit and was stopped.",
                ));
            }
            if self.script_halted() {
                return Err(Error::invalid("The run stopped, so the script was stopped."));
            }
            return Ok(());
        }
        if let Some(project) = self.active.as_ref().and_then(|s| s.project.as_deref()) {
            let gate = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("MCP host stopped"))?
                .coedit_host();
            if let Some(gate) = gate {
                if !gate.wait_if_paused(project, || {
                    !self.run_revoked() && !self.script_late() && !self.script_halted()
                }) {
                    if self.script_late() {
                        return Err(Error::invalid(
                            "The script ran past its time limit and was stopped.",
                        ));
                    }
                    return Err(Error {
                        code: "agent_paused".into(),
                        message:
                            "The run is paused or stopped. Resume it before the next tool call."
                                .into(),
                        backing: None,
                    });
                }
            }
        }
        if self.script_late() {
            return Err(Error::invalid(
                "The script ran past its time limit and was stopped.",
            ));
        }
        if self.script_halted() || self.run_revoked() {
            return Err(Error::invalid("The run stopped, so the script was stopped."));
        }
        Ok(())
    }

    fn check_agent_grant(&self) -> Result<()> {
        if let Some(token) = self.agent_token.as_deref() {
            let host = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?;
            if agent(Some(token), &host).is_none() {
                return Err(Error::invalid("This agent run is no longer active."));
            }
        }
        Ok(())
    }
    /// An app run works in one composition wherever the person goes. One it
    /// opens itself is where it works from then on.
    fn follow_own_open(&mut self, args: &Value) -> Result<()> {
        let opens = args["commands"]
            .as_array()
            .is_some_and(|all| all.iter().any(|c| c["type"] == "open_composition"));
        let Some(active) = self.active.as_mut().filter(|_| opens && self.agent_token.is_some())
        else {
            return Ok(());
        };
        let Some(project) = active.project.as_deref() else {
            return Ok(());
        };
        let host = Automation::fenced(&self.host, active.document)?;
        let now = views::open_composition(&host, project)?;
        active.default_comp = Some(now.0.clone());
        self.seen_comp = Some(now);
        Ok(())
    }

    /// Says once that the person opened another composition.
    fn composition_change(&self, seen: Option<&(String, String)>, now: &(String, String)) -> Option<Value> {
        let pinned = self.active.as_ref().and_then(|s| s.default_comp.as_deref());
        views::composition_change(seen, now, pinned.filter(|_| self.agent_token.is_some()))
    }

    pub fn dispatch(&mut self, name: &str, args: &Value) -> Result<Value> {
        self.check_agent_grant()?;
        self.check_held(name, args)?;
        if !self.take_hold(name == "finish_session")? {
            return Ok(
                json!({"status":"held","reason":"Your previous write is still waiting; do not retry it."}),
            );
        }
        if let Some(result) = self.defer_if_touched(name, args)? {
            return Ok(result);
        }
        // Layout/chrome commands reached via a legacy MCP tool join the same
        // script checkpoint when invoked inside a script. A standalone tool
        // gets its own checkpoint. Extension file publication has its own history.
        let interface_tool = matches!(name, "set_panel_layout" | "open_panel") || (name == "run_command" &&
            args["command"].as_str().is_some_and(|cmd| {
                ["workspace.", "layout.", "controls.", "theme.", "chrome.", "workspace:", "panel:toggle:"].iter().any(|p|cmd.starts_with(p))
                    || matches!(cmd, "shortcuts" | "toggleSidebar" | "toggleInspector")
            }));
        let before = if interface_tool {
            if self.script_deadline.is_some() {
                if self.script_ui.is_none() { self.script_ui = Some(self.capture_ui_snapshot()); }
                None
            } else { Some(self.capture_ui_snapshot()) }
        } else { None };
        let whole_window = name == "capture_panel"
            && verifies_window(args["panelId"].as_str().unwrap_or_default());
        let mut ran = self.dispatch_inner(name, args);
        // The person edited between an agent's edit being planned and landing:
        // none of it applied, so it is planned again on what is there now.
        for _ in 0..3 {
            if self.agent_token.is_none()
                || !EDITS.contains(&name)
                || !ran.as_ref().is_err_and(|e| e.message.contains(CHANGED))
            {
                break;
            }
            if let Some(held) = self.defer_if_touched(name, args)? {
                return Ok(held);
            }
            ran = self.dispatch_inner(name, args);
        }
        if ran.is_ok() && name == "apply_commands" {
            self.follow_own_open(args)?;
        }
        if let Err(e) = &mut ran
            && let Some((_, layer)) = e.message.split_once("Layer not found or ambiguous: ")
            && let Some(active) = &self.active
            && let Some(project) = &active.project
            && let Ok(host) = Automation::fenced(&self.host, active.document)
            && let Ok(view) = host.original_view(project)
            && let Some(hint) = view.snapshot.root().and_then(|r| views::layer_elsewhere(r, layer))
        {
            e.message = format!("{}. {hint}", e.message);
        }
        let mut result = match ran {
            Err(e) if whole_window && e.is_no_window() => {
                // There is no picture this run may take, so none is owed.
                self.note_ui_capture();
                return Err(e);
            }
            result => result?,
        };
        if let Some(before) = before { self.record_interface_change(before)?; }
        if whole_window {
            self.note_ui_capture();
        } else if changes_visible_ui(name, args) {
            self.note_ui_change(name);
        }
        attach_hold_note(name, &mut result, &mut self.hold_note);
        Ok(result)
    }
    fn try_staged_script_call(&mut self, name: &str, args: &Value) -> Result<Option<Value>> {
        if self.closed
            || self.script_deadline.is_none()
            || self.agent_token.is_some()
            || self.aero_project.is_some()
            || self.pending.is_some()
        {
            return Ok(None);
        }
        let Some(session) = self.active.as_ref() else {
            return Ok(None);
        };
        if session.access == "editor"
            || (session.context == "app" && session.project.is_none())
            || session.panel_actions
            || session.external_actions
            || session.transaction.as_ref().is_some_and(|t| t.interleaved)
        {
            return Ok(None);
        }
        if name == "apply_commands" {
            let comp_arg = if let Some(value) = args.get("compositionId") {
                let comp = value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::invalid("compositionId must be a nonempty string"))?;
                Some(comp.to_owned())
            } else {
                None
            };
            let mode = commands::EditMode::parse(args)?;
            let mut cleaned = commands::prepare_edits(args, mode)?;
            commands::sign_comments(&mut cleaned, &self.comment_name());
            let needs_definitions = cleaned.iter().filter_map(|c| c.as_ref().ok()).any(|c| {
                matches!(c["type"].as_str(), Some("add_effect" | "set_transition"))
            });
            // A composition opened from its own handle changes the project, not
            // the composition staged here.
            if comp_arg.is_some()
                && cleaned.iter().flatten().any(|c| c["type"] == "open_composition")
            {
                self.flush_script_staging(None)?;
                return Ok(None);
            }
            let mut staging = self.script_frames.lock().unwrap().staging.take();
            if staging.is_none() && !self.script_frames.lock().unwrap().script_committed {
                return Ok(None);
            }
            if let Some(st) = staging.as_ref()
                && st.composition != comp_arg
            {
                self.script_frames.lock().unwrap().staging = staging.take();
                self.flush_script_staging(None)?;
            }
            if staging.is_none() {
                let session = self.active.as_ref().unwrap();
                let Some(id) = session.project.clone() else {
                    return Ok(None);
                };
                let mut host = Automation::fenced(&self.host, session.document)?;
                if host.coedit_host().is_some()
                    || (needs_definitions && host.engine.is_some())
                {
                    return Ok(None);
                }
                host.composition = comp_arg.clone();
                let view = host.view(&id)?;
                if Some(view.document) != session.document {
                    return Ok(None);
                }
                let expected = session
                    .transaction
                    .as_ref()
                    .map_or(session.baseline, |t| t.revision);
                if expected != view.revision {
                    return Ok(None);
                }
                let runtime_state = host.state().for_project(&id);
                let mut store = pm_kernel::DocumentStore::scratch(&view.snapshot);
                store.set_runtime_state(runtime_state.clone(), None);
                let gesture = store.begin_gesture("ScriptStaging", Origin::Mcp).ok();
                staging = Some(ScriptStaging {
                    project: id,
                    composition: comp_arg,
                    base_revision: view.revision,
                    virtual_revision: view.revision,
                    base_snapshot: view.snapshot,
                    store,
                    gesture,
                    runtime_state,
                    commands: Vec::new(),
                    selection: session.focus.clone(),
                    initial_selection: view.selection.layers().to_vec(),
                    known_layers: std::collections::HashSet::new(),
                    label: String::new(),
                });
            } else if needs_definitions {
                let has_engine = self
                    .host
                    .lock()
                    .ok()
                    .is_some_and(|h| h.engine.is_some());
                if has_engine {
                    self.script_frames.lock().unwrap().staging = staging;
                    self.flush_script_staging(None)?;
                    return Ok(None);
                }
            }
            let session_time = self.active.as_ref().unwrap().time;
            let mut staging = staging.unwrap();
            let prev_snapshot = staging.store.snapshot();
            let prev_selection = staging.selection.clone();
            let edits = match commands::plan_edits_on_store(
                &mut staging.store,
                staging.gesture,
                &staging.selection,
                cleaned.into_iter(),
                session_time,
                Some(&staging.runtime_state),
                Some(mode),
            ) {
                Ok(edits) => edits,
                Err(err) => {
                    if staging.store.revision() != prev_snapshot.revision {
                        staging.store = pm_kernel::DocumentStore::scratch(&prev_snapshot);
                        staging
                            .store
                            .set_runtime_state(staging.runtime_state.clone(), None);
                        staging.gesture = None;
                    }
                    staging.selection = prev_selection;
                    self.script_frames.lock().unwrap().staging = Some(staging);
                    return Err(err);
                }
            };
            if edits.batch.commands.is_empty() {
                let rev = staging.virtual_revision;
                self.script_frames.lock().unwrap().staging = Some(staging);
                return Ok(Some(json!({
                    "results": edits.batch.results,
                    "newIds": [],
                    "changedLayerIds": [],
                    "revision": rev
                })));
            }
            staging.commands.extend(edits.batch.commands);
            staging.selection = edits.batch.selection;
            staging.virtual_revision += 1;
            let label = args["label"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Agent composition edit")
                .trim()
                .chars()
                .take(80)
                .collect::<String>();
            staging.label = label.clone();
            let session = self.active.as_mut().unwrap();
            session.focus = staging.selection.clone();
            for id in &edits.new_ids {
                staging.known_layers.insert(id.clone());
                session.known_layers.insert(id.clone());
            }
            if !mode.verbose {
                for (_, id) in &edits.activity {
                    if let Some(id) = id {
                        staging.known_layers.insert(id.clone());
                        session.known_layers.insert(id.clone());
                    }
                }
            } else {
                for r in &edits.batch.results {
                    if r["ok"] != false
                        && let Some(id) = r["data"]["id"].as_str()
                    {
                        staging.known_layers.insert(id.to_owned());
                        session.known_layers.insert(id.to_owned());
                    }
                }
            }
            let rev = staging.virtual_revision;
            self.script_frames.lock().unwrap().staging = Some(staging);
            let mut result = json!({
                "results": edits.batch.results,
                "newIds": edits.new_ids,
                "changedLayerIds": edits.changed_layer_ids,
                "revision": rev
            });
            if mode.verbose {
                result["applied"] = json!(edits.batch.descriptions);
                result["clip"] = Value::Null;
                result["message"] = json!(label);
            }
            return Ok(Some(result));
        }
        if ["get_project_state", "get_timeline", "list_media"].contains(&name) {
            let staging = self.script_frames.lock().unwrap().staging.take();
            let Some(staging) = staging else {
                return Ok(None);
            };
            let comp_arg = args.get("compositionId").and_then(Value::as_str);
            if comp_arg != staging.composition.as_deref()
                || (name == "get_project_state" && staging.composition.is_some())
            {
                self.script_frames.lock().unwrap().staging = Some(staging);
                self.flush_script_staging(None)?;
                return Ok(None);
            }
            let res = (|| -> Result<Value> {
                catalog::validate(name, args)?;
                let snap = staging.store.snapshot();
                let session = self.active.as_mut().unwrap();
                if name == "get_project_state" {
                    let root = snap
                        .root()
                        .ok_or_else(|| Error::invalid("Missing document"))?;
                    let compositions = views::compositions_summary(root);
                    let has_assets = matches!(
                        root.get("assets").map(pm_model::Node::kind),
                        Some(pm_model::NodeKind::Object(a)) if !a.is_empty()
                    );
                    let media_reg = if has_assets {
                        self.host
                            .lock()
                            .ok()
                            .and_then(|h| h.media_registry.clone())
                    } else {
                        None
                    };
                    let mut result = views::project_state_from_snapshot(
                        &snap,
                        compositions,
                        media_reg.as_deref(),
                        &staging.project,
                        args,
                        json!({"layers": staging.selection, "keys": [], "chan": null}),
                        session.time,
                        staging.virtual_revision,
                    )?;
                    if args.get("compositionId").is_none()
                        && let Ok(now) =
                            views::open_composition_from_snapshot(&snap, &staging.project)
                    {
                        if let Some(changed) =
                            views::composition_change(self.seen_comp.as_ref(), &now, None)
                        {
                            result["compositionChanged"] = changed;
                        }
                        self.seen_comp = Some(now);
                    }
                    session.known_layers.extend(
                        result["layers"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|layer| layer["id"].as_str().map(str::to_owned)),
                    );
                    Ok(result)
                } else if name == "get_timeline" {
                    views::timeline_from_snapshot(
                        &snap,
                        staging.virtual_revision,
                        json!(staging.selection),
                        session.time,
                        args,
                    )
                } else {
                    let doc = crate::automation::document_json(&snap)?;
                    let media_reg = self
                        .host
                        .lock()
                        .ok()
                        .and_then(|h| h.media_registry.clone());
                    Ok(crate::media::list(
                        &doc,
                        &staging.project,
                        args,
                        media_reg.as_deref(),
                    ))
                }
            })();
            self.script_frames.lock().unwrap().staging = Some(staging);
            return res.map(Some);
        }
        Ok(None)
    }

    pub(crate) fn flush_script_staging(&mut self, label_override: Option<&str>) -> Result<bool> {
        let Some(mut staging) = self.script_frames.lock().unwrap().staging.take() else {
            return Ok(false);
        };
        if staging.commands.is_empty() {
            return Ok(false);
        }
        if let Some(gid) = staging.gesture.take()
            && staging.store.commit_gesture(gid) == Ok(None)
        {
            let session = self
                .active
                .as_mut()
                .ok_or_else(|| Error::invalid("No MCP session is active."))?;
            let mut host = Automation::fenced(&self.host, session.document)?;
            host.composition = staging.composition;
            if staging.selection != staging.initial_selection {
                host.select_layers(&staging.project, &staging.selection, false, self.writer)?;
            }
            session.focus = staging.selection;
            session.known_layers.extend(staging.known_layers);
            return Ok(false);
        }
        let session = self
            .active
            .as_mut()
            .ok_or_else(|| Error::invalid("No MCP session is active."))?;
        let mut host = Automation::fenced(&self.host, session.document)?;
        host.composition = staging.composition;
        let id = staging.project;
        let revision = host.revision(&id)?;
        if staging.base_revision != revision {
            return Err(Error::conflict(format!(
                "The project changed during the agent run (expected revision {}, found {revision}). No commands were applied. Read get_project_state, adjust the commands to the current state, and retry.",
                staging.base_revision
            )));
        }
        let label = label_override
            .map(str::to_owned)
            .unwrap_or(staging.label);
        if session.transaction.is_none() {
            session.transaction = Some(Transaction {
                snapshot: host.original_view(&id)?.snapshot,
                mark: host.history_mark(&id, self.writer)?,
                revision,
                changed: false,
                interleaved: false,
                label: label.clone(),
            });
        }
        let ack = if host.composition.is_none() {
            let ops = pm_model::ops::diff_node_ops(
                staging.base_snapshot.root(),
                staging.store.snapshot().root(),
            );
            host.apply_body(
                &id,
                pm_kernel::WriteBody::Ops(ops),
                &label,
                revision,
                self.writer,
                false,
            )?
        } else {
            host.apply_commands_guarded(
                &id,
                staging.commands,
                &label,
                Origin::Mcp,
                revision,
                self.writer,
                false,
            )?
        };
        if staging.selection != staging.initial_selection {
            host.select_layers(&id, &staging.selection, false, self.writer)?;
        }
        session.focus = staging.selection;
        session.known_layers.extend(staging.known_layers);
        let tx = session.transaction.as_mut().unwrap();
        tx.revision = ack.revision;
        tx.label = label;
        let changed = ack.revision != revision;
        tx.changed |= changed;
        tx.interleaved |= ack.folded.is_some();
        session.baseline = ack.revision;
        if let Some(owner) = &session.owner {
            let interleaved = session.transaction.as_ref().is_some_and(|tx| tx.interleaved);
            host.completion_edit(owner, revision, ack.revision, interleaved);
        }
        if label_override.is_none() {
            self.script_frames.lock().unwrap().flushed_to_kernel = true;
        }
        Ok(changed)
    }

    fn dispatch_inner(&mut self, name: &str, args: &Value) -> Result<Value> {
        if let Some(result) = self.try_staged_script_call(name, args)? {
            return Ok(result);
        }
        if self.script_frames.lock().unwrap().staging.is_some() {
            self.flush_script_staging(None)?;
        }
        if self.closed {
            return Err(Error::invalid("This MCP connection is closed."));
        }
        self.retire_replaced_document()?;
        if name == "start_session" {
            return self.start(args);
        }
        if name == "finish_session" {
            crate::validation::session(name, args)?;
            if self.active.is_none() {
                return Err(Error::invalid("No MCP session is active."));
            }
            return self.finish(args["commit"] == true);
        }
        // A session that began by itself is not in the way of another project.
        if self.implicit && ["create_project", "open_project"].contains(&name) {
            self.finish(true)?;
        }
        let shared = self.host.clone();
        let mut host = Automation::fenced(
            &shared,
            self.active.as_ref().and_then(|session| session.document),
        )?;
        if ["list_projects", "create_project", "open_project"].contains(&name) {
            // An app session changes projects, then works in the new one.
            if name != "list_projects" && self.active.as_ref().is_some_and(|s| s.context != "app") {
                return Err(Error::invalid(
                    "Finish the current session before changing projects.",
                ));
            }
            catalog::validate(name, args)?;
            if name != "list_projects"
                && let Some(active) = self.active.as_mut()
            {
                library_boundary(active, &mut host)?;
            }
            let result = match name {
                "list_projects" => host.list_projects(),
                "create_project" => host.create_project(args),
                _ => host
                    .open_project_choice(args["projectId"].as_str().unwrap(), args.get("recovery")),
            }?;
            let opened = match name {
                "create_project" => result["projectId"].as_str(),
                "open_project" if result["recoveryRequired"] != true => args["projectId"].as_str(),
                _ => None,
            };
            if let Some(id) = opened {
                match self.active.as_mut() {
                    Some(active) => attach(
                        active,
                        &mut host,
                        id,
                        self.writer,
                        self.agent_token.is_some(),
                    )?,
                    None => self.opened = Some(id.to_owned()),
                }
            }
            return Ok(result);
        }
        if self.active.is_none() && self.starts_itself() {
            drop(host);
            self.auto_start_agent_session()?;
            host = Automation::fenced(
                &shared,
                self.active.as_ref().and_then(|session| session.document),
            )?;
        }
        let session = self
            .active
            .as_mut()
            .ok_or_else(|| Error::invalid("Call start_session before using Powermove tools."))?;
        // External-session gates run before the bridge and body parsers in the tag.
        if name == "publish_extensions" && session.access == "editor" && !session.internal {
            return Err(Error::invalid(
                "This connection can only inspect the project.",
            ));
        }
        if name == "publish_extensions" {
            crate::validation::extensions(args)?;
            let extensions = host
                .extensions
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            drop(host);
            let agent = agent_name(self.agent_token.as_deref());
            let published = publish(session, extensions.as_ref(), args, &self.host, agent)?;
            if self.script_deadline.is_some() && published["changeSetId"].is_string() {
                let ids = published["extensions"].as_array().into_iter().flatten()
                    .filter_map(|change| Some((change["id"].as_str()?, change["action"] == "removed")));
                for (id, removed) in ids {
                    self.script_published.retain(|old| old != id);
                    if !removed { self.script_published.push(id.to_owned()); }
                }
            }
            return Ok(published);
        }
        if matches!(name, "import_media_to_timeline" | "update_svg_from_file")
            && (session.access == "editor" || session.project.is_none())
        {
            return Err(Error::invalid(
                "This tool requires project access and an attached project.",
            ));
        }
        if catalog::spec(name).is_none() {
            return Err(Error::invalid(format!("Unknown Powermove tool: {name}")));
        }
        if session.access == "editor" && !session.editor_permits(name) {
            return Err(Error::invalid(if session.internal {
                "This run has Composition-only access. Switch Approvals to Supervised, Auto, or Full access to use this tool."
            } else {
                "This connection can only inspect the project."
            }));
        }
        // A file by path is outside the project: Composition-only access
        // and an inspecting connection read the project's media, no files.
        if session.access == "editor"
            && matches!(name, "probe_media" | "sample_media_frames" | "media_contact_sheet" | "media_waveform" | "transcribe_media")
            && [&args["path"], &args["align"]["path"]].iter().any(|p| p.as_str().is_some_and(|p| !p.trim().is_empty()))
        {
            return Err(Error::invalid(if session.internal {
                "This run has Composition-only access, which reads no files: read the project's media or its clips. Switch Approvals to Supervised, Auto, or Full access to read a file by path."
            } else {
                "This connection reads the project's media, not files by path."
            }));
        }
        if session.context == "app" && session.project.is_none() && !catalog::permits("app", name) {
            return Err(Error::invalid(
                "This agent has no project attached. Open a project to use composition tools.",
            ));
        }
        let cancel_export = name == "task_cancel"
            && args["taskId"].as_str().is_some_and(|id| id.starts_with("export"));
        if name == "export_status" || cancel_export {
            catalog::validate(name, args)?;
            let id = session.project.as_deref()
                .ok_or_else(|| Error::invalid("This tool requires an attached project."))?;
            assert_project(session, &host, id)?;
            let job = args[if cancel_export { "taskId" } else { "jobId" }].as_str().unwrap();
            let pending = host.export_jobs.find(id, session.document.unwrap(), job, false)?;
            drop(host);
            return if cancel_export { pending.cancel() } else { pending.status() };
        }
        if name == "manage_project" {
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            return self.manage(&mut host, args);
        }
        if name == "inspect_creative_workspace" {
            return host.creative.workspace(args);
        }
        if name == "inspect_creative_extension" {
            return host.creative.extension(args);
        }
        if name == "get_panel_layout" {
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let project = session.project.clone();
            let saved = host.panel_layout(project.as_deref())?;
            let Some(surfaces) = host.surfaces.clone() else {
                return Ok(saved);
            };
            drop(host);
            let live = surfaces.call(name, project.as_deref(), args)?;
            return Ok(live_layout(saved, &live));
        }
        if name == "render_effect_lab" {
            use crate::effect_lab::{Backdrop, Context, Project, Request};
            let permits = |access: &str| matches!(access, "editor" | "project");
            let has_grant = self.agent_token.is_none()
                || agent(self.agent_token.as_deref(), &host)
                    .is_some_and(|(_, access)| permits(&access));
            if !permits(&session.access) || !has_grant {
                return Err(Error::invalid("The effect lab requires Editor access."));
            }
            let request = Request::parse(args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let project = session.project.clone().or_else(|| host.active_project());
            let project = project
                .map(|id| {
                    let view = host.original_view(&id)?;
                    Ok::<_, Error>(Project {
                        id,
                        document: view.document,
                        revision: view.revision,
                    })
                })
                .transpose()?;
            if matches!(request.backdrop, Backdrop::Composition { .. }) && project.is_none() {
                return Err(Error::invalid(
                    "Open the project that contains the backdrop composition.",
                ));
            }
            let engine = host
                .engine
                .clone()
                .ok_or_else(|| Error::unavailable("native effect lab renderer"))?;
            let context = Context {
                project,
                workspace: session.workspace.clone(),
                agent_workspace: self
                    .agent_token
                    .as_deref()
                    .zip(host.agent_workspace.as_ref())
                    .and_then(|(token, workspace)| workspace(token)),
                stage: session.stage.clone(),
            };
            let grants = host.agent_grants.clone();
            let token = self.agent_token.clone();
            drop(host);
            let stop = || {
                token
                    .as_deref()
                    .zip(grants.as_ref())
                    .is_some_and(|(token, grants)| {
                        grants(token).is_none_or(|(_, access)| !permits(&access))
                    })
            };
            return engine.render_effect_lab(&request, &context, &stop)?.content();
        }
        if name == "validate_effect" {
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            return crate::effect::validate(&args["definition"]);
        }
        if name == "fork_builtin_extension" || name == "stage_fork_rebase" {
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let extensions = host
                .extensions
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            let stage = session
                .stage
                .clone()
                .ok_or_else(|| Error::invalid("Extension staging requires project access"))?;
            drop(host);
            let id = args["id"].as_str().unwrap_or_default();
            return if name == "stage_fork_rebase" {
                crate::extensions::rebase(extensions.as_ref(), id, &stage)
            } else {
                crate::extensions::fork(extensions.as_ref(), id, args["forkId"].as_str(), &stage.staging)
            };
        }
        if name == "run_command" {
            pm_shell::control_plane::check_interface_commands(args).map_err(Error::invalid)?;
        }
        // pm.ui.bind writes the whole stored map via the shortcuts command.
        // It may edit bindings, never switch the user's base shortcut scheme.
        if name == "run_command" && args["command"] == "shortcuts" {
            let action = &args["args"][0];
            let current = host.state().settings.get("keymap").map(json_value)
                .and_then(|v| v["preset"].as_str().map(str::to_owned))
                .unwrap_or_else(|| pm_shell::keymap::Keymap::default().preset);
            if action["op"] != "set" || action["value"]["preset"] != current {
                return Err(Error::invalid("Edit individual shortcuts with pm.ui.bind."));
            }
        }
        // Every session is an agent's (in-app runs and external MCP clients
        // alike): the user's view, playhead and playback stay theirs. With
        // no window, the capability refusal below still comes first.
        if name == "run_command"
            && !self.presenting
            && (self.agent_token.is_some() || host.surfaces.is_some())
        {
            catalog::validate(name, args)?;
            let command = args["command"].as_str().unwrap_or_default();
            if command == "transport.seek" {
                let time = args["args"][0]
                    .as_f64()
                    .filter(|t| t.is_finite() && *t >= 0.)
                    .ok_or_else(|| Error::invalid("Give a finite private evaluation time."))?;
                let active = self.active.as_mut().unwrap();
                active.time = time;
                active.own_time = true;
                return Ok(json!({"ran":true,"scope":"agent","time":time}));
            }
            if on_the_persons_view(command) {
                return Ok(json!({"ran":false,"scope":"agent",
                    "reason":"The user's view and transport stay where they left them. Use render_frames for private inspection; when the person explicitly asks to be shown something, pm.ui.present does it in their view."}));
            }
        }
        if name == "run_command"
            && self.agent_token.is_some()
            && !self.presenting
            && !AGENT_UI_COMMANDS.contains(&args["command"].as_str().unwrap_or_default())
        {
            return Err(Error::invalid(
                "Use apply_commands or edit_video for edits in the agent's private focus. UI menu commands belong to the user during co-editing.",
            ));
        }
        if PANEL_TOOLS.contains(&name) {
            // A host without a window (headless) still lists the commands a
            // script can run, saying the menu and key commands need one.
            if name == "list_commands" && host.surfaces.is_none() {
                catalog::validate(name, args)?;
                return Ok(script::headless_commands(
                    args["query"].as_str().unwrap_or_default(),
                ));
            }
            // As with the Store reads, a host without the capability says so
            // before arguments are parsed.
            if host.surfaces.is_none() {
                return Err(Error::unavailable(catalog::backing(name)));
            }
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            if ["interact_panel", "computer_use_panel"].contains(&name) {
                match args["panelId"].as_str() {
                    Some("agent" | "library") => {
                        return Err(Error::invalid(
                            "The agent cannot operate its own conversation or permission controls.",
                        ));
                    }
                    // Its pages say yes for the person: to people, plans and Macs.
                    Some(panel) if pm_builtins::is_protected_surface(panel) => {
                        return Err(Error::invalid(
                            "Only the person uses Settings. pm.sharing.ask opens what is theirs to answer.",
                        ));
                    }
                    _ => {}
                }
            }
            let surfaces = host
                .surfaces
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            let project = session.project.clone();
            let acting = ["interact_panel", "computer_use_panel", "run_command"].contains(&name);
            if name == "run_command" && project.is_none() {
                return Err(Error::invalid(
                    "This tool requires project access and an attached project.",
                ));
            }
            if acting && let Some(id) = project.as_deref() {
                let revision = host.revision(id)?;
                if session.transaction.is_none() {
                    session.transaction = Some(Transaction {
                        snapshot: host.view(id)?.snapshot,
                        mark: host.history_mark(id, self.writer)?,
                        revision,
                        changed: false,
                        interleaved: false,
                        label: "Use panel".into(),
                    });
                }
                if session
                    .transaction
                    .as_ref()
                    .is_some_and(|tx| tx.revision != revision)
                {
                    return Err(Error::invalid(
                        "The project changed. Read get_project_state before using another panel control.",
                    ));
                }
                session.panel_actions = true;
            }
            let base = match name {
                "get_workspace_state" => Some(host.workspace_state(project.as_deref())?),
                "set_panel_layout" => Some(host.panel_layout(project.as_deref())?),
                _ => None,
            };
            let owner = agent(self.agent_token.as_deref(), &host).map(|(run, _)| run);
            // A capture is also written to the run's artifacts as a file.
            let captures = (name == "capture_panel")
                .then(|| {
                    session.workspace.as_ref().map(|root| root.join("artifacts")).or_else(|| {
                        let token = self.agent_token.as_deref()?;
                        host.agent_workspace.as_ref()?(token)
                    })
                })
                .flatten()
                .map(|dir| dir.join("captures"));
            drop(host);
            let mut surface_args = args.clone();
            if ["panel_begin", "panel_build"].contains(&name) {
                surface_args["_panel_owner"] = json!(owner);
                surface_args["_panel_session"] =
                    json!(self.panel_lease.as_ref().map(|lease| lease.id()));
            }
            let live = surfaces.call(name, project.as_deref(), &surface_args);
            if acting && let Some(id) = project.as_deref() {
                // Panel handlers may edit asynchronously; later reads see it.
                let host = shared
                    .lock()
                    .map_err(|_| Error::unavailable("headless host stopped"))?;
                let revision = host.revision(id)?;
                if let Some(tx) = session.transaction.as_mut() {
                    tx.changed |= tx.snapshot.revision != revision;
                    tx.revision = revision;
                }
            }
            let mut live = live?;
            if let Some(dir) = captures {
                keep_capture(&dir, args["panelId"].as_str().unwrap_or("panel"), &mut live);
            } else if matches!(name, "capture_panel" | "computer_use_panel") {
                live = self.persist_panel_capture(args["panelId"].as_str(), live);
            }
            return Ok(match (name, base) {
                ("get_workspace_state", Some(mut state)) => {
                    let layout = live_layout(state["layout"].take(), &live["layout"]);
                    for (key, value) in live.as_object().into_iter().flatten() {
                        if key == "project" {
                            for (field, v) in value.as_object().into_iter().flatten() {
                                state["project"][field] = v.clone();
                            }
                        } else {
                            state[key] = value.clone();
                        }
                    }
                    state["layout"] = layout;
                    state
                }
                ("set_panel_layout", Some(saved)) => {
                    let mut result = live;
                    result["layout"] = live_layout(saved, &result["layout"]);
                    result
                }
                _ => live,
            });
        }
        if name == "publish_visual_reply" {
            // The reply joins the calling run's thread in the app.
            let surfaces = host
                .surfaces
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            catalog::validate(name, args)?;
            let run = agent(self.agent_token.as_deref(), &host)
                .map(|(run, _)| run)
                .ok_or_else(|| {
                    Error::invalid("The visualization’s agent run is no longer active.")
                })?;
            let project = session.project.clone();
            drop(host);
            let mut call = args.clone();
            call["agentRunId"] = json!(run);
            return surfaces.call(name, project.as_deref(), &call);
        }
        if ORCHESTRATION_TOOLS.contains(&name) {
            // Tasks and watches belong to the window's Agent panel runs.
            let surfaces = host
                .surfaces
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let run = agent(self.agent_token.as_deref(), &host)
                .map(|(run, _)| run)
                .ok_or_else(|| {
                    Error::invalid(
                        "Subagents and thread watches belong to a Powermove agent run. Ask in Powermove's Agent panel, or use thread_launch and thread_read.",
                    )
                })?;
            let project = session.project.clone();
            drop(host);
            let mut call = args.clone();
            call["agentRunId"] = json!(run);
            return surfaces.call(name, project.as_deref(), &call);
        }
        if ["thread_launch", "thread_send", "thread_cancel"].contains(&name) {
            // The window's Agent panel owns provider runs; only the app has one.
            let surfaces = host
                .surfaces
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let project = session.project.clone();
            let caller = agent(self.agent_token.as_deref(), &host);
            drop(host);
            let mut call = args.clone();
            call["callerAccess"] = json!(session.access);
            call["callerRunId"] = json!(session.run);
            if let Some((run, _)) = caller {
                call["agentRunId"] = json!(run);
            }
            return surfaces.call(name, project.as_deref(), &call);
        }
        if ["thread_list", "thread_read"].contains(&name) {
            catalog::validate(name, args)?;
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let threads = host
                .threads
                .clone()
                .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
            let surfaces = host.surfaces.clone();
            let caller = agent(self.agent_token.as_deref(), &host);
            drop(host);
            let project = session.project.clone();
            let mut read = threads.read(name, project.as_deref(), args)?;
            // Reading a finished run acknowledges this run's watch on it.
            if name == "thread_read"
                && let (Some(surfaces), Some((run, _))) = (&surfaces, caller)
            {
                let mut call = args.clone();
                call["agentRunId"] = json!(run);
                let _ = surfaces.call("thread_acknowledge", project.as_deref(), &call);
            }
            // A live run's trace and open questions come from the window's panel.
            if name == "thread_read"
                && let Some(surfaces) = surfaces
                && let Ok(live) = surfaces.call("thread_live", project.as_deref(), args)
                && live.is_object()
            {
                read["activity"] = live["activity"].clone();
                read["questions"] = live["questions"].clone();
                if live["busy"] == true {
                    read["thread"]["busy"] = json!(true);
                    read["thread"]["status"] = json!("running");
                    read["thread"]["runId"] = live["runId"].clone();
                }
            }
            return Ok(read);
        }
        if ["store_search", "store_extension", "store_source"].contains(&name) {
            if let Some(id) = &session.project {
                assert_project(session, &host, id)?;
            }
            let store = host.store_reads.as_deref().ok_or_else(|| Error::unavailable(
                "native Store same-origin bounded HTTP transport (search/detail/release/tree/file)"
            ))?;
            catalog::validate(name, args)?;
            return match name {
                "store_search" => crate::store::search(store, args),
                "store_extension" => crate::store::detail(store, args),
                _ => crate::store::source(store, args),
            };
        }
        if crate::sharing::TOOLS.contains(&name) {
            let sharing = host.sharing.clone().ok_or_else(|| crate::sharing::unavailable(name))?;
            catalog::validate(name, args)?;
            let id = session.project.clone().unwrap_or_default();
            // The account's own things need no project.
            if !id.is_empty() {
                assert_project(session, &host, &id)?;
            } else if !crate::sharing::ANYWHERE.contains(&name) {
                return Err(Error::invalid("This tool requires an attached project."));
            }
            let grants = host.agent_grants.clone();
            drop(host);
            let (halt, token) = (self.script_halt.clone(), self.agent_token.clone());
            let stopped = move || {
                halt.as_ref().is_some_and(|halt| halt.load(Ordering::Acquire))
                    || token.as_deref().zip(grants.as_ref()).is_some_and(|(token, grants)| grants(token).is_none())
            };
            return sharing.call(&id, name, args, &stopped);
        }
        if !catalog::IMPLEMENTED.contains(&name) {
            return Err(Error::unavailable(catalog::backing(name)));
        }
        if catalog::COMPOSITION_TOOLS.contains(&name) {
            if self.agent_token.is_some() {
                host.composition = session.default_comp.clone();
            }
            if let Some(value) = args.get("compositionId") {
                let comp = value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::invalid("compositionId must be a nonempty string"))?;
                host.composition = Some(comp.to_owned());
            }
        }
        let mut current_view: Option<crate::automation::ProjectView> = None;
        if let Some(id) = session.project.as_deref() {
            let view = host.view(id)?;
            if self.agent_token.is_none() {
                session.focus = view.selection.layers().to_vec();
                if !session.own_time {
                    session.time = host.playhead(id);
                }
            } else if catalog::COMPOSITION_TOOLS.contains(&name) {
                let comp = view.snapshot.open_comp();
                if session.focus_comp != comp {
                    session.comp_focus.insert(
                        session.focus_comp.clone(),
                        std::mem::take(&mut session.focus),
                    );
                    session.focus = session.comp_focus.get(&comp).cloned().unwrap_or_default();
                    session.focus_comp = comp;
                }
            }
            current_view = Some(view);
        }
        if name == "export_video" {
            let id = session
                .project
                .as_deref()
                .ok_or_else(|| Error::invalid("This tool requires an attached project."))?
                .to_owned();
            assert_project(session, &host, &id)?;
            let jobs = host.export_jobs.clone();
            let pending = if let Some(job) = args.get("jobId") {
                let job = job
                    .as_str()
                    .filter(|_| {
                        args.as_object().is_some_and(|o| {
                            o.keys()
                                .all(|k| k == "jobId" || k == "compositionId")
                        })
                    })
                    .ok_or_else(|| {
                        Error::invalid("export_video with a jobId takes no other arguments.")
                    })?;
                jobs.find(&id, session.document.unwrap(), job, true)?
            } else {
                catalog::validate(name, args)?;
                let background = args["background"] == true || args["wait"] == false;
                if args["background"].as_bool().zip(args["wait"].as_bool())
                    .is_some_and(|(background, wait)| background == wait)
                {
                    return Err(Error::invalid("background and wait request opposite export modes."));
                }
                let request = host.video_request(&id, args)?;
                let child = host.export_child.clone();
                let pending = jobs.prepare(request, child, background, || {
                    checkpoint(session, &mut host, &id, self.agent_token.is_some()).map(|_| ())
                })?;
                if background {
                    return Ok(pending.submitted());
                }
                pending
            };
            let grants = host.agent_grants.clone();
            drop(host);
            let outcome = if let Some(deadline) = self.script_deadline {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let slice = left.min(std::time::Duration::from_secs(2));
                let halt = self.script_halt.clone();
                let token = self.agent_token.as_deref();
                pending.wait_for(slice, || {
                    std::time::Instant::now() >= deadline
                        || halt
                            .as_ref()
                            .is_some_and(|h| h.load(Ordering::Acquire))
                        || token
                            .zip(grants.as_ref())
                            .is_some_and(|(t, g)| g(t).is_none())
                })
            } else {
                pending.wait()
            };
            let finished = !matches!(&outcome, Ok((_, false)));
            if finished && !jobs.consume(&pending.id)? {
                return Err(Error::invalid(
                    "Unknown export job. A finished job is reported once; check the export folder.",
                ));
            }
            let observed = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?;
            assert_project(session, &observed, &id)?;
            return outcome.map(|(value, _)| value);
        }
        let prepared_selection = if name == "select_layers" {
            let project = session
                .project
                .as_deref()
                .map(|id| host.read_document(id))
                .transpose()?;
            let ids = args["layerIds"].as_array().filter(|ids| ids.iter().all(|id| {
                id.is_string() && project.as_ref().and_then(|p| p["layers"].as_array()).is_some_and(|layers| layers.iter().any(|layer| layer["id"] == *id))
            })).ok_or_else(|| Error::invalid("Select existing layer IDs from get_project_state. No selection was changed."))?;
            Some(
                ids.iter()
                    .map(|id| id.as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
            )
        } else {
            None
        };
        let command_edits = if name == "apply_commands" {
            let mode = commands::EditMode::parse(args)?;
            let mut edits = commands::prepare_edits(args, mode)?;
            commands::sign_comments(&mut edits, &self.comment_name());
            Some((mode, edits))
        } else {
            if name != "select_layers" {
                catalog::validate(name, args)?;
            }
            None
        };
        let session = self.active.as_mut().unwrap();
        let id = session
            .project
            .as_ref()
            .ok_or_else(|| Error::invalid("This tool requires an attached project."))?
            .clone();
        if current_view
            .as_ref()
            .map(|view| view.document)
            != session.document
        {
            return Err(Error::conflict(
                "The bound project closed or reopened. All work was preserved. Start a new agent run in this project.",
            ));
        }
        // Publication validates in an isolated realm. A windowless project may
        // not have a live realm yet, and reloads register asynchronously. Use
        // the same loader as captures before reading the kernel's providers.
        let needs_definitions = command_edits.as_ref().is_some_and(|(_, commands)| {
            commands.iter().filter_map(|command| command.as_ref().ok()).any(|command| {
                matches!(
                    command["type"].as_str(),
                    Some("add_effect" | "set_transition")
                )
            })
        });
        if needs_definitions && let Some(engine) = host.engine.clone() {
            let view = host.view(&id)?;
            // A fence's end clears its target composition: the edit keeps it.
            let composition = host.composition.clone();
            drop(host);
            engine.prepare_definitions(&id, view.document, view.revision)?;
            host = Automation::fenced(&shared, session.document)?;
            host.composition = composition;
            assert_project(session, &host, &id)?;
        }
        // The person goes on editing while an agent runs in the app. Its media
        // edits start from the project as it is now, as its other edits do
        // (`defer_if_touched`): they read it fresh, and refused here they
        // failed until the agent happened to read something. Deleting keeps
        // the strict check: it could take a layer the agent never saw.
        if self.agent_token.is_some()
            && self.aero_revision.is_none()
            && match name {
                "import_media" | "replace_media" | "import_media_to_timeline"
                | "update_svg_from_file" => true,
                "manage_media" => args["operation"] != "delete",
                _ => false,
            }
        {
            refresh(session, &mut host, &id, self.writer)?;
        }
        if ["get_project_state", "get_timeline", "list_media"].contains(&name) {
            let mut result = if name == "get_project_state" {
                views::project_state_at(
                    &host,
                    &id,
                    args,
                    json!({"layers":session.focus,"keys":[],"chan":null}),
                    session.time,
                )?
            } else if name == "list_media" {
                crate::media::list(
                    &host.read_document(&id)?,
                    &id,
                    args,
                    host.media_registry.as_deref(),
                )
            } else {
                views::timeline(&host, &id, args)?
            };
            if name == "get_project_state" {
                // To an app run the open composition is the one it works in.
                if self.agent_token.is_some()
                    && let Some(own) = &session.default_comp
                {
                    for comp in result["compositions"].as_array_mut().into_iter().flatten() {
                        comp["open"] = json!(comp["id"] == own.as_str());
                    }
                }
                if args.get("compositionId").is_none() {
                    let now = views::open_composition(&host, &id)?;
                    let pinned = session.default_comp.as_deref().filter(|_| self.agent_token.is_some());
                    if let Some(changed) = views::composition_change(self.seen_comp.as_ref(), &now, pinned)
                    {
                        result["compositionChanged"] = changed;
                    }
                    self.seen_comp = Some(now);
                }
                session.known_layers.extend(
                    result["layers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|layer| layer["id"].as_str().map(str::to_owned)),
                );
            }
            refresh(session, &mut host, &id, self.writer)?;
            return Ok(result);
        }
        match name {
            "get_3d_scene" => {
                let result = crate::inspection::scene(&host, &id, args)?;
                refresh(session, &mut host, &id, self.writer)?;
                Ok(result)
            }
            "check_project" => crate::inspection::check(&host, &id),
            "render_frames" => host.render(&id, args)?.content(),
            "probe_media" | "sample_media_frames" | "media_contact_sheet" | "media_waveform" => {
                use crate::services::MediaOperation;
                let operation = match name {
                    "probe_media" => MediaOperation::Probe,
                    "sample_media_frames" => MediaOperation::SampleFrames,
                    "media_contact_sheet" => MediaOperation::ContactSheet,
                    _ => MediaOperation::Waveform,
                };
                // A script's parallel probe or waveform runs off this thread.
                // Where faces and insets sit (insets: true) is a read too.
                if self.defer_reads
                    && (matches!(name, "probe_media" | "media_waveform")
                        || (name == "sample_media_frames"
                            && (args["insets"] == true
                                || args["layout"] == true
                                || args["structure"] == true
                                || args["luma"].is_array())))
                {
                    let job = host.media_job(&id, operation, args)?.1;
                    drop(host);
                    self.deferred = Some(Box::new(move || job()?.content()));
                    return Ok(json!({"deferred": true}));
                }
                host.media_tool(&id, operation, args)?.content()
            }

            "export_captions" => host.export_captions(&id, args),
            "transcribe_media" => {
                let speech = host
                    .speech
                    .clone()
                    .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
                let frozen = host.freeze(&id)?;
                // output:true writes into the session's own workspace.
                let mut args = args.clone();
                let workspace = session
                    .workspace
                    .as_ref()
                    .map(|root| root.join("artifacts"))
                    .or_else(|| {
                        let token = self.agent_token.as_deref()?;
                        host.agent_workspace.as_ref()?(token)
                    });
                if let Some(dir) = workspace.filter(|_| args["output"] == true) {
                    args["_outputDir"] = json!(dir);
                }
                drop(host);
                if self.defer_reads {
                    // Off this thread it may wait longer: Stop and the time
                    // limit end the script, which drops the late result.
                    if let Some(deadline) = self.script_deadline {
                        let left = deadline.saturating_duration_since(std::time::Instant::now());
                        let left = left.min(std::time::Duration::from_secs(60));
                        args["_waitMs"] = json!(left.as_millis() as u64);
                    }
                    self.deferred = Some(Box::new(move || speech.transcribe(&frozen, &args)));
                    return Ok(json!({"deferred": true}));
                }
                speech.transcribe(&frozen, &self.script_wait(&args))
            }
            "generate_captions" => {
                let speech = host
                    .speech
                    .clone()
                    .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
                let frozen = host.freeze(&id)?;
                drop(host);
                let mut result = speech.captions(&frozen, &self.script_wait(args), self.writer)?;
                if result["status"] != "done" || self.aero_captions {
                    return Ok(result);
                }
                if self.script_late() {
                    return Err(Error::conflict(
                        "The script's time ran out before the captions were added, so they were not added.",
                    ));
                }
                // The captions land in this run's transaction, as one step.
                let mut command = result["command"].take();
                // `into`: the edit's words again in an existing captions
                // layer (its style kept), after the edit under it changed.
                if let Some(into) = args["into"].as_str().filter(|_| args["fromEdit"] == true) {
                    command = json!({"type":"edit_captions","target":into,"op":"replace","cues":command["cues"].take()});
                }
                // A job finished by a later `{jobId}` call keeps the label and
                // composition its first call asked for.
                let label = result["label"]
                    .as_str()
                    .or(args["label"].as_str())
                    .unwrap_or("Generate Captions")
                    .to_owned();
                let mut edit = json!({"commands":[command.clone()],"label":label});
                if let Some(comp) = result.get("compositionId").or(args.get("compositionId")) {
                    edit["compositionId"] = comp.clone();
                }
                self.dispatch("apply_commands", &edit)?;
                let layer = command.get("target").unwrap_or(&command["id"]).clone();
                Ok(json!({"status":"done","layerId":layer,
                    "cues":result["cues"],"language":result["language"]}))
            }
            "import_media" | "replace_media" | "import_media_to_timeline" => {
                let importer = host
                    .media_importer
                    .clone()
                    .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
                let expected = self.aero_revision.unwrap_or_else(|| {
                    session
                        .transaction
                        .as_ref()
                        .map_or(session.baseline, |t| t.revision)
                });
                if host.revision(&id)? != expected {
                    return Err(Error::conflict(
                        "The project changed. Read get_project_state before retrying.",
                    ));
                }
                let frozen = host.freeze(&id)?;
                let replace = (name == "replace_media")
                    .then(|| args["assetId"].as_str().unwrap_or_default().to_owned());
                if let Some(asset) = replace.as_deref() {
                    if crate::media::has_locked_reference(&frozen.project, asset) {
                        return Err(Error::invalid(
                            "Unlock layers using this media before replacing it.",
                        ));
                    }
                    if args["missingOnly"] == true
                        && host
                            .media_registry
                            .as_ref()
                            .is_some_and(|registry| registry.state(&id, asset).available)
                    {
                        return Ok(json!({"status":"already_available","assetId":asset,
                            "persisted":frozen.project["assets"][asset]["persisted"] == true}));
                    }
                }
                let project = frozen.project.clone();
                let svg =
                    (name == "import_media_to_timeline" && args["sequence"].is_null()).then(|| {
                        crate::services::SvgPlacement {
                            comp: host.composition.clone(),
                            at: args["at"].as_f64().unwrap_or(session.time),
                            image: args["svgMode"] == "image",
                        }
                    });
                let imported = importer.import(&crate::services::MediaImport {
                    frozen,
                    path: args["path"].as_str().unwrap_or_default().into(),
                    folder: args["folderId"].as_str().map(str::to_owned),
                    replace,
                    expected_fingerprint: args["expectedFingerprint"].as_str().map(str::to_owned),
                    writer: self.writer,
                    sequence: args["sequence"]["fps"].as_f64(),
                    svg,
                    cut_out_of: self.cut_out_of.take(),
                })?;
                // Media Undo is separate from run grouping, like manage_media.
                session.external_actions = true;
                session.committed |= imported.revision != expected;
                session.baseline = imported.revision;
                if let Some(tx) = session.transaction.as_mut() {
                    tx.revision = imported.revision;
                }
                let mut result = json!({"status":imported.status,"assetId":imported.asset,
                    "name":imported.name,"persisted":true,"fingerprint":imported.fingerprint,
                    "storage":"copied","revision":imported.revision});
                if let Some(note) = &imported.note {
                    result["missing"] = json!(note);
                }
                if let Some(report) = &imported.svg_report {
                    result["importReport"] = json!({"notes": report});
                }
                // The placement follows the import: it runs at the revision
                // the asset registration left (an Aero edit names the one
                // before it), and the reply names the revision it leaves.
                let aero = self.aero_revision.is_some();
                let mut place = |this: &mut Self, tool: &str, edit: Value| -> Result<()> {
                    if aero {
                        this.aero_revision = result["revision"].as_u64();
                    }
                    let placed = this.dispatch(tool, &edit)?;
                    result["revision"] = placed["revision"].clone();
                    Ok(())
                };
                if let Some(layer) = imported.layer {
                    result["layerId"] = json!(layer);
                } else if name == "import_media_to_timeline" && imported.kind == "model" {
                    drop(host);
                    let layer = pm_kernel::new_id("layer");
                    place(
                        self,
                        "edit_3d",
                        json!({"operation":"add_object","id":layer,"name":imported.name,"object":{"source":{"assetId":imported.asset},"useSourceMaterials":true}}),
                    )?;
                    let at = args["at"].as_f64().unwrap_or(0.);
                    let duration = (project["dur"].as_f64().unwrap_or(5.) - at).max(0.1);
                    place(
                        self,
                        "apply_commands",
                        json!({"label":"Place 3D Model","commands":[{"type":"set_layer","target":layer,"patch":{"from":at,"duration":duration}}]}),
                    )?;
                    result["layerId"] = json!(layer);
                } else if name == "import_media_to_timeline" {
                    let at = args["at"].as_f64().unwrap_or(0.);
                    match crate::media::layer_for(&project, &imported, at) {
                        Some((layer, command)) => {
                            drop(host);
                            let mut commands = json!({"commands":[command],"label":"Import Media"});
                            if let Some(comp) = args.get("compositionId") {
                                commands["compositionId"] = comp.clone();
                            }
                            place(self, "apply_commands", commands)?;
                            result["layerId"] = json!(layer);
                        }
                        None => {
                            result["note"] = json!("Imported. Place 3D models with edit_3d.");
                        }
                    }
                }
                Ok(result)
            }
            "update_svg_from_file" => {
                let importer = host
                    .media_importer
                    .clone()
                    .ok_or_else(|| Error::unavailable(catalog::backing(name)))?;
                let expected = self.aero_revision.unwrap_or_else(|| {
                    session
                        .transaction
                        .as_ref()
                        .map_or(session.baseline, |tx| tx.revision)
                });
                let frozen = host.freeze(&id)?;
                if frozen.revision != expected {
                    return Err(Error::conflict(
                        "The project changed. Read get_project_state before retrying.",
                    ));
                }
                let layer = args["layerId"]
                    .as_str()
                    .ok_or_else(|| Error::invalid("Supply a linked SVG group."))?;
                let outcome = importer.update_svg(&frozen, layer, self.writer)?;
                let revision = outcome.revision;
                let updated = revision != expected;
                session.external_actions |= updated;
                session.committed |= updated;
                session.baseline = revision;
                if let Some(tx) = session.transaction.as_mut() {
                    tx.revision = revision;
                }
                Ok(
                    json!({"status": if updated { "updated" } else { "up_to_date" },
                    "layerId": layer, "revision": revision, "importReport": {"notes": outcome.notes}}),
                )
            }
            "manage_media" => {
                let expected = self.aero_revision.unwrap_or_else(|| {
                    session
                        .transaction
                        .as_ref()
                        .map_or(session.baseline, |t| t.revision)
                });
                if host.revision(&id)? != expected {
                    return Err(Error::conflict(
                        "The project changed. Read get_project_state before managing media.",
                    ));
                }
                let plan = crate::media::manage(&host.read_document(&id)?, args)?;
                let ack = host.apply_body(
                    &id,
                    plan.body,
                    "Manage media",
                    expected,
                    self.writer,
                    self.agent_token.is_some(),
                )?;
                // Native media Undo is separate from run grouping and snapshot
                // rollback, exactly as the frozen contract promises.
                session.external_actions = true;
                session.committed |= ack.revision != expected;
                session.baseline = ack.revision;
                if let Some(tx) = session.transaction.as_mut() {
                    tx.revision = ack.revision;
                }
                let selected = host
                    .view(&id)?
                    .selection
                    .layers()
                    .iter()
                    .filter(|s| !plan.removed.contains(s))
                    .cloned()
                    .collect::<Vec<_>>();
                if self.agent_token.is_none() {
                    host.select_layers(&id, &selected, false, self.writer)?;
                } else {
                    session.focus = selected;
                }
                let mut result = plan.result;
                result["changed"] = json!(ack.revision != expected);
                result["revision"] = json!(ack.revision);
                if let Some(notice) = ack.notice {
                    result["notice"] = json!(format!("{notice:?}"));
                }
                Ok(result)
            }
            "select_layers" => {
                if let Some(expected) = self.aero_revision
                    && host.revision(&id)? != expected
                {
                    return Err(Error::conflict("Project revision changed. Read project state and retry."));
                }
                let ids = prepared_selection.unwrap();
                if self.agent_token.is_none() && self.aero_project.is_none() {
                    let selection =
                        host.select_layers(&id, &ids, args["add"] == true, self.writer)?;
                    return Ok(json!({"selection":selection}));
                }
                Ok({
                    if args["add"] != true {
                        session.focus.clear();
                    }
                    for id in ids {
                        session.known_layers.insert(id.clone());
                        if !session.focus.contains(&id) {
                            session.focus.push(id);
                        }
                    }
                    host.presence(
                        &id,
                        &session.run,
                        crate::presence::Kind::Focus,
                        session.focus.last().cloned(),
                    );
                    json!({"selection":{"layers":session.focus},"scope":"agent"})
                })
            }
            "save_project" => host.save_project(&id),
            "export_project" => host.export_project_named(&id, args["name"].as_str()),
            "apply_commands" | "edit_layer_strips" | "edit_video" | "edit_3d" => {
                let expected = self.aero_revision.unwrap_or_else(|| {
                    session.transaction.as_ref().map_or(session.baseline, |t| t.revision)
                });
                let revision = host.revision(&id)?;
                if expected != revision {
                    let current = host.read_document(&id)?;
                    for command in args["commands"].as_array().into_iter().flatten() {
                        let target = command["target"]
                            .as_str()
                            .filter(|t| !t.starts_with('$'))
                            .or_else(|| session.focus.first().map(String::as_str));
                        if let Some(target) = target
                            && session.known_layers.contains(target)
                            && !["layers", "compositions"].into_iter().any(|list| {
                                current[list]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .any(|entry| entry["id"] == target)
                            })
                        {
                            return Err(Error {
                                code: "target_removed".into(),
                                message: format!(
                                    "The user deleted {target} while you were working. Skip it; do not recreate it unless asked. Mention the skipped target in your reply."
                                ),
                                backing: None,
                            });
                        }
                    }

                    return Err(Error::conflict(format!(
                        "The project changed during the agent run (expected revision {expected}, found {revision}). No commands were applied. Read get_project_state, adjust the commands to the current state, and retry."
                    )));
                }
                let default_label = if name == "edit_3d" {
                    crate::scene3d::label(&args)
                } else {
                    "Agent composition edit".to_owned()
                };
                let label = args["label"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&default_label)
                    .trim()
                    .chars()
                    .take(80)
                    .collect::<String>();
                // Whole-document JSON only for the planners that read it;
                // apply_commands plans on the published snapshot.
                let view = match current_view.take() {
                    Some(v) if !needs_definitions => v,
                    _ => host.view(&id)?,
                };
                let p = if name == "apply_commands" {
                    Value::Null
                } else {
                    host.read_document(&id)?
                };
                let selection = session.focus.clone();
                let strips = if name == "edit_layer_strips" {
                    Some(crate::strips::plan(&p, args, session.time)?)
                } else {
                    None
                };
                let video = if name == "edit_video" {
                    // The cut gate: no edge splits a sounding word. Its
                    // ranges replace the call's.
                    let gate = (args["operation"] == "cut")
                        .then(|| host.speech.clone()?.gate_cut(&host.freeze(&id).ok()?, args))
                        .flatten();
                    // Every range held: nothing changes, and the answer says
                    // why for each (a held range is an outcome, not a failure).
                    if let Some(gate) = &gate
                        && gate["ranges"].as_array().is_some_and(|r| r.is_empty())
                    {
                        Some(crate::video::Plan {
                            body: crate::media::body(&p, &p)?,
                            clip: json!({"layerId": args["layerId"], "pieceIds": [args["layerId"]], "cut": [],
                                "removedSeconds": 0, "cutIds": [], "compositionDuration": p["dur"],
                                "held": gate["held"], "snapped": gate.get("snapped").cloned().unwrap_or(json!([])),
                                "alternatives": gate.get("alternatives").cloned().unwrap_or(json!([])),
                                "edges": gate.get("edges").cloned().unwrap_or(json!([])),
                                "note": "Nothing was cut: every range has an edge in a sounding word with no quiet within 0.12 s (held)."}),
                        })
                    } else {
                        // Without the gate a cut removes exactly the ranges asked
                        // (PM-768: the app's transcript words once grew cuts).
                        let cut = gate.as_ref().map(|gate| {
                            let mut with = args.clone();
                            // Inside the clip: an edge the gate put on a word
                            // that starts before the clip (or ends after it)
                            // stops at the clip's edge (w230: a reel whose
                            // first word was cut failed the whole batch).
                            let clip = p["layers"]
                                .as_array()
                                .and_then(|ls| ls.iter().find(|l| l["id"] == args["layerId"]));
                            let from = clip.and_then(|l| l["from"].as_f64()).unwrap_or(f64::NEG_INFINITY);
                            let end = clip
                                .and_then(|l| Some(l["from"].as_f64()? + l["dur"].as_f64()?))
                                .unwrap_or(f64::INFINITY);
                            // The gate says which note each of its ranges
                            // goes with (a restart's winning candidate has its
                            // own words); else by overlap.
                            let given = gate["notes"].as_array().filter(|n| Some(n.len()) == gate["ranges"].as_array().map(Vec::len));
                            let (mut inside, mut inside_notes) = (vec![], vec![]);
                            for (i, r) in gate["ranges"].as_array().into_iter().flatten().enumerate() {
                                let (Some(a), Some(b)) = (r[0].as_f64(), r[1].as_f64()) else { continue };
                                let (a, b) = (a.max(from), b.min(end));
                                if b > a {
                                    inside.push(json!([a, b]));
                                    if let Some(n) = given {
                                        inside_notes.push(n[i].clone());
                                    }
                                }
                            }
                            with["ranges"] = json!(inside);
                            // Each gated range keeps its note (kind, reason,
                            // words) for the cut's record.
                            let source = match given {
                                Some(_) => json!({"ranges": with["ranges"], "notes": inside_notes, "words": args["words"]}),
                                None => args.clone(),
                            };
                            if let Some(notes) = crate::cut_review::realign(&source, &with["ranges"]) {
                                with["notes"] = notes;
                            }
                            with["words"] = json!([]);
                            // …but they still choose the whole frame each
                            // piece ends on (a piece never runs into a word
                            // its cut takes when stopping a frame earlier
                            // clips nothing it keeps).
                            with["roundWords"] = args["words"].clone();
                            // Edges at a tight join's dip get its crossfade.
                            with["tight"] = gate["tight"].clone();
                            with
                        });
                        let mut plan = crate::video::plan(
                            &p,
                            &id,
                            cut.as_ref().unwrap_or(args),
                            host.media_registry.as_deref(),
                        )?;
                        if let Some(gate) = gate {
                            for key in ["snapped", "held", "edges", "sameWord", "alternatives"] {
                                if gate[key].as_array().is_some_and(|a| !a.is_empty()) {
                                    plan.clip[key] = gate[key].clone();
                                }
                            }
                        }
                        Some(plan)
                    }
                } else {
                    None
                };
                let scene_assets = if name == "edit_3d"
                    && (pm_scene3d::geometry::needs_geometry(args)
                        || args["keepRealWorldScale"] == true)
                {
                    Some(host.scene_geometry(&id)?)
                } else {
                    None
                };
                let mut edit_summary = None;
                let mut compact_activity = None;
                let batch = if name == "edit_3d" {
                    Some(crate::scene3d::batch(
                        &host.view(&id)?.snapshot,
                        args,
                        &selection,
                        session.time,
                        scene_assets
                            .as_deref()
                            .unwrap_or(&pm_scene3d::geometry::NoAssets),
                    )?)
                } else if let Some((mode, cleaned)) = command_edits {
                    let edits = commands::plan_edits(
                        &view.snapshot,
                        &selection,
                        cleaned,
                        session.time,
                        &host.state().for_project(&id),
                        mode,
                    )?;
                    if edits.batch.commands.is_empty() {
                        return Ok(json!({"results":edits.batch.results,"newIds":[],
                            "changedLayerIds":[],"revision":revision}));
                    }
                    if !mode.verbose {
                        compact_activity = Some(edits.activity);
                    }
                    edit_summary = Some((mode.verbose, edits.new_ids, edits.changed_layer_ids));
                    Some(edits.batch)
                } else {
                    None
                };
                if session.transaction.is_none() {
                    session.transaction = Some(Transaction {
                        snapshot: host.original_view(&id)?.snapshot,
                        mark: host.history_mark(&id, self.writer)?,
                        revision,
                        changed: false,
                        interleaved: false,
                        label: label.clone(),
                    });
                }
                // The whole project as it was, to put back an edit that
                // breaks the timeline (w258).
                let original = host.original_view(&id)?.snapshot;
                let mut clip = Value::Null;
                let (ack, descriptions, results, strips_result) = if let Some(plan) = video {
                    clip = plan.clip;
                    let ack = host.apply_body(
                        &id,
                        plan.body,
                        &label,
                        expected,
                        self.writer,
                        self.agent_token.is_some() && self.aero_project.is_none(),
                    )?;
                    let applied = if ack.revision != revision {
                        vec![crate::video::describe(args)]
                    } else {
                        vec![]
                    };
                    (ack, applied, vec![], None)
                } else if let Some(plan) = strips {
                    let ack = host.apply_body(
                        &id,
                        plan.body,
                        &label,
                        expected,
                        self.writer,
                        self.agent_token.is_some() && self.aero_project.is_none(),
                    )?;
                    let result = if plan.state {
                        json!({"results":plan.results,"revision":ack.revision})
                    } else {
                        plan.result
                    };
                    (ack, vec![], plan.results, Some(result))
                } else {
                    let batch = batch.unwrap();
                    let ack = host.apply_commands_guarded(
                        &id,
                        batch.commands,
                        &label,
                        Origin::Mcp,
                        expected,
                        self.writer,
                        self.agent_token.is_some() && self.aero_project.is_none(),
                    )?;
                    if self.agent_token.is_none()
                        && self.aero_project.is_none()
                        && batch.selection != view.selection.layers()
                    {
                        host.select_layers(&id, &batch.selection, false, self.writer)?;
                    }
                    session.focus = batch.selection;
                    let mut after_view: Option<crate::automation::ProjectView> = None;
                    let activity: Box<dyn Iterator<Item = (&Value, Option<&str>)>> =
                        if let Some(activity) = &compact_activity {
                            Box::new(activity.iter().map(|(command, id)| (command, id.as_deref())))
                        } else {
                            Box::new(batch.results.iter()
                                .filter(|result| result["ok"] != false)
                                .map(|result| (&result["command"], result["data"]["id"].as_str())))
                        };
                    for (command, target) in activity {
                        if let Some(target) = target {
                            session.known_layers.insert(target.into());
                        }
                        if ack.revision != revision {
                            let kind = match command["type"].as_str().unwrap_or("") {
                                "add_layer" | "add_text" | "add_shape" | "add_captions" => {
                                    crate::presence::Kind::Create
                                }
                                "replace_keyframes" => crate::presence::Kind::Key,
                                "set_property" if command["mode"] != "static" => {
                                    crate::presence::Kind::Key
                                }
                                "remove_layers" | "delete_layers" => crate::presence::Kind::Remove,
                                _ => crate::presence::Kind::Set,
                            };
                            let raw_keyframes = command["keyframes"].as_array();
                            let needs_offset = raw_keyframes.is_some_and(|a| !a.is_empty())
                                || kind == crate::presence::Kind::Key;
                            let offset = if needs_offset {
                                target
                                    .and_then(|target| {
                                        if after_view.is_none() {
                                            after_view = host.view(&id).ok();
                                        }
                                        after_view.as_ref().and_then(|v| {
                                            let root = v.snapshot.root()?;
                                            let location = pm_kernel::model::find_layer(root, target)?;
                                            let layer = pm_kernel::model::layer_at(root, &location)?;
                                            match layer.get("from")?.kind() {
                                                pm_model::NodeKind::Number(n) => Some(*n),
                                                _ => None,
                                            }
                                        })
                                    })
                                    .unwrap_or(0.)
                            } else {
                                0.
                            };
                            let mut times: Vec<f64> = raw_keyframes
                                .into_iter()
                                .flatten()
                                .filter_map(|k| k["time"].as_f64())
                                .map(|t| t + offset)
                                .collect();
                            if kind == crate::presence::Kind::Key && times.is_empty() {
                                times.push(
                                    command["time"]
                                        .as_f64()
                                        .unwrap_or(session.time)
                                        .max(offset),
                                );
                            }
                            host.presence_detail(
                                &id,
                                &session.run,
                                kind,
                                target.map(str::to_owned),
                                command["path"].as_str().map(str::to_owned),
                                times,
                            );
                        }
                    }
                    (ack, batch.descriptions, batch.results, None)
                };
                // Every agent edit keeps the timeline whole: the joins it
                // found still meet and no recording plays twice at once,
                // unless it placed those clips on purpose. One that breaks
                // it is put back and refused with what broke (w258).
                if ack.revision != revision && name != "edit_3d" && crate::integrity::may_move_clips(name, args) {
                    let before = crate::automation::document_json(&view.snapshot)?;
                    let after = host.read_document(&id)?;
                    let fps = after["fps"].as_f64().or(before["fps"].as_f64()).unwrap_or(30.);
                    let placed = crate::integrity::placed(name, args, &before, &after);
                    let broken = crate::integrity::broken(&before, &after, &placed, fps);
                    if !broken.is_empty() {
                        let restored = host.restore(
                            &id,
                            crate::automation::document_json(&original)?,
                            ack.revision,
                            self.writer,
                        );
                        let tx = session.transaction.as_mut().unwrap();
                        tx.revision = host.revision(&id)?;
                        tx.changed = true;
                        restored?;
                        return Err(Error::invalid(format!(
                            "This edit would break the timeline, so it was not kept: {}. Nothing changed.",
                            broken.join("; ")
                        )));
                    }
                }
                let tx = session.transaction.as_mut().unwrap();
                tx.revision = ack.revision;
                tx.label = label.clone();
                let changed = ack.revision != revision;
                if changed
                    && let (Some(app), Some(document)) = (host.coedit_host(), session.document)
                {
                    app.record_turn(
                        &id,
                        document,
                        session.owner.as_deref(),
                        pm_kernel::Caller::realm(self.writer, 1, Origin::Mcp).writer,
                        &label,
                    );
                }
                tx.changed |= changed;
                // Folded foreign gestures retain their own normal undo entry.
                tx.interleaved |= ack.folded.is_some();
                if let Some(owner) = &session.owner {
                    let interleaved = session.transaction.as_ref().is_some_and(|tx| tx.interleaved);
                    host.completion_edit(owner, revision, ack.revision, interleaved);
                }
                let message = if name == "edit_video" && ack.revision == revision {
                    "No source changes"
                } else {
                    &label
                };
                if self.script_deadline.is_some() && name == "apply_commands" {
                    self.script_frames.lock().unwrap().script_committed = true;
                }
                let mut result = if let Some((verbose, new_ids, changed_layer_ids)) = edit_summary {
                    let mut result = json!({"results":results,"newIds":new_ids,
                        "changedLayerIds":changed_layer_ids,"revision":ack.revision});
                    if verbose {
                        result["applied"] = json!(descriptions);
                        result["clip"] = clip;
                        result["message"] = json!(message);
                    }
                    result
                } else {
                    json!({"applied":descriptions,"clip":clip,"results":results,"message":message,"revision":ack.revision})
                };
                if let Some(notice) = ack.notice {
                    result["notice"] = json!(format!("{notice:?}"));
                }
                if name == "edit_3d" {
                    let after = host.read_document(&id)?;
                    let target = crate::scene3d::result_id(&p, &after, args, &selection);
                    if let Some(ref target) = target {
                        session.focus = vec![target.clone()];
                    }
                    result["result"] = json!({"id":target,"layerId":target});
                }
                if let Some(strips) = strips_result {
                    result["strips"] = strips;
                }
                Ok(result)
            }
            "rollback_changes" => {
                rollback(session, &mut host, &id, self.writer)?;
                self.script_state.clear();
                Ok(json!({"rolledBack":true,"revision":host.revision(&id)?}))
            }
            _ => Err(Error::unavailable(catalog::backing(name))),
        }
    }
    /// Renderer/document replacement ends the run, not the external connection.
    /// Never restore an old snapshot into a replacement document. Preserve staged
    /// files even when archival fails; cleanup cannot replace the primary loss.
    pub(crate) fn retire_replaced_document(&mut self) -> Result<()> {
        let replaced = if let Some(session) = self.active.as_ref() {
            if let Some(id) = session.project.as_deref() {
                let host = self
                    .host
                    .lock()
                    .map_err(|_| Error::unavailable("headless host stopped"))?;
                host.view(id).ok().map(|view| view.document) != session.document
            } else {
                false
            }
        } else {
            false
        };
        if replaced {
            let session = self.active.take().expect("live replaced session");
            if let Some(root) = session.workspace
                && let Err(error) = archive_workspace(&root, false)
            {
                eprintln!(
                    "MCP replaced-document workspace retained after archive failure: {error}"
                );
            }
            // What was asked for was meant for that document, not for
            // whichever is open now: the next call begins there knowingly.
            if std::mem::take(&mut self.implicit) {
                return Err(Error::conflict(
                    "The project this connection was working in was closed or reopened, so nothing ran. Call again to work in the project that is open now, reading it first.",
                ));
            }
        }
        Ok(())
    }
    /// What `initialize` tells this client's model.
    pub fn client_instructions(&self) -> Option<String> {
        crate::transport::client_instructions(
            self.agent_token.is_some(),
            self.client.as_ref().map(|(name, _)| name.as_str()),
        )
    }
    /// Whether a tool call may begin the session: a run Powermove launched,
    /// or an outside client that said who it is when it connected. A model
    /// spent a request on start_session, one on finish_session, and often one
    /// more finding out that it had to.
    pub(crate) fn starts_itself(&self) -> bool {
        self.agent_token.is_some() || self.client.is_some()
    }
    pub(crate) fn auto_start_agent_session(&mut self) -> Result<()> {
        if self.active.is_some() || !self.starts_itself() || self.closed {
            return Ok(());
        }
        let context = {
            let host = self
                .host
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?;
            let pinned = self.aero_project.clone().or_else(|| {
                self.agent_token
                    .as_deref()
                    .and_then(|token| (host.agent_projects.as_ref()?)(token))
            });
            if pinned.is_some() || self.opened.is_some() || host.active_project().is_some() {
                "project"
            } else {
                "app"
            }
        };
        let _ = self.start(&json!({
            "prompt": "Auto-started agent session",
            "context": context,
            "includeExtensionStaging": true,
        }))?;
        self.implicit = self.agent_token.is_none();
        Ok(())
    }

    fn reuse_active_session(&mut self, args: &Value) -> Result<Value> {
        crate::validation::session("start_session", args)?;
        let host = self
            .host
            .lock()
            .map_err(|_| Error::unavailable("headless host stopped"))?;
        let granted = agent(self.agent_token.as_deref(), &host)
            .map(|(_, access)| access)
            .ok_or_else(|| Error::invalid("This agent run is no longer active."))?;
        if granted == "editor"
            && args["access"]
                .as_str()
                .is_some_and(|access| access != "editor")
        {
            return Err(Error::invalid(
                "This run has Composition-only (\"editor\") access: start the session with access \"editor\" or omit access.",
            ));
        }
        let session = self.active.as_ref().expect("active session");
        if let Some(id) = session.project.as_deref() {
            assert_project(session, &host, id)?;
        }
        let view = session
            .project
            .as_deref()
            .map(|id| host.view(id))
            .transpose()?;
        let mut result = json!({
            "runId": session.run,
            "projectId": session.project.as_deref().unwrap_or("powermove-global"),
            "access": session.access,
            "reused": true,
        });
        result["editor"] = self.control_plane.summary();
        result["pm"] = crate::script::namespace_index();
        if let Some(view) = &view {
            result["summary"] = views::session_summary(view)?;
        }
        if args["detail"] == "full"
            && view.is_some()
            && let Some(id) = session.project.as_deref()
        {
            let input = crate::memory::agent_snapshot_model(&host.read_document_model(id)?);
            result["project"] = json_value(&input);
        }
        if session.access == "editor" {
            result["situation"] = json!(situation(session.held));
        }
        if let Some(root) = &session.workspace {
            let staging = session
                .stage
                .as_ref()
                .map(|stage| stage.staging.clone())
                .unwrap_or_else(|| root.join("extensions"));
            attach_workspace_metadata(
                &mut result,
                root,
                &staging,
                &session.context,
                session.project.is_some(),
                true,
                host.extensions.is_some(),
            );
        }
        Ok(result)
    }

    fn start(&mut self, args: &Value) -> Result<Value> {
        if self.active.is_some() {
            if self.agent_token.is_some() {
                return self.reuse_active_session(args);
            }
            if !self.implicit {
                return Err(Error::invalid("Finish the current MCP session first."));
            }
            // The one that began by itself gives way, its edits kept.
            crate::validation::session("start_session", args)?;
            self.finish(true)?;
        }
        crate::validation::session("start_session", args)?;
        let mut host = self
            .host
            .lock()
            .map_err(|_| Error::unavailable("headless host stopped"))?;
        // A provider run's session follows its granted access: it never exceeds
        // its grant, and a Project / Full access run never accidentally
        // downgrades itself to Composition-only ("editor") by passing
        // access:"editor".
        let granted = match self.agent_token.as_deref() {
            Some(token) => Some(
                agent(Some(token), &host)
                    .map(|(_, access)| access)
                    .ok_or_else(|| Error::invalid("This agent run is no longer active."))?,
            ),
            None => None,
        };
        let requested = args["access"].as_str();
        if granted.as_deref() == Some("editor")
            && requested.is_some_and(|access| access != "editor")
        {
            return Err(Error::invalid(
                "This run has Composition-only (\"editor\") access: start the session with access \"editor\" or omit access.",
            ));
        }
        let access = match granted.as_deref() {
            Some("project") => "project",
            Some("editor" | crate::held::ACCESS) => "editor",
            Some(other) => requested.unwrap_or(other),
            None => requested.unwrap_or("project"),
        };
        let held = granted.as_deref() == Some(crate::held::ACCESS);
        let context = args["context"].as_str().filter(|_| !held).unwrap_or("project");
        // A run works in its thread's project, not whichever window is in front.
        let pinned = self.aero_project.clone().or_else(|| {
            self.agent_token
                .as_deref()
                .and_then(|token| (host.agent_projects.as_ref()?)(token))
        });
        if pinned.is_some() && context == "app" {
            return Err(Error::invalid(
                "This run belongs to a project's thread: start the session without context \"app\".",
            ));
        }
        let project = match (context, pinned) {
            ("project", Some(id)) => {
                if host.view(&id).is_err() {
                    return Err(Error::invalid(
                        "This thread's project isn't open. Ask the user to open it, then start the session again.",
                    ));
                }
                Some(id)
            }
            // A held run is launched on its project, never on the one in front.
            ("project", None) if held => {
                return Err(Error::invalid(pm_agents::launch::CLOSED));
            }
            ("project", None) => Some(match self.opened.clone() {
                Some(id) if host.view(&id).is_ok() => id,
                // Said once: starting again knowingly takes the one in front.
                Some(_) => {
                    self.opened = None;
                    return Err(Error::invalid(
                        "The project you created or opened has closed. Open it again with open_project, or call start_session again to work in the project that is open now.",
                    ));
                }
                None => host.active_project().ok_or_else(|| {
                    Error::invalid("Create or open a project before starting a project session.")
                })?,
            }),
            _ => None,
        };
        let view = project
            .as_ref()
            .map(|id| host.view(id))
            .transpose()?;
        let baseline = view.as_ref().map_or(0, |view| view.revision);
        let document = view.as_ref().map(|view| view.document);
        let run_id = format!("mcp-{}", pm_kernel::new_id("run"));
        let mut result = json!({"runId":run_id,"projectId":project.as_deref().unwrap_or("powermove-global"),"access":access});
        result["editor"] = self.control_plane.summary();
        result["pm"] = crate::script::namespace_index();
        if let Some(view) = &view {
            result["summary"] = views::session_summary(view)?;
        }
        let full = args["detail"] == "full";
        let include_extension_staging = args["includeExtensionStaging"] == true;
        let has_workspace =
            access != "editor" || context == "app" || granted.is_some() || include_extension_staging;
        let has_workspace = has_workspace && !held && self.aero_project.is_none();
        let input = if (has_workspace || full) && let Some(id) = &project {
            crate::memory::agent_snapshot_model(&host.read_document_model(id)?)
        } else {
            pm_model::Value::Object(pm_model::Map::new())
        };
        if full && view.is_some() {
            result["project"] = json_value(&input);
        }
        // Every agent's instructions, word for word (pm-agents
        // agent/instructions.md), for a client that may not show its model
        // the ones `initialize` gave it. A run Powermove launched has them in
        // its prompt. What is particular to this session is its situation.
        if self.agent_token.is_none() {
            result["instructions"] = json!(pm_agents::AGENT_INSTRUCTIONS);
        }
        if access == "editor" {
            result["situation"] = json!(situation(held));
        }
        let workspace = if !has_workspace {
            None
        } else {
            let root = host.profile.join("mcp-runs").join(&run_id);
            for name in ["extensions", "api", "artifacts", "inputs"] {
                std::fs::create_dir_all(root.join(name))?;
            }
            std::fs::write(
                root.join("inputs/powermove-project.json"),
                pm_model::json::to_canonical_string(&input),
            )?;
            static TOOL_DOCS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            std::fs::write(
                root.join("api/mcp-tools.json"),
                TOOL_DOCS.get_or_init(|| json!(catalog::served_tools()).to_string()),
            )?;
            // The full typed API for this project, to read or search.
            let registry = host.script_registry(project.as_deref());
            std::fs::write(
                root.join("api/pm.d.ts"),
                crate::script::declarations(&registry),
            )?;
            let staging = root.join("extensions");
            attach_workspace_metadata(
                &mut result,
                &root,
                &staging,
                context,
                project.is_some(),
                include_extension_staging || self.agent_token.is_some(),
                host.extensions.is_some(),
            );
            Some(root)
        };
        let stage = match (&workspace, host.extensions.clone()) {
            (Some(root), Some(extensions)) => {
                for (name, text) in extensions.api_pack() {
                    let path = root.join("api").join(&name);
                    if name
                        .split('/')
                        .any(|part| part.is_empty() || part == "." || part == "..")
                    {
                        continue;
                    }
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&path, text)?;
                    if name == "builtin-effects.json" {
                        let mut permissions = std::fs::metadata(&path)?.permissions();
                        permissions.set_readonly(true);
                        std::fs::set_permissions(&path, permissions)?;
                    }
                }
                let project = project.as_deref().unwrap_or("powermove-global");
                Some(crate::extensions::prepare(
                    extensions.as_ref(),
                    &root.join("extensions"),
                    project,
                    &format!("{run_id}-1"),
                )?)
            }
            _ => None,
        };
        let time = project.as_deref().map_or(0., |id| host.playhead(id));
        let known_layers = view
            .iter()
            .flat_map(|v| v.snapshot.layers(None))
            .map(|layer| layer.id)
            .collect();
        let focus = view.as_ref().map_or_else(Vec::new, |v| v.selection.layers().to_vec());
        let default_comp = view.as_ref().and_then(|v| v.snapshot.open_comp());
        self.writer = next_writer();
        if self.agent_token.is_some()
            && let Some(id) = project.as_deref()
        {
            host.agent_turn(id, self.writer, true)?;
        }
        self.panel_lease = Some(crate::panel_lease::Lease::new());
        // pm.state carries over from this project's earlier sessions in the
        // same agent run (an external client's turns are one run each per
        // project while the host has it): agents run many scripts across turns.
        let owner = agent(self.agent_token.as_deref(), &host).map(|(run, _)| run);
        self.script_state = project
            .as_deref()
            .and_then(|id| host.script_state(&state_key(id, owner.as_deref())))
            .unwrap_or_default();
        // So is the last result too big to hand back (pm.result.page).
        self.script_overflow = project
            .as_deref()
            .and_then(|id| host.script_overflow(&state_key(id, owner.as_deref())));
        self.opened = None;
        self.active = Some(Active {
            project,
            document,
            access: access.into(),
            context: context.into(),
            internal: granted.is_some() || self.aero_project.is_some(),
            held,
            baseline,
            transaction: None,
            workspace,
            stage,
            owner: agent(self.agent_token.as_deref(), &host).map(|(run, _)| run),
            run: run_id,
            publications: 1,
            published: Default::default(),
            committed: false,
            external_actions: false,
            panel_actions: false,
            time,
            own_time: false,
            asked: None,
            default_comp: default_comp.clone(),
            focus_comp: default_comp,
            comp_focus: Default::default(),
            known_layers,
            focus,
        });
        if let Some(active) = &mut self.active {
            active.follow(&host, self.agent_token.as_deref());
        }
        Ok(result)
    }
    pub fn finish(&mut self, commit: bool) -> Result<Value> {
        if !self.take_hold(true)? {
            return Ok(
                json!({"status":"held","reason":"A write is still waiting for the user. The session remains open; finish again after it resolves."}),
            );
        }
        self.panel_lease = None;
        let state = std::mem::take(&mut self.script_state);
        if let Some(active) = &self.active
            && let Some(id) = &active.project
            && let Ok(mut host) = self.host.lock()
        {
            host.keep_script_state(state_key(id, active.owner.as_deref()), state);
            host.keep_script_overflow(state_key(id, active.owner.as_deref()), self.script_overflow.take());
        }
        self.script_overflow = None;
        let implicit = std::mem::take(&mut self.implicit);
        let Some(mut session) = self.active.take() else {
            return Ok(json!({"changed":false}));
        };
        let result = (|| {
            let mut host = Automation::fenced(&self.host, session.document)?;
            let Some(id) = session.project.clone() else {
                return Ok(json!({"changed":session.committed}));
            };
            assert_project(&session, &host, &id)?;
            host.presence(&id, &session.run, crate::presence::Kind::RunEnd, None);
            let (agent, writer) = (self.agent_token.is_some(), self.writer);
            let rolled_back = &mut self.rolled_back;
            let ended = (|| {
                if let Some(owner) = &session.owner
                    && let Some(receipt) = host.completion_receipt_mut(owner)
                {
                    receipt.unsafe_undo |= session.external_actions || session.panel_actions;
                    receipt.changed |= session.external_actions || session.panel_actions;
                }
                let Some(tx) = session.transaction.as_ref() else {
                    return Ok(json!({"changed":session.committed}));
                };
                // Its scripts are each an Undo step already: they stay so.
                if commit && implicit {
                    return Ok(json!({"changed": session.committed || tx.changed}));
                }
                if commit {
                    let history = checkpoint(&mut session, &mut host, &id, agent)?;
                    return Ok(
                        json!({"changed":session.committed,"historyId":history.map(|id| id.to_string())}),
                    );
                }
                if session.panel_actions {
                    let changed = tx.changed || tx.snapshot.revision != host.revision(&id)?;
                    if changed {
                        return Err(Error::invalid(
                            "Panel actions were preserved after the run stopped. Use the editor Undo command to undo project changes.",
                        ));
                    }
                    return Ok(json!({"changed":session.committed || changed,"historyId":null}));
                }
                if tx.changed {
                    rollback(&mut session, &mut host, &id, writer)?;
                    if !session.committed
                        && let (Some(app), Some(document)) = (host.coedit_host(), session.document)
                    {
                        app.forget_turn_writer(
                            &id,
                            document,
                            pm_kernel::Caller::realm(writer, 1, Origin::Mcp).writer,
                        );
                    }
                    *rolled_back = true;
                }
                Ok(json!({"changed":session.committed,"historyId":null}))
            })();
            // The run's steps are one step before its turn is unfenced: a
            // person's Undo in between takes back their own newest step, never
            // one tool call of the run (PM-718).
            let unfenced = if agent {
                host.agent_turn(&id, writer, false)
            } else {
                Ok(())
            };
            let value = ended?;
            unfenced?;
            Ok(value)
        })();
        if let Some(root) = session.workspace {
            let cleanup = archive_workspace(&root, commit);
            if let Err(e) = cleanup
                && result.is_ok()
            {
                return Err(e);
            }
        }
        // The run's log of what it showed in the person's view.
        let presented = std::mem::take(&mut self.presented);
        result.map(|mut value| {
            if !presented.is_empty() && value.is_object() {
                value["presented"] = json!(presented);
            }
            value
        })
    }
    fn manage(&mut self, host: &mut Automation, a: &Value) -> Result<Value> {
        let operation = a["operation"].as_str().unwrap();
        let id = a["projectId"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| host.active_project());
        let active = self.active.as_mut().unwrap();
        if ["create", "open"].contains(&operation) && active.context != "app" {
            return Err(Error::invalid(
                "Create or open projects from an app thread. This thread stays attached to its project.",
            ));
        }
        if operation == "list" {
            let projects = host.list_projects()?["projects"].clone();
            let trash = pm_kernel::LibraryStore::open(&host.profile)
                .read("projectTrash")
                .map_err(Error::kernel)?
                .map(|v| json_value(&v))
                .unwrap_or(json!([]));
            let rows = projects
                .as_array()
                .unwrap()
                .iter()
                .map(|p| json!({"id":p["id"],"name":p["name"],"w":p["w"],"h":p["h"],"at":p["at"]}))
                .collect::<Vec<_>>();
            let trash = trash
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .map(|p| json!({"id":p["id"],"name":p["name"]}))
                .collect::<Vec<_>>();
            return Ok(
                json!({"activeProjectId":host.active_project(),"projects":rows,"trash":trash}),
            );
        }
        let name = || {
            a["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::trim)
                .ok_or_else(|| Error::invalid("name is required"))
        };
        library_boundary(active, host)?;
        if operation == "create" {
            let result=host.create_project(&json!({"name":name()?,"width":a["w"],"height":a["h"],"fps":a["fps"],"duration":a["dur"],"output":a["output"],"masteringPeak":a["masteringPeak"]}))?;
            active.committed = true;
            if let Some(created) = result["projectId"].as_str() {
                attach(
                    active,
                    host,
                    created,
                    self.writer,
                    self.agent_token.is_some(),
                )?;
            }
            return Ok(
                json!({"projectId":result["projectId"],"name":result["name"],"active":true}),
            );
        }
        let id = id.ok_or_else(|| Error::invalid("projectId is required"))?;
        match operation {
            "open" => {
                let opened = host.open_project(&id)?;
                if opened["recoveryRequired"] == true {
                    return Ok(opened);
                }
                attach(active, host, &id, self.writer, self.agent_token.is_some())?;
            }
            "save" => host.save_library(&id)?,
            "rename" => {
                if host.active_project().as_deref() != Some(&id) {
                    return Err(Error::unavailable(
                        "rename unopened library slot through kernel shell",
                    ));
                }
                let revision = host.revision(&id)?;
                host.apply_commands(
                    &id,
                    vec![
                        pm_kernel::CompCommand::Set {
                            patch: Box::new(pm_kernel::commands::comps::CompPatch {
                                name: Some(name()?.into()),
                                ..Default::default()
                            }),
                        }
                        .into(),
                    ],
                    "Rename Project",
                    Origin::Mcp,
                    revision,
                    self.writer,
                )?;
                host.save_library(&id)?;
            }
            "duplicate" => {
                let new_id = pm_kernel::new_id("P");
                let n = name()?.to_owned();
                host.library_action(ShellCall::Duplicate {
                    project: id,
                    id: new_id.clone(),
                    name: n.clone(),
                })?;
                active.committed = true;
                return Ok(json!({"projectId":new_id,"name":n,"active":false}));
            }
            "trash" => match host.library_action(ShellCall::Trash(id.clone()))? {
                ShellReply::Changed(true) => {}
                other => return Err(Error::kernel(other)),
            },
            "restore" => match host.library_action(ShellCall::Restore(id.clone()))? {
                ShellReply::Changed(true) => {}
                other => return Err(Error::kernel(other)),
            },
            _ => return Err(Error::invalid("Unknown project operation")),
        }
        active.committed = true;
        if let Some(project) = &active.project {
            active.baseline = host.revision(project)?;
        }
        Ok(json!({"projectId":id,"operation":operation,"activeProjectId":host.active_project()}))
    }
    pub fn close(&mut self) -> Result<()> {
        self.cancel_hold();
        // In-app Stop preserves every acknowledged edit. Explicit rollback
        // and external MCP disconnect retain their existing contract.
        // An outside client that never opened a session asked for nothing to
        // be undone when it leaves.
        let result = self
            .finish(self.agent_token.is_some() || self.implicit)
            .map(|_| ());
        self.closed = true;
        result
    }
}
impl Drop for McpSession {
    fn drop(&mut self) {
        if !self.closed
            && let Err(e) = self.close()
        {
            eprintln!("MCP disconnect rollback: {e}");
        }
    }
}
/// Library operations are immediate commit boundaries, outside rollback.
fn library_boundary(active: &mut Active, host: &mut Automation) -> Result<()> {
    if let (Some(project), Some(tx)) = (active.project.clone(), active.transaction.take()) {
        if tx.changed
            && !active.external_actions
            && !tx.interleaved
            && host.revision(&project)? == tx.revision
        {
            host.squash(&project, &tx.mark, &format!("Agent · {}", tx.label))?;
        }
        active.committed |= tx.changed;
    }
    Ok(())
}
/// An app session works in the project it created or opened, as a project
/// session started there would; a project session keeps its own.
fn attach(
    active: &mut Active,
    host: &mut Automation,
    id: &str,
    writer: u32,
    agent: bool,
) -> Result<()> {
    if active.context != "app" {
        return Ok(());
    }
    let view = host.view(id)?;
    if active.project.as_deref() == Some(id) && active.document == Some(view.document) {
        return Ok(());
    }
    if let Some(previous) = active.project.take() {
        host.presence(&previous, &active.run, crate::presence::Kind::RunEnd, None);
        if agent {
            host.agent_turn(&previous, writer, false)?;
        }
    }
    let baseline = host.revision(id)?;
    let default_comp = view.snapshot.open_comp();
    active.known_layers = host.read_document(id)?["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l["id"].as_str().map(str::to_owned))
        .collect();
    active.document = Some(view.document);
    active.baseline = baseline;
    active.time = host.playhead(id);
    active.own_time = false;
    active.asked = None;
    active.focus = view.selection.layers().to_vec();
    active.focus_comp = default_comp.clone();
    active.default_comp = default_comp;
    active.comp_focus.clear();
    if agent {
        host.agent_turn(id, writer, true)?;
    }
    active.project = Some(id.to_owned());
    Ok(())
}
fn assert_project(session: &Active, host: &Automation, id: &str) -> Result<()> {
    if host.view(id).ok().map(|view| view.document) != session.document {
        return Err(Error::conflict(
            "The bound project closed or reopened. All work was preserved. Start a new agent run in this project.",
        ));
    }
    Ok(())
}
fn refresh(session: &mut Active, host: &mut Automation, id: &str, writer: u32) -> Result<()> {
    let revision = host.revision(id)?;
    session.baseline = revision;
    if let Some(tx) = &mut session.transaction
        && tx.revision != revision
    {
        if tx.changed {
            tx.interleaved = true;
        } else {
            tx.snapshot = host.original_view(id)?.snapshot;
            tx.mark = host.history_mark(id, writer)?;
        }
        tx.revision = revision;
    }
    Ok(())
}
/// Keep this segment's edits, leaving the workspace and connection live. A later
/// edit opens a new transaction and can only roll back to this checkpoint.
fn checkpoint(
    session: &mut Active,
    host: &mut Automation,
    id: &str,
    in_app_agent: bool,
) -> Result<Option<u64>> {
    let revision = host.revision(id)?;
    let mut history_id = None;
    if let Some(tx) = session.transaction.as_ref() {
        if session.panel_actions {
            session.committed |= tx.changed || tx.snapshot.revision != revision;
        } else {
            if tx.changed && !session.external_actions {
                let label = format!("Agent · {}", tx.label);
                if in_app_agent {
                    history_id = host.squash_segments(id, &tx.mark, &label)?;
                } else if !tx.interleaved && tx.revision == revision {
                    history_id = host.squash(id, &tx.mark, &label)?;
                }
            }
            session.committed |= tx.changed;
        }
    }
    session.transaction = None;
    session.baseline = revision;
    session.panel_actions = false;
    session.external_actions = false;
    Ok(history_id)
}
fn rollback(session: &mut Active, host: &mut Automation, id: &str, writer: u32) -> Result<()> {
    if session.external_actions {
        return Err(Error::conflict(
            "This run used media actions. Use the editor Undo command; media actions cannot be snapshot-rolled back.",
        ));
    }
    let Some(tx) = session.transaction.as_mut() else {
        return Ok(());
    };
    if tx.interleaved {
        return Err(Error::conflict(
            "Other edits occurred during this run. Use the editor Undo command to undo agent changes without restoring over that work.",
        ));
    }
    if session.panel_actions {
        return Err(Error::conflict(
            "Panel controls use their normal editor Undo. Their actions cannot be automatically rolled back; use the editor Undo command.",
        ));
    }
    if !tx.changed {
        return Ok(());
    }
    host.restore(
        id,
        crate::automation::document_json(&tx.snapshot)?,
        tx.revision,
        writer,
    )?;
    tx.snapshot = host.original_view(id)?.snapshot;
    tx.revision = host.revision(id)?;
    tx.mark = host.history_mark(id, writer)?;
    tx.changed = false;
    session.baseline = tx.revision;
    Ok(())
}

/// The agent whose extension versions a run records, by its launch grant.
pub(crate) fn agent_name(token: Option<&str>) -> &'static str {
    use pm_agents::Provider;
    match token.and_then(pm_agents::launch::grants::provider) {
        Some(Provider::Claude) => "Claude",
        Some(Provider::Chatgpt) => "Codex",
        Some(Provider::Aero) => "Aero",
        Some(Provider::Compatible) | None => "An agent",
    }
}

/// Main's publish_extensions: validate and promote, reload the app, then
/// continue from the promoted baseline with a new run-private stage.
fn publish(
    session: &mut Active,
    extensions: &dyn crate::extensions::ExtensionHost,
    args: &Value,
    receipts: &Arc<Mutex<Automation>>,
    agent: &str,
) -> Result<Value> {
    let stage = session
        .stage
        .as_ref()
        .ok_or_else(|| Error::invalid("Extension staging requires project access"))?;
    let asked = args["extensions"].as_array().cloned().unwrap_or_default();
    let (declared, drafts) = crate::extensions::requested(stage, &asked, &session.published)?;
    // Capture the window before promotion can make a new fork or look live.
    // Headless services have no window and simply return None.
    let interface_change = declared.iter().filter(|change| change["action"] != "removed")
        .filter_map(|change| change["id"].as_str())
        .filter(|id| crate::extensions::extension_id(id))
        .any(|id| std::fs::read(stage.staging.join(id).join("manifest.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|manifest| crate::extensions::is_interface_manifest(&manifest)
                || manifest.get("contributes").is_none()));
    let interface_services = if interface_change {
        receipts.lock().ok().and_then(|host| host.services.clone())
    } else { None };
    let interface_project = session.project.clone();
    let mut fresh_interface_baseline = false;
    if let Some(services) = &interface_services {
        if let Some(result) = services.control_call(interface_project.as_deref(), "interfaceMod.begin", &json!({})) {
            fresh_interface_baseline = result?["fresh"] == true;
        }
    }
    let record = match crate::extensions::publish_beside(extensions, stage, &declared, &drafts, agent) {
        Ok(record) => record,
        Err(error) => {
            if let Some(services) = &interface_services {
                let _ = services.control_call(interface_project.as_deref(), "interfaceMod.refresh",
                    &json!({"discardIfUnchanged":fresh_interface_baseline}));
            }
            return Err(error);
        }
    };
    if record.is_some() {
        for change in &declared {
            let id = change["id"].as_str().unwrap_or_default();
            if change["action"] == "removed" {
                session.published.remove(id);
            } else {
                session.published.insert(id.to_owned());
            }
        }
        // What an agent publishes belongs to the interface mod it builds:
        // the app turns it off with the mod (`mod-extensions.json`).
        crate::extensions::note_mod_extensions(extensions, &declared);
    }
    // Promotion is committed now. Record it before renewing staging: a
    // subsequent staging/disk failure must not lose result recovery.
    if let (Some(owner), Some(id)) = (
        &session.owner,
        record.as_ref().and_then(|record| record["id"].as_str()),
    ) {
        let mut host = receipts
            .lock()
            .map_err(|_| Error::unavailable("Extension recovery receipts"))?;
        if let Some(receipt) = host.completion_receipt_mut(owner) {
            receipt.extensions.push(id.into());
            receipt
                .extension_projects
                .insert(id.into(), stage.project.clone());
            for change in &declared {
                if let Some(id) = change["id"].as_str() {
                    let action = change["action"].as_str().unwrap_or("updated");
                    if !(receipt.changes.get(id).is_some_and(|old| old == "created")
                        && action == "updated")
                    {
                        receipt.changes.insert(id.into(), action.into());
                    }
                    receipt.health_ids.retain(|old| old != id);
                    if action != "removed" {
                        receipt.health_ids.push(id.into());
                    }
                }
            }
        }
    }
    session.publications += 1;
    let run = format!("{}-{}", session.run, session.publications);
    let project_name = stage.project.clone();
    let next = crate::extensions::renew(extensions, stage, &drafts, &run)?;
    let staging = next.staging.clone();
    session.stage = Some(next);
    let mut out = json!({"changeSetId":record.as_ref().map(|r| r["id"].clone()),"extensions":declared,"stagingDirectory":staging});
    if !drafts.is_empty() {
        out["drafts"] = json!(drafts);
    }
    if record.is_none() && declared.is_empty() {
        out["note"] = json!("Already published with these files: nothing to change.");
    }
    if record.is_some() {
        let ids: Vec<String> = declared
            .iter()
            .filter(|c| c["action"] != "removed")
            .filter_map(|c| c["id"].as_str().map(str::to_owned))
            .collect();
        let (engine, services, view) = {
            let host = receipts
                .lock()
                .map_err(|_| Error::unavailable("headless host stopped"))?;
            (
                host.engine.clone(),
                host.services.clone(),
                host.view(&project_name).ok(),
            )
        };
        if let Some(services) = services
            && let Some(Ok(health)) = services.extension_ready_health(Some(&project_name), &ids)
        {
            out["health"] = health;
        } else {
            if let (Some(engine), Some(view)) = (engine, view) {
                let _ = engine.prepare_definitions(&project_name, view.document, view.revision);
            }
            if let Ok(health) = extensions.health() {
                out["health"] = json!(health);
            }
        }
    }
    if let Some(services) = interface_services {
        let _ = services.control_call(interface_project.as_deref(), "interfaceMod.refresh",
            &json!({"discardIfUnchanged":fresh_interface_baseline}));
    }
    Ok(out)
}

fn attach_workspace_metadata(
    result: &mut Value,
    root: &std::path::Path,
    staging: &std::path::Path,
    context: &str,
    has_project: bool,
    include_staging: bool,
    has_extensions: bool,
) {
    result["workspace"] = json!(root);
    result["artifactsDirectory"] = json!(root.join("artifacts"));
    if include_staging {
        result["stagingDirectory"] = json!(staging);
        result["apiPackDirectory"] = json!(root.join("api"));
        result["extensionGuide"] = json!(if has_extensions {
            "Use native controls and live theme tokens for new panels by default. Preserve open user panels across interface changes. Before authoring a new panel, call panel_begin with its title, placement and planned controls. Say where you put it. Send panel_build plan/commit events as you commit controls; after publishing send ready with the registered panelId, or cancel/error on failure. To change the app itself, read api/EXTENSIONS.md, write extensions only in stagingDirectory (folder name = manifest id) and call publish_extensions: it validates, compiles and loads them into the running app."
        } else {
            "Extension staging is inert: nothing here activates."
        });
    }
    result["situation"] = json!(if context == "app" && !has_project {
        "No project is open. Call create_project (or open_project), then edit with run_script and look with render_frames. For effect work, iterate with render_effect_lab from the first draft. It works without a project."
    } else {
        "api/pm.d.ts in the workspace has the full pm declarations for this project to read or search. finish_session commit:true keeps edits; false or disconnect attempts guarded rollback."
    });
}

/// Writes a capture's image to `dir` and puts its absolute `path` in the
/// capture's facts, so an agent opens the file rather than decoding base64;
/// a failed write says so in `pathError`.
fn keep_capture(dir: &std::path::Path, panel: &str, result: &mut Value) {
    use base64::Engine as _;
    let Some(items) = result.as_array_mut() else {
        return;
    };
    let Some(data) = items
        .iter()
        .find(|item| item["type"] == "image" && item["mimeType"] == "image/png")
        .and_then(|item| item["data"].as_str())
    else {
        return;
    };
    let name: String = panel
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    let path = dir.join(format!("{name}-{}.png", pm_kernel::new_id("cap")));
    let written = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&path, bytes))
                .map_err(|e| e.to_string())
        });
    let Some(text) = items.iter_mut().find(|item| item["type"] == "text") else {
        return;
    };
    let mut facts: Value = text["text"]
        .as_str()
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_else(|| json!({}));
    match written {
        Ok(()) => facts["path"] = json!(std::path::absolute(&path).unwrap_or(path)),
        Err(error) => facts["pathError"] = json!(format!("The capture was not saved as a file: {error}")),
    }
    text["text"] = Value::String(facts.to_string());
}

/// N4: retiring an agent workspace must preserve its authored files. Moving
/// within the explicit profile is atomic and never follows staged symlinks.
fn archive_workspace(root: &std::path::Path, commit: bool) -> Result<()> {
    let profile = root
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or_else(|| Error::invalid("Invalid run workspace"))?;
    let runs = profile.join("mcp-archives");
    std::fs::create_dir_all(&runs)?;
    let archive = runs.join(
        root.file_name()
            .ok_or_else(|| Error::invalid("Missing run identity"))?,
    );
    // Exclusive creation prevents overwriting an earlier archive on retry.
    std::fs::create_dir(&archive)?;
    if commit {
        std::fs::rename(root.join("extensions"), archive.join("extensions"))?;
    } else {
        std::fs::rename(root, archive.join("workspace"))?;
    }
    Ok(())
}

impl McpSession {
    fn run_artifacts_dir(&self) -> Option<PathBuf> {
        let session = self.active.as_ref()?;
        if let Some(root) = session.workspace.as_ref() {
            return Some(root.join("artifacts"));
        }
        let host = self.host.lock().ok()?;
        if let Some(token) = self.agent_token.as_deref()
            && let Some(dir) = host.agent_workspace.as_ref().and_then(|f| f(token))
        {
            return Some(dir.join("artifacts"));
        }
        Some(host.profile.join("mcp-runs").join(&session.run).join("artifacts"))
    }

    fn persist_panel_capture(&self, requested_panel: Option<&str>, mut result: Value) -> Value {
        let Some(captures_dir) = self.run_artifacts_dir().map(|dir| dir.join("captures")) else {
            return result;
        };
        let Some(items) = result.as_array_mut() else {
            return result;
        };
        let Some((data, ext)) = items.iter().find_map(|item| {
            if item["type"] != "image" {
                return None;
            }
            let data = item["data"].as_str()?;
            let ext = if item["mimeType"].as_str().is_some_and(|m| m.contains("jpeg")) {
                "jpg"
            } else {
                "png"
            };
            Some((data.to_owned(), ext))
        }) else {
            return result;
        };

        let text_idx = items
            .iter()
            .position(|item| item["type"] == "text" && item["text"].is_string());
        let mut facts = text_idx
            .and_then(|idx| items[idx]["text"].as_str())
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .filter(Value::is_object);

        let panel_name = facts
            .as_ref()
            .and_then(|f| f["panelId"].as_str())
            .or(requested_panel)
            .unwrap_or("panel")
            .to_string();
        let sanitized: String = panel_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let sanitized = sanitized.trim_matches('_');
        let sanitized = if sanitized.is_empty() {
            "panel"
        } else {
            sanitized
        };

        use base64::Engine as _;
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&data) else {
            return result;
        };
        if std::fs::create_dir_all(&captures_dir).is_err() {
            return result;
        }
        let id = pm_kernel::new_id("cap");
        let file_path = captures_dir.join(format!("capture_{sanitized}_{id}.{ext}"));
        if std::fs::write(&file_path, bytes).is_err() {
            return result;
        }
        let abs_path = if file_path.is_relative() {
            std::env::current_dir()
                .map(|cwd| cwd.join(&file_path))
                .unwrap_or(file_path)
        } else {
            file_path
        };

        if let (Some(idx), Some(mut obj)) = (text_idx, facts.take()) {
            obj["path"] = json!(abs_path);
            items[idx]["text"] = Value::String(obj.to_string());
        } else {
            items.insert(0, json!({ "type": "text", "text": json!({ "panelId": panel_name, "path": abs_path }).to_string() }));
        }
        result
    }
}

#[cfg(test)]
mod panel_capture_persistence {
    use super::*;

    #[test]
    fn saves_capture_png_and_injects_path_into_facts() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let exports = dir.path().join("exports");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(&exports).unwrap();
        let mut host = Automation::new(profile, exports).unwrap();
        host.surfaces = None;
        let mut session = McpSession::new(Arc::new(Mutex::new(host)));
        session.start(&json!({ "prompt": "capture", "context": "app" })).unwrap();

        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\n");
        let raw = json!([
            { "type": "text", "text": json!({ "panelId": "window", "image": { "width": 100, "height": 50 } }).to_string() },
            { "type": "image", "data": b64, "mimeType": "image/png" }
        ]);
        let persisted = session.persist_panel_capture(Some("window"), raw);
        let facts: Value = serde_json::from_str(persisted[0]["text"].as_str().unwrap()).unwrap();
        let path = PathBuf::from(facts["path"].as_str().expect("path in facts"));
        assert!(path.is_absolute());
        assert!(path.exists());
        assert!(path.to_string_lossy().contains("captures/capture_window_"));
        assert_eq!(std::fs::read(&path).unwrap(), b"\x89PNG\r\n\x1a\n");
    }
}

#[cfg(test)]
mod capture_files {
    use super::*;
    use base64::Engine as _;
    fn capture(bytes: &[u8]) -> Value {
        json!([
            {"type":"text","text":json!({"panelId":"window","image":{"width":2,"height":1}}).to_string()},
            {"type":"image","data":base64::engine::general_purpose::STANDARD.encode(bytes),"mimeType":"image/png"}
        ])
    }
    #[test]
    fn a_capture_is_written_to_the_run_artifacts_and_its_path_returned() {
        let dir = tempfile::tempdir().unwrap();
        let captures = dir.path().join("artifacts/captures");
        let mut result = capture(b"\x89PNG\r\n\x1a\n");
        keep_capture(&captures, "window", &mut result);
        let facts: Value = serde_json::from_str(result[0]["text"].as_str().unwrap()).unwrap();
        let path = std::path::PathBuf::from(facts["path"].as_str().expect("path"));
        assert!(path.is_absolute() && path.starts_with(&captures));
        assert_eq!(std::fs::read(&path).unwrap(), b"\x89PNG\r\n\x1a\n");
        assert_eq!(facts["panelId"], "window");
        assert_eq!(result[1]["type"], "image", "the image stays in the result");
    }
    #[test]
    fn a_capture_that_cannot_be_written_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("file");
        std::fs::write(&blocked, b"").unwrap();
        let mut result = capture(b"png");
        keep_capture(&blocked.join("captures"), "timeline", &mut result);
        let facts: Value = serde_json::from_str(result[0]["text"].as_str().unwrap()).unwrap();
        assert!(facts.get("path").is_none());
        assert!(facts["pathError"].as_str().unwrap().contains("not saved"));
    }
}
