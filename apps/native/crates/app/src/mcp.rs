//! App-owned MCP connections. Every tool runs through `McpSession` on an MCP
//! worker, against the app's actor. This layer adds the app's session fence.
use pm_agents::aero::Session;
use pm_kernel::{session::*, *};
pub use pm_mcp::app_host::{Host, Operation};
use pm_mcp::{Automation, Error, McpSession, Result, transport::ToolConnection};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
};

/// The session fence, taken as soon as no other transition holds it. An
/// open the Library already made for this window (a new tab's project)
/// waits its turn behind another tab's open, a recovery question, say,
/// rather than being dropped (PM-454).
pub(crate) async fn take_fence(host: &Host, executor: &gpui::BackgroundExecutor) -> Operation {
    loop {
        if let Some(operation) = host.try_operation() {
            return operation;
        }
        executor.timer(std::time::Duration::from_millis(50)).await;
    }
}

/// The app's own way to the agent's render path, for a still the person
/// selects (the composer's Select part of the screen).
static STILLS: std::sync::OnceLock<Arc<Mutex<Automation>>> = std::sync::OnceLock::new();
static COMPLETION_HOST: std::sync::OnceLock<Arc<Host>> = std::sync::OnceLock::new();
/// PNGs of `project`'s composition at each of `times`, in order, at most
/// `width` pixels wide, rendered as the agent's render_frames renders, off
/// the main thread. One render serves them all: the engine freezes the
/// project and opens each source once. Times the renderer would fold
/// together (the same frame) render one by one.
pub fn stills(project: &str, times: &[f64], width: u32) -> std::result::Result<Vec<Vec<u8>>, String> {
    use base64::Engine;
    let automation = STILLS.get().ok_or("Frame capture isn't ready yet.")?;
    let render = |times: &[f64]| {
        automation
            .lock()
            .map_err(|_| "Frame capture is unavailable.".to_owned())?
            .render(project, &serde_json::json!({"times": times, "width": width}))
            .map_err(|e| e.to_string())
    };
    let decode = |data: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())
    };
    let out = render(times)?;
    if out.images.len() == times.len() {
        return out.images.iter().map(|image| decode(&image.data)).collect();
    }
    times
        .iter()
        .map(|t| {
            let out = render(std::slice::from_ref(t))?;
            decode(&out.images.first().ok_or("The frame couldn't be rendered.")?.data)
        })
        .collect()
}

pub(crate) fn aero_launcher() -> pm_agents::aero::Launcher {
    pm_agents::aero::Launcher(Arc::new(|request, scope, token| {
        let host = STILLS.get().ok_or("Powermove's tool host is still starting.")?;
        let project = request.project.as_deref().ok_or("Open a project to use Aero.")?;
        pm_mcp::session::aero_tools::Tools::open(
            host.clone(), project, None, scope, request.access, Some(token),
        )
        .map(|tools| Box::new(Scripted(tools)) as Box<dyn pm_agents::aero::Session>)
        .map_err(|e| e.to_string())
    }))
}

/// Agent scripts running now (MCP `run_script`, Aero `script`), counted for
/// the viewer's agent glow (`agent_glow`).
pub mod agent_scripts {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    static STARTED: AtomicU64 = AtomicU64::new(0);

    /// Agent scripts running now, and how many have started so far.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Scripts {
        pub running: usize,
        pub generation: u64,
    }
    pub fn scripts() -> Scripts {
        Scripts {
            running: RUNNING.load(Ordering::Acquire),
            generation: STARTED.load(Ordering::Acquire),
        }
    }

    /// Held for as long as an agent's script runs.
    pub struct Running(());
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.fetch_sub(1, Ordering::AcqRel);
        }
    }
    /// An agent script starts (MCP `run_script`, Aero `script` `run`).
    pub fn script() -> Running {
        STARTED.fetch_add(1, Ordering::AcqRel);
        RUNNING.fetch_add(1, Ordering::AcqRel);
        Running(())
    }
    /// Aero names its script tool `script`, run by `op: "run"`.
    pub fn is_aero_script(tool: &str, input: &str) -> bool {
        tool == "script"
            && serde_json::from_str::<serde_json::Value>(input).is_ok_and(|v| v["op"] == "run")
    }
}

/// Aero's tools, with its `script` runs counted for the viewer's agent glow.
struct Scripted(pm_mcp::session::aero_tools::Tools);
impl pm_agents::aero::Session for Scripted {
    fn context(&mut self) -> std::result::Result<Value, String> {
        Session::context(&mut self.0)
    }
    fn call(
        &mut self,
        tool: &str,
        input: &str,
        approve: &mut dyn FnMut(&str) -> bool,
    ) -> std::result::Result<pm_agents::aero::ToolResult, String> {
        let _running =
            agent_scripts::is_aero_script(tool, input).then(agent_scripts::script);
        Session::call(&mut self.0, tool, input, approve)
    }
    fn failures(&mut self) -> Vec<pm_agents::aero::Failure> {
        Session::failures(&mut self.0)
    }
    fn finish(&mut self) -> std::result::Result<(), String> {
        Session::finish(&mut self.0)
    }
    fn halt(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        Session::halt(&mut self.0, flag)
    }
    fn is_paused(&self) -> bool {
        Session::is_paused(&self.0)
    }
    fn begin(&mut self) {
        Session::begin(&mut self.0)
    }
    fn routed(&self, tool: &str, input: &str) -> Option<String> {
        Session::routed(&self.0, tool, input)
    }
    fn label(&self, tool: &str, input: &str) -> Option<String> {
        Session::label(&self.0, tool, input)
    }
}

