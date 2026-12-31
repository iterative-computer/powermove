//! App-owned MCP connections. Every tool runs through `McpSession` on an MCP
//! worker, against the app's actor. This layer adds the app's session fence.
use pm_kernel::{session::*, *};
pub use pm_mcp::app_host::{Host, Operation};
use pm_mcp::{Automation, Error, McpSession, Result, transport::ToolConnection};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError, atomic::Ordering},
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

/// The running app's tool host, for Aero's runs and completion checks.
static AUTOMATION: std::sync::OnceLock<Arc<Mutex<Automation>>> = std::sync::OnceLock::new();
static EXPORTS: std::sync::OnceLock<Arc<pm_exports::Service>> = std::sync::OnceLock::new();
/// The export service extensions use, once the engine is connected. It never
/// waits for an agent's call.
pub(crate) fn exports() -> Option<Arc<pm_exports::Service>> {
    EXPORTS.get().cloned()
}
static COMPLETION_HOST: std::sync::OnceLock<Arc<Host>> = std::sync::OnceLock::new();
pub(crate) fn aero_launcher() -> pm_agents::aero::Launcher {
    pm_agents::aero::Launcher(Arc::new(|request, scope, token| {
        let host = AUTOMATION.get().ok_or("Powermove's tool host is still starting.")?;
        let project = request.project.as_deref().ok_or("Open a project to use Aero.")?;
        pm_mcp::session::aero_tools::Tools::open(
            host.clone(), project, None, scope, request.access, Some(token),
        )
        .map(|tools| {
            let during = || -> Box<dyn std::any::Any> { Box::new(agent_scripts::script()) };
            let tools = pm_mcp::session::aero_tools::LiveTools::new(tools, token, during);
            Box::new(tools) as Box<dyn pm_agents::aero::Session>
        })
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
}

/// Has the tools ask who calls: only tokens this process issued to its
/// provider runs resolve, each to what its run may do.
pub(crate) fn resolve_runs(automation: &mut Automation) {
    use pm_agents::{Access, launch::grants};
    automation.agent_workspace = Some(Arc::new(grants::workspace));
    automation.agent_grants = Some(Arc::new(|token: &str| {
        grants::resolve(token).map(|(run, access)| {
            let access = match access {
                Access::Editor => "editor",
                Access::Project | Access::Computer => "project",
                Access::Held => pm_mcp::held::ACCESS,
            };
            (run, access.to_owned())
        })
    }));
    automation.agent_projects = Some(Arc::new(grants::project));
    automation.agent_asked = Some(Arc::new(grants::asked));
}

/// The tool host shared by every connection to this app.
#[derive(Clone)]
pub struct Tools {
    pub host: Arc<Host>,
    pub automation: Arc<Mutex<Automation>>,
    /// Set as the engine connects: until then nothing can render.
    pub exports: Arc<std::sync::OnceLock<Arc<pm_exports::Service>>>,
}
impl Tools {
    /// Aero and completion checks work through this host (once, at startup).
    pub fn keep(&self) {
        let _ = AUTOMATION.set(self.automation.clone());
        let _ = COMPLETION_HOST.set(self.host.clone());
        if let Some(exports) = self.exports.get() {
            let _ = EXPORTS.set(exports.clone());
        }
    }
    pub fn new(host: Arc<Host>, exports: PathBuf) -> Self {
        let mut automation = Automation::attached(host.clone(), exports);
        automation.services = Some(Arc::new(crate::mcp_services::LiveBridgeServices));
        Self {
            automation: Arc::new(Mutex::new(automation)),
            exports: Default::default(),
            host,
        }
    }
    pub fn connect(&self) -> Connection {
        let session = McpSession::new(self.automation.clone());
        Connection {
            host: self.host.clone(),
            lost: session.connection_lost(),
            session: Arc::new(Mutex::new(session)),
            slot: Default::default(),
            progress: None,
            listening: None,
        }
    }
}
pub struct Connection {
    host: Arc<Host>,
    session: Arc<Mutex<McpSession>>,
    lost: Arc<std::sync::atomic::AtomicBool>,
    /// The script the run's model is writing now, if it runs already.
    slot: pm_mcp::live::Slot,
    progress: Option<Box<dyn FnMut(Value) + Send>>,
    listening: Option<pm_agents::live::Listening>,
}
impl Connection {
    /// The session, once no script the model is writing holds it.
    fn session(&self) -> MutexGuard<'_, McpSession> {
        self.slot.stop();
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }
    #[cfg(test)]
    pub fn dispatch(&mut self, name: &str, args: &Value) -> Result<Value> {
        let mut session = self.session();
        let _operation = admit_for(&self.host, name, args, session.active_project(), false)?;
        session.dispatch(name, args)
    }
}
/// One of a script's calls, admitted as a direct call is.
fn script_call(host: &Host, session: &mut McpSession, name: &str, args: Value) -> Result<Value> {
    let _operation = admit_for(host, name, &args, session.active_project(), true)?;
    session.script_call(name, args)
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
    const UNFENCED: [&str; 19] = [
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
        "change_branch",
        "name_version",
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
    fn bind_agent_run(&mut self, token: &str) {
        self.session().set_agent_run(token);
        if !pm_agents::launch::grants::resolve(token)
            .is_some_and(|(_, access)| access != pm_agents::Access::Editor)
        {
            return;
        }
        let (host, slot) = (self.host.clone(), self.slot.clone());
        let session = Arc::downgrade(&self.session);
        self.listening = Some(pm_agents::live::listen(token, Arc::new(move |call, json| {
            let Some(session) = session.upgrade() else { return };
            let host = host.clone();
            slot.written(call, json, move |script| {
                let mut session = session.lock().unwrap_or_else(PoisonError::into_inner);
                let _running = agent_scripts::script();
                session
                    .call_live_script(script, |session, name, args| {
                        script_call(&host, session, name, args)
                    })
                    .map(Ok)
            });
        })));
    }
    fn bind_client(&mut self, name: &str, version: &str) {
        self.session().set_client(name, version);
    }
    fn instructions(&self) -> Option<String> {
        self.session().client_instructions()
    }
    fn list(&mut self) -> Result<Value> {
        Ok(self.session().tools())
    }
    fn invoke(&mut self, name: &str, args: Value) -> Result<Value> {
        let script = name == pm_mcp::script::TOOL;
        // Nobody is asked here: a script's calls carry their own checks.
        if script && let Some(ran) = self.slot.adopt(&args, &mut self.progress, &mut |_| false) {
            return ran;
        }
        let progress = self.progress.take();
        let mut session = self.session();
        ToolConnection::set_progress(&mut *session, progress);
        if name != "finish_session" {
            session.wait_for_pause()?;
        }
        if script {
            let _running = agent_scripts::script();
            return Ok(session.call_script_with(&args, |session, name, args| {
                script_call(&self.host, session, name, args)
            }));
        }
        Ok(match admit_for(&self.host, name, &args, session.active_project(), true) {
            Ok(_operation) => session.call(name, args),
            Err(error) => pm_mcp::failure(error),
        })
    }
    fn set_progress(&mut self, sink: Option<Box<dyn FnMut(Value) + Send>>) {
        if sink.is_none() {
            ToolConnection::set_progress(&mut *self.session(), None);
        }
        self.progress = sink;
    }
    fn lost_flag(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        Some(self.lost.clone())
    }
    fn disconnect(&mut self) -> Result<()> {
        self.listening = None;
        self.session().close()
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
        AUTOMATION.get().ok_or("Completion host is not ready")?,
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