/// The tool host shared by every connection to this app.
#[derive(Clone)]
pub struct Tools {
    pub host: Arc<Host>,
    pub automation: Arc<Mutex<Automation>>,
}
impl Tools {
    /// Lets `still` render through this host (once, at startup).
    pub fn keep_for_stills(&self) {
        let _ = STILLS.set(self.automation.clone());
        let _ = COMPLETION_HOST.set(self.host.clone());
    }
    pub fn new(host: Arc<Host>, exports: PathBuf) -> Self {
        let mut automation = Automation::attached(host.clone(), exports);
        automation.services = Some(Arc::new(crate::mcp_services::LiveBridgeServices));
        Self {
            automation: Arc::new(Mutex::new(automation)),
            host,
        }
    }
    pub fn connect(&self) -> Connection {
        Connection {
            host: self.host.clone(),
            session: McpSession::new(self.automation.clone()),
        }
    }
}
pub struct Connection {
    host: Arc<Host>,
    session: McpSession,
}
impl Connection {
    fn admit(&self, name: &str, args: &Value, wait: bool) -> Result<Option<Operation>> {
        let active = self.session.active_project();
        admit_for(&self.host, name, args, active, wait)
    }
    #[cfg(test)]
    pub fn dispatch(&mut self, name: &str, args: &Value) -> Result<Value> {
        let _operation = self.admit(name, args, false)?;
        self.session.dispatch(name, args)
    }
}
/// Resolves the recovery target for `name` using the exact same project routing
/// that `McpSession::dispatch` uses, so an ignored `projectId` argument can
/// never bypass a recovering key window.
/// - `None`: tool never touches a recovering project (`list_projects`, Store reads,
///   `create_project`, `manage_project(list|create)`).
/// - `Some(Some(project_id))`: check whether `project_id` is recovering.
/// - `Some(None)`: check whether the active target window itself is recovering.
fn recovery_target<'a>(
    name: &str,
    args: &'a Value,
    active_project: Option<&'a str>,
) -> Option<Option<&'a str>> {
    match name {
        "list_projects" | "store_search" | "store_extension" | "store_source" | "create_project" => {
            None
        }
        "open_project" => Some(args.get("projectId").and_then(Value::as_str)),
        "manage_project" => match args.get("operation").and_then(Value::as_str) {
            Some("list" | "create") => None,
            _ => Some(
                args.get("projectId")
                    .and_then(Value::as_str)
                    .or(active_project),
            ),
        },
        // `start_session` and all session-bound tools ignore `args["projectId"]`:
        // they route strictly to the pinned active project or active target window.
        _ => Some(active_project),
    }
}

/// UI open/close and session-changing MCP requests take the exclusive
/// fence; inspection, capture, panel, and render tools take a shared fence
/// so parallel agent calls and subagents never reject each other with
/// "A project operation is in progress". `run_script` takes none itself:
/// each of its calls is admitted here as a direct call is, so opening or
/// closing a project waits for one call, never for the whole script.
fn admit_for(
    host: &Host,
    name: &str,
    args: &Value,
    active_project: Option<&str>,
    wait: bool,
) -> Result<Option<Operation>> {
    const UNFENCED: [&str; 17] = [
        "run_script",
        "export_video",
        "apply_commands",
        "edit_layer_strips",
        "edit_video",
        "edit_3d",
        "list_projects",
        "store_search",
        "store_extension",
        "store_source",
        "library_sync",
        "project_history",
        "pull_project",
        "push_project",
        "list_workspaces",
        "restore_version",
        "ask_person",
    ];
    const EXCLUSIVE: [&str; 4] = [
        "open_project",
        "create_project",
        "manage_project",
        "save_project",
    ];
    let target = recovery_target(name, args, active_project);
    let check_recovery = || -> Result<()> {
        if let Some(project) = target
            && let Some(err) = host.recovering_error_for(project)
        {
            return Err(err);
        }
        Ok(())
    };
    check_recovery()?;
    let acquire = || {
        if EXCLUSIVE.contains(&name) {
            let op = host.try_operation();
            if op.is_some() {
                host.exclusive_for(name);
            }
            op
        } else {
            host.try_shared_operation()
        }
    };
    // Finishing waits out a save or an open another call is making (w237:
    // two finish_session calls failed while a parallel save wrote for 5-7 s).
    let patience = if name == "finish_session" { 120 } else { 2 };
    let operation = if UNFENCED.contains(&name) {
        None
    } else if let Some(op) = acquire() {
        Some(op)
    } else if wait && !host.closing.load(Ordering::Acquire) && !host.is_awaiting_recovery() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(patience);
        let mut acquired = None;
        while std::time::Instant::now() < deadline {
            if host.closing.load(Ordering::Acquire) || host.is_awaiting_recovery() {
                break;
            }
            check_recovery()?;
            std::thread::sleep(std::time::Duration::from_millis(25));
            if let Some(op) = acquire() {
                acquired = Some(op);
                break;
            }
        }
        Some(acquired.ok_or_else(|| host.fenced())?)
    } else {
        Some(acquire().ok_or_else(|| host.fenced())?)
    };
    // Re-check after acquiring the fence to close any TOCTOU window where the
    // target project entered recovery while this caller waited for `Operation`.
    check_recovery()?;
    if host.closing.load(Ordering::Acquire) {
        return Err(Error::conflict(
            "The app is closing. Finish or cancel the close first.",
        ));
    }
    Ok(operation)
}
impl ToolConnection for Connection {
    fn bind_agent_run(&mut self, run: &str) {
        self.session.set_agent_run(run);
    }
    fn bind_client(&mut self, name: &str, version: &str) {
        self.session.set_client(name, version);
    }
    fn instructions(&self) -> Option<String> {
        self.session.client_instructions()
    }
    fn list(&mut self) -> Result<Value> {
        Ok(self.session.tools())
    }
    fn invoke(&mut self, name: &str, args: Value) -> Result<Value> {
        if name != "finish_session" {
            self.session.wait_for_pause()?;
        }
        if name == pm_mcp::script::TOOL {
            let _running = agent_scripts::script();
            let host = self.host.clone();
            return Ok(self.session.call_script_with(&args, |session, name, args| {
                let _operation =
                    admit_for(&host, name, &args, session.active_project(), true)?;
                session.script_call(name, args)
            }));
        }
        Ok(match self.admit(name, &args, true) {
            Ok(_operation) => self.session.call(name, args),
            Err(error) => pm_mcp::failure(error),
        })
    }
    fn set_progress(&mut self, sink: Option<Box<dyn FnMut(Value) + Send>>) {
        ToolConnection::set_progress(&mut self.session, sink);
    }
    fn lost_flag(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        Some(self.session.connection_lost())
    }
    fn disconnect(&mut self) -> Result<()> {
        self.session.close()
    }
}

fn lock_holder_pid(profile: &std::path::Path) -> Option<u64> {
    let bytes = std::fs::read(profile.join("store/library.lock")).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value["pid"].as_u64().filter(|pid| *pid > 0)
}

pub fn attach(kernel: &KernelHandle, profile: &std::path::Path) -> anyhow::Result<()> {
    match kernel
        .shell(ShellCall::AttachLibrary {
            profile: profile.to_owned(),
            format: pm_kernel::persistence::DiskFormat::V1_2,
            electron_profile: None,
        })
        .wait()
    {
        Some(Ok(ShellReply::Library(pm_kernel::locks::OpenDecision::Writable))) => Ok(()),
        Some(Ok(ShellReply::Library(pm_kernel::locks::OpenDecision::AsCopy(
            pm_kernel::locks::CopyReason::Locked,
        )))) => match lock_holder_pid(profile) {
            Some(pid) => anyhow::bail!(
                "The library is currently open in another Powermove process (PID {pid})."
            ),
            None => anyhow::bail!("The library is currently open in another Powermove process."),
        },
        other => anyhow::bail!("Cannot attach isolated native library: {other:?}"),
    }
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;

/// Host-owned run completion and result actions, on the panel worker.
pub fn completion(
    operation: &str,
    project: &str,
    run: &str,
    payload: &Value,
) -> std::result::Result<Value, String> {
    completion_on(
        COMPLETION_HOST
            .get()
            .ok_or("Completion host is not ready")?,
        STILLS.get().ok_or("Completion host is not ready")?,
        operation,
        project,
        run,
        payload,
    )
}
fn completion_on(
    host: &Host,
    automation: &Mutex<Automation>,
    operation: &str,
    project: &str,
    run: &str,
    payload: &Value,
) -> std::result::Result<Value, String> {
    // MCP thread/delegation calls already hold this lease. Read-only checks
    // and private receipt bookkeeping must not reacquire it recursively.
    let _operation = if matches!(operation, "apply" | "undo") {
        Some(
            host.try_operation()
                .ok_or("The project is changing. Try this action again.")?,
        )
    } else if operation == "openPanel" {
        Some(
            host.try_shared_operation()
                .ok_or("The project is changing. Try this action again.")?,
        )
    } else {
        None
    };
    automation
        .lock()
        .map_err(|_| "Completion host stopped")?
        .completion_action(operation, project, run, payload)
        .map_err(|e| e.to_string())
}
