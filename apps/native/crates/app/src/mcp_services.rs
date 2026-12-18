//! Production hosts behind MCP's service traits. Everything here runs on MCP or
//! export workers. Exports and frames use the same child job as the Export panel.
use crate::mcp::Tools;
use crate::raster_overrides::OverrideWindows;
use anyhow::{Context, Result as AnyResult};
use pm_engine_service::jobs::{ExportHandle, ExportRequest, JobSession};
use pm_kernel::media_archive::Archive;
use pm_kernel::{KernelHandle, Published};
use pm_mcp::{
    CaptureRequest, EngineHook, Error, Result,
    export_jobs::Progress,
    media::{MediaRegistry, MediaState},
    media_tools::{
        FrameRequest, MediaSource, Probe, SheetOutput, SheetPlan, SheetRequest, Stop, Waveform,
        WaveformRequest,
    },
    services::{
        ExportChild, FrozenProject, Image, ImportedMedia, McpServices, MediaImport, MediaImporter,
        MediaRequest, ThreadArchive, VideoExportRequest,
    },
    transport::ToolConnection,
};
use pm_model::json::to_canonical_string;
use pm_protocol::{
    color::{OutputColor, Precision},
    common::{FrameRate, SessionId, Size, TickRange, Ticks},
    priority::{AlphaOutput, ExportFormat, ExportSettings, JobSpec, JobState, QualityTier},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

type Resources = Arc<pm_engine_service::resources::ResourceSnapshot>;
/// Each open document's extension definitions (its window's), for the
/// captures and exports agents start; a request copies them when it starts.
static RESOURCES: Mutex<Option<HashMap<u64, Resources>>> = Mutex::new(None);
static SETTLED: std::sync::Condvar = std::sync::Condvar::new();
/// How long a capture or export waits for its window's extensions to load
/// before it goes ahead with what is registered (and says what is missing).
const EXTENSIONS_WAIT: Duration = Duration::from_secs(120);
/// Document `doc_id`'s window definitions (none: no window publication).
pub(crate) fn set_resources(doc_id: u64, resources: Option<Resources>) {
    let mut all = RESOURCES.lock().unwrap();
    let all = all.get_or_insert_with(HashMap::new);
    match resources {
        Some(resources) => all.insert(doc_id, resources),
        None => all.remove(&doc_id),
    };
    SETTLED.notify_all();
    if !all.contains_key(&doc_id) {
        NATIVE_ADMISSION.lock().unwrap().remove(&doc_id);
        NATIVE_CHANGED.notify_all();
    }
}
#[derive(Default)]
struct NativeProgress {
    identity: Arc<()>,
    revision: u64,
    loads: usize,
}
static NATIVE_ADMISSION: Mutex<std::collections::BTreeMap<u64, NativeProgress>> =
    Mutex::new(std::collections::BTreeMap::new());
static NATIVE_CHANGED: std::sync::Condvar = std::sync::Condvar::new();
pub(crate) struct NativeLoad {
    document: u64,
    identity: Arc<()>,
}
impl Drop for NativeLoad {
    fn drop(&mut self) {
        if let Some(progress) = NATIVE_ADMISSION.lock().unwrap().get_mut(&self.document)
            && Arc::ptr_eq(&progress.identity, &self.identity)
        {
            progress.loads = progress.loads.saturating_sub(1);
        }
        NATIVE_CHANGED.notify_all();
    }
}
pub(crate) fn begin_native_load(document: u64) -> NativeLoad {
    let mut all = NATIVE_ADMISSION.lock().unwrap();
    let progress = all.entry(document).or_default();
    progress.loads += 1;
    NativeLoad {
        document,
        identity: progress.identity.clone(),
    }
}
pub(crate) fn admit_native(document: u64, revision: u64) {
    NATIVE_ADMISSION
        .lock()
        .unwrap()
        .entry(document)
        .or_default()
        .revision = revision;
    NATIVE_CHANGED.notify_all();
}
fn native_ready(
    document: u64,
    revision: u64,
    wanted: bool,
    stop: &(dyn Fn() -> bool + Sync),
) -> AnyResult<()> {
    let deadline = Instant::now() + EXTENSIONS_WAIT;
    let mut all = NATIVE_ADMISSION.lock().unwrap();
    if !wanted && !all.contains_key(&document) {
        return Ok(());
    }
    loop {
        if stop() {
            return Err(anyhow::anyhow!(CAPTURE_STOPPED));
        }
        if all
            .get(&document)
            .is_some_and(|p| p.revision >= revision && p.loads == 0)
        {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(anyhow::anyhow!("Native extensions did not finish loading"));
        }
        all = NATIVE_CHANGED
            .wait_timeout(all, left.min(STOP_POLL))
            .unwrap()
            .0;
    }
}
/// The definitions some open window's extensions have settled on: the
/// profile's installed extensions, as any project open nowhere would load.
fn settled_resources(allowed: impl Fn(u64) -> bool) -> Option<Resources> {
    RESOURCES
        .lock()
        .unwrap()
        .as_ref()?
        .iter()
        .find(|(id, resources)| !resources.pending && allowed(**id))
        .map(|(_, resources)| resources.clone())
}
/// The wait for a document's extensions was stopped by who asked (a
/// cancelled export, a stopped capture).
#[derive(Debug, PartialEq)]
struct Stopped;
/// How often a waiting capture or export looks at its stop.
const STOP_POLL: Duration = Duration::from_millis(50);
/// Document `doc_id`'s definitions once its extensions have loaded: an
/// effect still loading is never exported or captured as not installed.
/// `wait: false` (an extension's own capture, which its realm may be loading
/// for) takes them as they are. A wait ends as soon as `stop` says so (the
/// person cancelled the export, the capture's task was stopped), not when
/// the extensions settle or the wait runs out.
fn resources_of(
    doc_id: u64,
    wait: bool,
    stop: &(dyn Fn() -> bool + Sync),
) -> std::result::Result<Option<Resources>, Stopped> {
    let deadline = Instant::now() + EXTENSIONS_WAIT;
    let mut all = RESOURCES.lock().unwrap();
    loop {
        let Some(resources) = all.as_ref().and_then(|all| all.get(&doc_id).cloned()) else {
            return Ok(None);
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if !wait || !resources.pending || left.is_zero() {
            return Ok(Some(resources));
        }
        if stop() {
            return Err(Stopped);
        }
        all = SETTLED.wait_timeout(all, left.min(STOP_POLL)).unwrap().0;
    }
}
/// A capture draws a missing effect bypassed, as the viewer does, but never
/// one its window's extensions may still register: past the wait it fails
/// saying the effect is still loading instead of showing the frame without it.
fn bypasses_missing(
    look: bool,
    resources: &pm_engine_service::resources::ResourceSnapshot,
) -> bool {
    look && !resources.pending
}
/// Install the production engine hosts. Call on a worker before serving.
pub fn connect_engine(
    tools: &Tools,
    activity: pm_engine_service::jobs::Activity,
    overrides: OverrideWindows,
) -> AnyResult<Arc<EngineJobs>> {
    connect_engine_with_executable(tools, activity, overrides, std::env::current_exe()?)
}

/// Shared service wiring for the app and an isolated engine-worker fixture.
pub(crate) fn connect_engine_with_executable(
    tools: &Tools,
    activity: pm_engine_service::jobs::Activity,
    overrides: OverrideWindows,
    executable: PathBuf,
) -> AnyResult<Arc<EngineJobs>> {
    let jobs = EngineJobs::new(
        tools.host.kernel.clone(),
        executable,
        activity,
        tools.host.profile.clone(),
        overrides,
    );
    let _ = jobs.app_host.set(Arc::downgrade(&tools.host));
    let mut automation = tools.automation.lock().unwrap();
    automation.export_child = jobs.clone();
    automation.media_importer = Some(jobs.clone());
    automation.speech = Some(crate::agent_speech::AgentSpeech::new(
        tools.host.kernel.clone(),
        tools.host.profile.clone(),
    ));
    automation.media_registry = Some(jobs.clone());
    automation.threads = Some(jobs.clone());
    automation.engine = Some(jobs.clone());
    let extensions = crate::extension_authoring::AppExtensions::new(tools.host.profile.clone());
    // Before any window scans: finish or undo a promotion a crash interrupted.
    if let Err(error) = pm_mcp::extensions::recover_all(&extensions) {
        eprintln!("Extension change recovery failed: {error}");
    }
    // Forks of built-in panels follow the shipped built-ins quietly: only a
    // launch after an update that changed one does any work, and only a clean
    // merge that builds replaces the fork (no prompt either way).
    {
        let profile = tools.host.profile.clone();
        std::thread::spawn(move || {
            let extensions = crate::extension_authoring::AppExtensions::new(profile);
            match pm_mcp::extensions::follow_shipped(&extensions) {
                Ok(outcomes) => {
                    for outcome in outcomes {
                        eprintln!("Fork follows the shipped built-in: {outcome}");
                    }
                }
                Err(error) => eprintln!("Following the shipped built-ins failed: {error}"),
            }
        });
    }
    // Then every extension's history: first versions, then the person's saves.
    crate::extension_history::start(tools.host.profile.clone());
    automation.extensions = Some(Arc::new(extensions));
    automation.store_reads = Some(Arc::new(StoreHttp));
    automation.services = Some(jobs.clone());
    Ok(jobs)
}

/// Live GPUI bridge delegate for `pm_mcp::services::McpServices` when running inside the app.
pub(crate) struct LiveBridgeServices;

impl McpServices for LiveBridgeServices {
    fn control_call(
        &self,
        project: Option<&str>,
        op: &str,
        args: &serde_json::Value,
    ) -> Option<Result<serde_json::Value>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| bridge.control_call(project, op, args))
    }

    fn capture_ui_snapshot(&self, project: Option<&str>) -> Option<Result<serde_json::Value>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| bridge.capture_ui_snapshot(project))
    }

    fn record_ui_history(&self, project: Option<&str>, before: &serde_json::Value, after: &serde_json::Value) -> Option<Result<()>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| {
            bridge.control_call(project, "ui.history.record", &serde_json::json!({"before":before,"after":after}))
                .map(|result|result.map(|_| ()))
        })
    }

    fn restore_ui_snapshot(
        &self,
        project: Option<&str>,
        snapshot: &serde_json::Value,
    ) -> Option<Result<()>> {
        crate::panel_bridge::live_bridge()
            .and_then(|bridge| bridge.restore_ui_snapshot(project, snapshot))
    }
}

impl McpServices for EngineJobs {
    fn control_call(
        &self,
        project: Option<&str>,
        op: &str,
        args: &serde_json::Value,
    ) -> Option<Result<serde_json::Value>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| bridge.control_call(project, op, args))
    }

    fn capture_ui_snapshot(&self, project: Option<&str>) -> Option<Result<serde_json::Value>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| bridge.capture_ui_snapshot(project))
    }

    fn record_ui_history(&self, project: Option<&str>, before: &serde_json::Value, after: &serde_json::Value) -> Option<Result<()>> {
        crate::panel_bridge::live_bridge().and_then(|bridge| {
            bridge.control_call(project, "ui.history.record", &serde_json::json!({"before":before,"after":after}))
                .map(|result|result.map(|_| ()))
        })
    }

    fn restore_ui_snapshot(
        &self,
        project: Option<&str>,
        snapshot: &serde_json::Value,
    ) -> Option<Result<()>> {
        crate::panel_bridge::live_bridge()
            .and_then(|bridge| bridge.restore_ui_snapshot(project, snapshot))
    }

    fn extension_ready_health(
        &self,
        project: Option<&str>,
        ids: &[String],
    ) -> Option<Result<serde_json::Value>> {
        let project_name = project?;
        let published = self.kernel.published(project_name)?;
        let _ = self.resources(&published, true, &|| false);
        let live_diag = crate::panel_bridge::live_bridge()
            .and_then(|bridge| bridge.extension_ready_health(Some(project_name), ids))
            .and_then(std::result::Result::ok);
        let roots = crate::extensions::roots(&self.profile);
        let Ok(mut rows) = pm_compat_runner::host::extension_health(&roots, Duration::from_secs(10))
        else {
            return None;
        };
        if let Some(diag) = live_diag {
            for row in &mut rows {
                let id_matches = row
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|id| ids.iter().any(|target| target == id));
                if id_matches {
                    if let Some(obj) = row.as_object_mut() {
                        obj.insert("nativeDiagnostics".to_string(), diag.clone());
                    }
                }
            }
        }
        Some(Ok(serde_json::Value::Array(rows)))
    }
}
/// The Store's public read routes over the system HTTP stack, for
/// `store_search`, `store_extension` and `store_source` (runs on MCP workers).
struct StoreHttp;
impl pm_mcp::store::StoreRead for StoreHttp {
    fn get(&self, request: pm_mcp::store::Request) -> Result<pm_mcp::store::Response> {
        let failed = |message: &str| Error {
            code: "store_error".into(),
            message: message.into(),
            backing: Some("native Store transport".into()),
        };
        let origin = url::Url::parse(pm_compat_runner::store_install::origin())
            .map_err(|_| Error::invalid("Invalid Store origin"))?;
        let mut url = origin
            .join(&request.path)
            .map_err(|_| Error::invalid("Invalid Store route"))?;
        if !request.path.starts_with("/v1/store/")
            || request.path.contains(['?', '#'])
            || url.origin() != origin.origin()
            || request.max_bytes > pm_mcp::store::JSON_LIMIT
        {
            return Err(Error::invalid("Invalid native Store read request"));
        }
        if !request.query.is_empty() {
            url.query_pairs_mut().extend_pairs(request.query);
        }
        // Never leaves the Store's origin, even by redirect. Transport errors
        // can carry hosts and system detail: none crosses MCP.
        let response = pm_compat_runner::net::get_within(
            pm_compat_runner::store_install::origin(),
            url.as_str(),
            request.max_bytes,
            30,
        )
        .map_err(|e| match e {
            pm_runtime_v8::Error::Host(m) if m.contains("sent elsewhere") => {
                failed("The Store redirected the read to another origin")
            }
            _ => failed("The Store didn't answer. Check the connection and try again."),
        })?;
        Ok(pm_mcp::store::Response {
            status: response.status,
            body: response.body,
        })
    }
}
struct HeadlessRuntime {
    actor: pm_kernel::KernelActor,
    tools: Tools,
    connection: crate::mcp::Connection,
}
impl HeadlessRuntime {
    fn shutdown(mut self, drain_exports: bool) -> Result<()> {
        let _ = self.connection.disconnect();
        let drained = if drain_exports {
            let export_jobs = self.tools.automation.lock().unwrap().export_jobs.clone();
            export_jobs.drain(export_jobs.limit)
        } else {
            Ok(())
        };
        let closed = self.tools.automation.lock().unwrap().close_headless();
        self.actor.shutdown();
        drained.and(closed)
    }
}

enum HeadlessMode {
    Idle,
    Proxy(pm_mcp::transport::Bridge),
    Headless(HeadlessRuntime),
    HandedOff,
}

struct HeadlessHandoff {
    mode: Arc<Mutex<HeadlessMode>>,
    export_jobs: Arc<pm_mcp::export_jobs::ExportJobs>,
}
impl pm_mcp::transport::HandoffHandler for HeadlessHandoff {
    fn check(&self) -> Result<()> {
        if self.export_jobs.has_running() {
            return Err(Error::invalid(
                "Powermove MCP is finishing a background export; try again once it completes.",
            ));
        }
        Ok(())
    }

    fn release(&self) -> Result<()> {
        let mut mode = self.mode.lock().unwrap_or_else(|e| e.into_inner());
        match std::mem::replace(&mut *mode, HeadlessMode::HandedOff) {
            HeadlessMode::Headless(runtime) => runtime.shutdown(false),
            other => {
                *mode = other;
                Ok(())
            }
        }
    }
}

fn wait_for_running_host(profile: &Path, timeout: Duration) -> Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        if pm_mcp::transport::has_running_host(profile)? {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

struct AdaptiveSession {
    profile: PathBuf,
    exports: PathBuf,
    agent_run: Option<String>,
    /// The client's name and version (`initialize`), handed to each host
    /// this session attaches to.
    client: Option<(String, String)>,
    fonts: pm_render::text::host::RenderFonts,
    mode: Arc<Mutex<HeadlessMode>>,
    /// Kept on the stdio thread (never dropped inside a LoopbackServer handoff
    /// thread) so `LoopbackServer::shutdown()` can join cleanly on EOF.
    owned_servers: Vec<pm_mcp::transport::LoopbackServer>,
}

impl AdaptiveSession {
    fn new(
        profile: PathBuf,
        exports: PathBuf,
        agent_run: Option<String>,
        fonts: pm_render::text::host::RenderFonts,
    ) -> Self {
        Self {
            profile,
            exports,
            agent_run,
            client: None,
            fonts,
            mode: Arc::new(Mutex::new(HeadlessMode::Idle)),
            owned_servers: Vec::new(),
        }
    }

    fn start_headless(
        &self,
        launch: Option<PathBuf>,
    ) -> anyhow::Result<(HeadlessRuntime, pm_mcp::transport::LoopbackServer)> {
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig {
            journal_root: Some(self.profile.join("journals")),
            backup_root: Some(self.profile.join("backups")),
            write_coordinator: Some(crate::file_coordination::system()),
            trash: Some(crate::file_coordination::trash()),
            text: Some(crate::text_host::text_host(&self.fonts)),
            ..Default::default()
        });
        let init = (|| -> anyhow::Result<(Tools, pm_mcp::transport::LoopbackServer)> {
            let host = crate::mcp::Host::new(actor.handle(), self.profile.clone());
            crate::mcp::attach(&host.kernel, &self.profile)?;
            if let Some(path) = launch {
                host.open(
                    crate::session::stable_id(&path),
                    pm_kernel::session::SessionSource::File(path),
                )?;
            }
            let tools = Tools::new(host, self.exports.clone());
            let jobs = connect_engine(&tools, Default::default(), Default::default())?;
            // Start the opened project's extensions now, but answer the agent at
            // once: a slow or failing load is each job's to wait for or report,
            // never a reason for the tool server not to start.
            if let Some(session) = tools.host.current()
                && let Some(published) = tools.host.kernel.published(&session.project)
            {
                std::thread::Builder::new()
                    .name("mcp-extensions-start".into())
                    .spawn(move || {
                        if let Err(error) = jobs.resources(&published, true, &never) {
                            eprintln!("Extensions of the opened project: {error}");
                        }
                    })?;
            }
            let export_jobs = tools.automation.lock().unwrap().export_jobs.clone();
            let shared = tools.clone();
            let handoff = HeadlessHandoff {
                mode: self.mode.clone(),
                export_jobs,
            };
            let server = pm_mcp::transport::LoopbackServer::start_headless_with(
                &self.profile,
                move || shared.connect(),
                handoff,
            )?;
            Ok((tools, server))
        })();
        match init {
            Ok((tools, server)) => {
                let mut connection = tools.connect();
                if let Some(run) = self.agent_run.as_deref() {
                    pm_mcp::transport::ToolConnection::bind_agent_run(&mut connection, run);
                }
                if let Some((name, version)) = &self.client {
                    pm_mcp::transport::ToolConnection::bind_client(&mut connection, name, version);
                }
                Ok((
                    HeadlessRuntime {
                        actor,
                        tools,
                        connection,
                    },
                    server,
                ))
            }
            Err(error) => {
                let _ = actor
                    .handle()
                    .shell(pm_kernel::session::ShellCall::ReleaseLibrary)
                    .wait();
                actor.shutdown();
                Err(error)
            }
        }
    }

    /// A bridge to the running host, told who the client is.
    fn introduce(&self, mut bridge: pm_mcp::transport::Bridge) -> pm_mcp::transport::Bridge {
        if let Some((name, version)) = &self.client {
            pm_mcp::transport::ToolConnection::bind_client(&mut bridge, name, version);
        }
        bridge
    }

    fn start_eager(&mut self, launch: Option<PathBuf>) -> anyhow::Result<()> {
        let (runtime, server) = self.start_headless(launch)?;
        self.owned_servers.push(server);
        *self.mode.lock().unwrap() = HeadlessMode::Headless(runtime);
        Ok(())
    }

    fn ensure_attached(&mut self, mode: &mut HeadlessMode) -> Result<()> {
        match mode {
            HeadlessMode::Headless(_) => return Ok(()),
            HeadlessMode::Proxy(bridge) => {
                if bridge.is_connected()
                    || pm_mcp::transport::has_running_host(&self.profile)?
                {
                    return Ok(());
                }
                *mode = HeadlessMode::Idle;
            }
            HeadlessMode::HandedOff => {
                let _ = wait_for_running_host(&self.profile, Duration::from_secs(3))?;
                *mode = HeadlessMode::Idle;
            }
            HeadlessMode::Idle => {}
        }
        if pm_mcp::transport::has_running_host(&self.profile)? {
            let bridge = pm_mcp::transport::Bridge::open(&self.profile, self.agent_run.clone())?;
            *mode = HeadlessMode::Proxy(self.introduce(bridge));
            return Ok(());
        }
        match self.start_headless(None) {
            Ok((runtime, server)) => {
                self.owned_servers.push(server);
                *mode = HeadlessMode::Headless(runtime);
                Ok(())
            }
            Err(error) => {
                if wait_for_running_host(&self.profile, Duration::from_secs(1))? {
                    let bridge =
                        pm_mcp::transport::Bridge::open(&self.profile, self.agent_run.clone())?;
                    *mode = HeadlessMode::Proxy(self.introduce(bridge));
                    return Ok(());
                }
                Err(Error::unavailable(error.to_string()))
            }
        }
    }
}

impl pm_mcp::transport::ToolConnection for AdaptiveSession {
    fn bind_client(&mut self, name: &str, version: &str) {
        self.client = Some((name.to_owned(), version.to_owned()));
        match &mut *self.mode.lock().unwrap_or_else(|e| e.into_inner()) {
            HeadlessMode::Headless(runtime) => runtime.connection.bind_client(name, version),
            HeadlessMode::Proxy(bridge) => bridge.bind_client(name, version),
            HeadlessMode::Idle | HeadlessMode::HandedOff => {}
        }
    }
    fn bind_agent_run(&mut self, token: &str) {
        self.agent_run = Some(token.to_owned());
        if let HeadlessMode::Headless(runtime) =
            &mut *self.mode.lock().unwrap_or_else(|e| e.into_inner())
        {
            runtime.connection.bind_agent_run(token);
        }
    }

    fn list(&mut self) -> Result<Value> {
        let mut mode = self.mode.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *mode {
            HeadlessMode::Idle | HeadlessMode::HandedOff => {
                Ok(json!(pm_mcp::catalog::served_tools()))
            }
            HeadlessMode::Proxy(bridge) => bridge.list(),
            HeadlessMode::Headless(runtime) => runtime.connection.list(),
        }
    }

    fn invoke(&mut self, name: &str, args: Value) -> Result<Value> {
        let mode_arc = self.mode.clone();
        let mut mode = mode_arc.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_attached(&mut mode)?;
        match &mut *mode {
            HeadlessMode::Proxy(bridge) => bridge.invoke(name, args),
            HeadlessMode::Headless(runtime) => runtime.connection.invoke(name, args),
            HeadlessMode::Idle | HeadlessMode::HandedOff => {
                Err(Error::unavailable("MCP host failed to attach"))
            }
        }
    }

    /// A call's progress lines: through the bridge to a running host (the
    /// headless host in this process has no channel back mid-call).
    fn invoke_progress(&mut self, name: &str, args: Value, on: &mut dyn FnMut(Value)) -> Result<Value> {
        let mode_arc = self.mode.clone();
        let mut mode = mode_arc.lock().unwrap_or_else(|e| e.into_inner());
        self.ensure_attached(&mut mode)?;
        match &mut *mode {
            HeadlessMode::Proxy(bridge) => bridge.invoke_progress(name, args, on),
            HeadlessMode::Headless(runtime) => runtime.connection.invoke(name, args),
            HeadlessMode::Idle | HeadlessMode::HandedOff => {
                Err(Error::unavailable("MCP host failed to attach"))
            }
        }
    }

    fn disconnect(&mut self) -> Result<()> {
        for mut server in self.owned_servers.drain(..) {
            server.shutdown();
        }
        let current = {
            let mut mode = self.mode.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *mode, HeadlessMode::Idle)
        };
        match current {
            HeadlessMode::Idle | HeadlessMode::HandedOff => Ok(()),
            HeadlessMode::Proxy(mut bridge) => bridge.disconnect(),
            // In a windowless owner, stdin EOF closes the client, not its export.
            HeadlessMode::Headless(runtime) => runtime.shutdown(true),
        }
    }
}

impl Drop for AdaptiveSession {
    fn drop(&mut self) {
        let _ = pm_mcp::transport::ToolConnection::disconnect(self);
    }
}

pub fn headless(
    profile: PathBuf,
    exports: PathBuf,
    launch: Option<PathBuf>,
    agent_run: Option<String>,
    eval: bool,
) -> anyhow::Result<()> {
    crate::mcp_extensions::run(move |fonts| -> anyhow::Result<()> {
        if eval {
            let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig {
                journal_root: Some(profile.join("journals")),
                backup_root: Some(profile.join("backups")),
                write_coordinator: Some(crate::file_coordination::system()),
                trash: Some(crate::file_coordination::trash()),
                text: Some(crate::text_host::text_host(&fonts)),
                ..Default::default()
            });
            let host = crate::mcp::Host::new(actor.handle(), profile.clone());
            crate::mcp::attach(&host.kernel, &profile)?;
            if let Some(path) = launch {
                host.open(
                    crate::session::stable_id(&path),
                    pm_kernel::session::SessionSource::File(path),
                )?;
            }
            let tools = Tools::new(host, exports);
            let jobs = connect_engine(&tools, Default::default(), Default::default())?;
            if let Some(session) = tools.host.current()
                && let Some(published) = tools.host.kernel.published(&session.project)
            {
                std::thread::Builder::new()
                    .name("mcp-extensions-start".into())
                    .spawn(move || {
                        if let Err(error) = jobs.resources(&published, true, &never) {
                            eprintln!("Extensions of the opened project: {error}");
                        }
                    })?;
            }
            let shared = tools.clone();
            let server = pm_mcp::transport::LoopbackServer::start_unix_with(&profile, move || {
                shared.connect()
            })?;
            let result = pm_mcp::aero_rpc::serve(
                crate::headless_input::stdin(),
                std::io::stdout().lock(),
                tools.automation.clone(),
                profile,
            );
            drop(server);
            let exports = tools.automation.lock().unwrap().export_jobs.clone();
            let drained = exports.drain(exports.limit);
            let closed = tools.automation.lock().unwrap().close_headless();
            actor.shutdown();
            return result.and(drained).and(closed).map_err(Into::into);
        }
        let mut session = AdaptiveSession::new(profile, exports, agent_run, fonts);
        if launch.is_some() {
            session.start_eager(launch)?;
        }
        pm_mcp::transport::serve_stdio(
            crate::headless_input::stdin(),
            std::io::stdout().lock(),
            session,
        )
        .map_err(Into::into)
    })
}
struct ProjectExtensions {
    v4: Option<Arc<pm_builtins::Builtins>>,
    surfaces: HashMap<String, String>,
    project: String,
    host: Arc<pm_compat_runner::host::ExtensionHost>,
    /// Answers the raster overrides of this project's jobs, as a window's do.
    overrides: crate::raster_overrides::Overrides,
}
impl Drop for ProjectExtensions {
    fn drop(&mut self) {
        if let Some(runtime) = &self.v4 {
            runtime.close();
        }
    }
}
/// Starts engine child jobs from the running executable. `activity` lets the
/// viewer keep precedence over export bands, as it does for panel exports.
pub struct EngineJobs {
    kernel: KernelHandle,
    executable: PathBuf,
    activity: pm_engine_service::jobs::Activity,
    profile: PathBuf,
    cache: PathBuf,
    progress: Mutex<HashMap<u64, Progress>>,
    /// Whose extensions answer a project's raster overrides.
    overrides: OverrideWindows,
    /// Projects without a window still own the production V8 extension host.
    /// Its discovery, enabled preferences, reloads and Store confinement are
    /// identical to a window's; only DOM panels are absent.
    extensions: Mutex<HashMap<u64, ProjectExtensions>>,
    app_host: std::sync::OnceLock<std::sync::Weak<crate::mcp::Host>>,
}
impl EngineJobs {
    pub fn new(
        kernel: KernelHandle,
        executable: PathBuf,
        activity: pm_engine_service::jobs::Activity,
        profile: PathBuf,
        overrides: OverrideWindows,
    ) -> Arc<Self> {
        Arc::new(Self {
            kernel,
            executable,
            activity,
            cache: profile.join("cache/mcp"),
            profile,
            progress: Mutex::default(),
            overrides,
            extensions: Mutex::default(),
            app_host: Default::default(),
        })
    }

    fn settled_installed_resources(&self) -> Option<Resources> {
        let host = self.app_host.get().and_then(std::sync::Weak::upgrade);
        settled_resources(|id| {
            host.as_ref().is_none_or(|host| {
                let scope = host.project_extensions(id);
                scope.root.is_none() && scope.excluded.is_empty()
            })
        })
    }
    /// The definitions a job of `published` draws with: its window's, once
    /// that window's extensions have loaded when `wait` asks (ended early by
    /// `stop`: a cancelled export, a stopped capture), or with no window the
    /// same host started without a page.
    pub(crate) fn resources(
        &self,
        published: &Arc<Published>,
        wait: bool,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> AnyResult<Resources> {
        let settled = if wait {
            pm_compat_runner::host::settle_document(
                published.snapshot.doc_id,
                EXTENSIONS_WAIT,
                &|| stop(),
            )
            .map_err(|error| match error {
                pm_runtime_v8::Error::Host(message)
                    if message == pm_compat_runner::host::WAIT_STOPPED =>
                {
                    anyhow::anyhow!(CAPTURE_STOPPED)
                }
                error => anyhow::anyhow!("Extension definitions: {error}"),
            })?
        } else {
            None
        };
        // A settled owner is authoritative even if the UI has not replaced
        // an older pending pin yet. Do not wait on the UI a second time.
        let window = resources_of(published.snapshot.doc_id, wait && settled.is_none(), stop)
            .map_err(|Stopped| anyhow::anyhow!(CAPTURE_STOPPED))?;
        // A project open nowhere (Home's poster of its stored version): no
        // realm can load its extensions, as the kernel does not hold it, so
        // it draws with the definitions an open window has (the same
        // installed extensions), else with missing effects bypassed, as the
        // viewer draws them. Never a minute's wait for a load that cannot be.
        if window.is_none() && self.kernel.published(&published.project).is_none() {
            return Ok(self.settled_installed_resources().unwrap_or_default());
        }
        if let Some(mut resources) = window {
            if let Some(publication) = &settled {
                native_ready(
                    published.snapshot.doc_id,
                    publication.revision,
                    publication.native_surfaces,
                    stop,
                )?;
                resources = resources_of(published.snapshot.doc_id, false, stop)
                    .map_err(|Stopped| anyhow::anyhow!(CAPTURE_STOPPED))?
                    .ok_or_else(|| anyhow::anyhow!("The extension window closed"))?;
            }
            // Retire a worker host once the window owns this document again.
            self.extensions
                .lock()
                .unwrap()
                .remove(&published.snapshot.doc_id);
            if let Some(publication) = settled {
                // The owner can finish before the UI publishes its next pin.
                // Take definitions and availability from that single moment.
                let definitions = if publication.native_surfaces {
                    // native_ready waited for the window to pin its own
                    // isolates for this exact publication.
                    resources.definitions.clone()
                } else {
                    publication
                        .contributions
                        .as_deref()
                        .map(crate::extensions::definitions)
                        .unwrap_or_default()
                };
                let unavailable = crate::extensions::unavailable(&publication);
                if resources.definitions != definitions
                    || resources.unavailable != unavailable
                    || resources.pending
                {
                    let mut next = (*resources).clone();
                    next.generation += 1;
                    next.definitions = definitions;
                    next.unavailable = unavailable;
                    next.pending = !publication.settled;
                    next.loading = publication.loading;
                    return Ok(Arc::new(next));
                }
            }
            return Ok(resources);
        }
        let host = {
            let mut hosts = self.extensions.lock().unwrap();
            hosts.retain(|doc, entry| {
                // A closed/reopened document must not keep an old realm alive.
                self.kernel
                    .published(&entry.project)
                    .is_some_and(|p| p.snapshot.doc_id == *doc)
            });
            let entry = hosts.entry(published.snapshot.doc_id).or_insert_with(|| {
                // An extension that wraps the `raster` service draws here
                // as in a window: the same hooks, base rasters and fonts,
                // and a realm of its own for each delivery.
                let overrides = crate::raster_overrides::Overrides::windowless(
                    self.kernel.clone(),
                    published.project.clone(),
                    self.overrides.clone(),
                );
                let fonts = self.overrides.painters().fonts;
                let excluded = self
                    .app_host
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                    .map(|host| host.extension_exclusions(published.snapshot.doc_id))
                    .unwrap_or_default();
                let host = Arc::new(pm_compat_runner::host::ExtensionHost::start_scoped(
                    pm_compat_runner::host::HostConfig {
                        kernel: self.kernel.clone(),
                        project: published.project.clone(),
                        roots: crate::extensions::roots(&self.profile),
                        cache: self.profile.join("extensions-build"),
                        owner: None,
                        text: Some(crate::extensions::canvas_text(fonts)),
                        frames: None,
                        rasters: Some(overrides.hooks()),
                        clipboard: None,
                        vars: Some(crate::extensions::vars_source(&self.profile)),
                        wake: Arc::new(|| {}),
                    },
                    pm_compat_runner::host::ProjectScope {
                        excluded,
                        ..Default::default()
                    },
                ));
                overrides.connect(host.raster_inbox());
                crate::mcp_extensions::watch(&host);
                ProjectExtensions {
                    v4: None,
                    surfaces: HashMap::new(),
                    project: published.project.clone(),
                    host,
                    overrides,
                }
            });
            // A window that had taken the project over may have closed since.
            entry.overrides.register();
            entry.host.clone()
        };
        // Cancel reaches this wait too; a load no realm will finish answers
        // with its failure instead of a minute's wait.
        let (generation, value) = host
            .wait_contributions(Duration::from_secs(60), stop)
            .map_err(|error| match error {
                pm_runtime_v8::Error::Host(message)
                    if message == pm_compat_runner::host::WAIT_STOPPED =>
                {
                    anyhow::anyhow!(CAPTURE_STOPPED)
                }
                pm_runtime_v8::Error::Host(message) => anyhow::anyhow!(message),
                error => anyhow::anyhow!(error),
            })?;
        // Native v4 extensions have their own isolate. Windowless MCP needs
        // those isolates too: validation's temporary mounts are not providers.
        let wanted = host.surfaces();
        let (runtime, mounts) = {
            let mut hosts = self.extensions.lock().unwrap();
            let entry = hosts
                .get_mut(&published.snapshot.doc_id)
                .ok_or_else(|| anyhow::anyhow!("Extension project closed"))?;
            if entry.v4.is_none() && !wanted.is_empty() {
                entry.v4 = Some(Arc::new(pm_builtins::Builtins::new(
                    self.kernel.clone(),
                    &published.project,
                    || {},
                )?));
            }
            let runtime = entry.v4.clone();
            let gone: Vec<_> = entry
                .surfaces
                .keys()
                .filter(|id| !wanted.iter().any(|surface| surface["id"] == id.as_str()))
                .cloned()
                .collect();
            for id in gone {
                if let Some(runtime) = &runtime {
                    runtime.unmount_extension(&id);
                }
                entry.surfaces.remove(&id);
            }
            let mounts: Vec<_> = wanted
                .into_iter()
                .filter(|surface| {
                    let id = surface["id"].as_str().unwrap_or_default();
                    let hash = surface["graph"]["hash"].as_str().unwrap_or_default();
                    entry.surfaces.get(id).is_none_or(|old| old != hash)
                })
                .collect();
            (runtime, mounts)
        };
        if let Some(runtime) = &runtime {
            for surface in mounts {
                let id = surface["id"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("v4 extension id"))?;
                runtime.unmount_extension(id);
                let ticket = runtime.mount_extension(id, &surface["graph"], None)?;
                crate::ticket::answer(ticket, Instant::now() + Duration::from_secs(10))
                    .ok_or_else(|| anyhow::anyhow!("v4 effect activation timed out"))??;
                if let Some(error) = runtime.take_errors().first() {
                    return Err(anyhow::anyhow!("{id}: {error}"));
                }
                if let Some(entry) = self
                    .extensions
                    .lock()
                    .unwrap()
                    .get_mut(&published.snapshot.doc_id)
                {
                    entry.surfaces.insert(
                        id.into(),
                        surface["graph"]["hash"].as_str().unwrap_or_default().into(),
                    );
                }
            }
        }
        Ok(Arc::new(pm_engine_service::resources::ResourceSnapshot {
            generation,
            definitions: crate::extensions::native_effect_definitions(
                runtime.as_deref(),
                crate::extensions::definitions(&value),
            ),
            unavailable: crate::extensions::unavailable(&host.publication()),
            ..Default::default()
        }))
    }
    fn published(&self, frozen: &FrozenProject) -> Result<Arc<Published>> {
        let published = self.published_at(&frozen.project_id, frozen.document_id, frozen.revision)?;
        if let Some(comp) = frozen.project["compId"].as_str()
            && published.snapshot.open_comp().as_deref() != Some(comp)
        {
            // Render a private projection, without publishing editor navigation.
            let mut targeted = (*published).clone();
            targeted.snapshot =
                pm_mcp::automation::composition_snapshot(&published.snapshot, comp)?;
            return Ok(Arc::new(targeted));
        }
        Ok(published)
    }

    fn published_at(&self, id: &str, document: u64, revision: u64) -> Result<Arc<Published>> {
        self.kernel
            .published(id)
            .filter(|p| p.snapshot.doc_id == document && p.revision() == revision)
            .ok_or_else(|| Error::conflict("The composition changed during engine work"))
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with_still_times(
        &self,
        published: &Arc<Published>,
        settings: ExportSettings,
        destination: PathBuf,
        replace: bool,
        look: bool,
        preview: bool,
        offline_as_nothing: bool,
        studio_quality: Option<serde_json::Value>,
        studio_render_scale: Option<f32>,
        still_times: Option<Vec<i64>>,
        resources: Resources,
    ) -> AnyResult<ExportHandle> {
        let media = crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&self.profile),
        )?
        .catalog;
        let mut request = ExportRequest::new(
            pm_kernel::new_id("export").as_str().into(),
            &published.snapshot,
            JobSpec::Export {
                session: SessionId::new(published.snapshot.doc_id)?,
                composition: published.snapshot.render_comp().as_str().into(),
                settings,
            },
            media,
            destination,
        )?;
        request.preview = preview;
        request.replace = replace;
        request.studio_quality = studio_quality;
        request.studio_render_scale = studio_render_scale;
        request.still_times = still_times;
        // The definitions its caller pinned (`Self::resources`): the
        // window's, or with no window the same host run without a page.
        request.resources = (*resources).clone();
        // A capture shows the project as the viewer does; a video is a delivery.
        request.bypass_missing_effects = bypasses_missing(look, &request.resources);
        // As the shipped app's agent exports: silent offline clips are left
        // out, not asked about; missing audio still fails by name. Captures
        // refuse offline media unless they draw the card (agent stills).
        request.without_offline = !look || offline_as_nothing;
        let mut session = JobSession::new(request);
        if let Some(overrides) = self.overrides.of(published.snapshot.doc_id) {
            // A look at the window's project now may ask its realm; a frame of
            // a frozen publication (an export realm's capture) is that realm's.
            let current = self
                .kernel
                .published(&published.project)
                .is_some_and(|now| Arc::ptr_eq(&now, published));
            overrides.pin(&mut session, published, look && current);
        }
        ExportHandle::start_scheduled(&self.executable, session, self.activity.clone())
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &self,
        published: &Arc<Published>,
        settings: ExportSettings,
        destination: PathBuf,
        replace: bool,
        look: bool,
        preview: bool,
        offline_as_nothing: bool,
        studio_quality: Option<serde_json::Value>,
        studio_render_scale: Option<f32>,
        resources: Resources,
    ) -> AnyResult<ExportHandle> {
        self.start_with_still_times(
            published,
            settings,
            destination,
            replace,
            look,
            preview,
            offline_as_nothing,
            studio_quality,
            studio_render_scale,
            None,
            resources,
        )
    }
}
/// An agent's export as the Export sheet's options
/// ([`pm_builtins::delivery::agent_options`]): the composition's size and
/// rate, with the sheet's options the agent gave laid over them.
fn sheet_options(
    project: &serde_json::Value,
    agent: &pm_mcp::services::VideoOptions,
) -> Result<pm_promedia::export_panel::Options> {
    let mut asked = serde_json::Map::new();
    for (key, value) in [
        // A still of either kind is the sheet's Still Frame (a jpeg is
        // converted once written).
        ("format", json!(if matches!(agent.format.as_str(), "png" | "jpeg") { "still" } else { agent.format.as_str() })),
        ("width", project["w"].clone()),
        ("height", project["h"].clone()),
        ("fps", project["fps"].clone()),
        ("range", json!(agent.range)),
        ("mblur", json!(agent.motion_blur)),
        ("audio", json!(agent.audio)),
        ("alpha", json!(agent.alpha)),
    ] {
        asked.insert(key.into(), value);
    }
    asked.extend(agent.sheet.clone());
    pm_builtins::delivery::agent_options(&asked).map_err(Error::invalid)
}
fn failed(error: impl std::fmt::Display) -> Error {
    Error {
        code: "export_failed".into(),
        message: error.to_string(),
        backing: Some("pm-engine-service".into()),
    }
}
fn finish(handle: ExportHandle) -> Result<PathBuf> {
    finished(handle).map(|(path, _)| path)
}
/// A finished export's file and what the person is told with it.
fn finished(handle: ExportHandle) -> Result<(PathBuf, Vec<String>)> {
    let status = handle.wait().map_err(failed)?;
    let notes = status.notes;
    match status.state {
        JobState::Done => status
            .path
            .map(|path| (PathBuf::from(path), notes))
            .ok_or_else(|| failed("Export completed without an output path")),
        _ => Err(failed(status.error.map(|e| e.message).unwrap_or_else(
            || "Powermove lost contact with the export engine. Try again.".into(),
        ))),
    }
}
impl EngineJobs {
    /// The mix as sound alone (wav: 24-bit 48 kHz; m4a: AAC through the
    /// system's encoder), and with `stems` each track alone (its clips as
    /// they play, gain, fades and keys applied; master and limiter off).
    fn audio_export(
        &self,
        request: &VideoExportRequest,
        published: &Arc<Published>,
    ) -> Result<pm_mcp::services::VideoDelivered> {
        const RATE: u32 = 48_000;
        let project = &request.snapshot.project;
        let options = &request.options;
        let m4a = options.format == "m4a";
        let work = project["work"]
            .as_array()
            .and_then(|w| Some((w.first()?.as_f64()?, w.get(1)?.as_f64()?)))
            .filter(|(a, b)| b > a);
        let (start, end) = match (options.range.as_str(), work) {
            ("work", Some(span)) => span,
            _ => (0., project["dur"].as_f64().unwrap_or(0.)),
        };
        if end <= start {
            return Err(Error::invalid("The composition is empty: nothing to export."));
        }
        let comp_id = published.snapshot.render_comp();
        let media = crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&self.profile),
        )
        .map_err(failed)?;
        let originals = media.catalog.originals;
        let resolver = move |asset_id: &str| originals.get(asset_id).cloned();
        std::fs::create_dir_all(&request.directory)?;
        let name = options
            .name
            .clone()
            .or_else(|| project["name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "Untitled".into());
        let ext = if m4a { "m4a" } else { "wav" };
        let kbps = options.bitrate_kbps.unwrap_or(256).clamp(64, 320);
        let (first, last) = (
            (start * f64::from(RATE)).round() as i64,
            (end * f64::from(RATE)).round() as i64,
        );
        let cache = pm_audio::SourceCache::new(64 << 20, 0);
        let document = published.snapshot.document.clone();
        // One file from one graph: a wav, or a wav made into AAC.
        let write = |graph: pm_audio::MixGraph, out: &std::path::Path| -> Result<u64> {
            let wav = if m4a {
                out.with_file_name(format!(".{}.wav", out.file_stem().unwrap_or_default().to_string_lossy()))
            } else {
                out.to_path_buf()
            };
            let mut mixer = pm_audio::Mixer::new(
                pm_audio::MixFormat::stereo(RATE),
                document.clone(),
                Arc::new(graph),
                pm_eval::Evaluator::new(),
                cache.clone(),
            );
            let mut writer = pm_audio::offline::WavWriter::new(
                std::io::BufWriter::new(std::fs::File::create(&wav)?),
                pm_audio::offline::PcmFormat::S24,
                2,
                RATE,
            )
            .map_err(failed)?;
            pm_audio::offline::render(&mut mixer, first, last, 4096, |at, samples| writer.write(at, samples))
                .map_err(failed)?;
            let (_, _, clipped) = writer.finish().map_err(failed)?;
            if m4a {
                let made = std::process::Command::new("/usr/bin/afconvert")
                    .args(["-f", "m4af", "-d", "aac", "-b", &(kbps * 1000).to_string()])
                    .arg(&wav)
                    .arg(out)
                    .output();
                let _ = std::fs::remove_file(&wav);
                match made {
                    Ok(o) if o.status.success() => {}
                    Ok(o) => return Err(failed(format!("AAC encoding failed: {}", String::from_utf8_lossy(&o.stderr).trim()))),
                    Err(e) => return Err(failed(format!("AAC encoding failed: {e}"))),
                }
            }
            Ok(clipped)
        };
        let result = (|| -> Result<pm_mcp::services::VideoDelivered> {
            let graph = pm_audio::MixGraph::build(&document, &comp_id, &mut pm_eval::Evaluator::new(), &cache, &resolver)
                .map_err(failed)?;
            let mut notes: Vec<String> = graph
                .problems
                .iter()
                .map(|(layer, _, why)| format!("{layer} is silent in the file: {why}"))
                .collect();
            let mix = request.directory.join(pm_mcp::services::export_file_name(&request.directory, &name, ext, options.replace));
            let clipped = write(graph.clone(), &mix)?;
            if clipped > 0 {
                notes.push(format!("{clipped} samples clipped: lower the mix or turn on the limiter (pm.audio.mixLoudness)."));
            }
            if options.stems {
                let mut stems = vec![];
                for strip in &graph.strips {
                    let voices: Vec<_> = graph.voices.iter().filter(|v| &v.strip == strip).cloned().collect();
                    if voices.is_empty() {
                        continue;
                    }
                    let track = project["layers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|l| l["id"] == strip.as_str())
                        .and_then(|l| l["name"].as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| voices[0].name.clone());
                    // A clip named after its file ("recorder.wav") names
                    // the stem without the extension.
                    let track = match std::path::Path::new(&track).extension().and_then(|e| e.to_str()) {
                        Some(e) if ["wav", "aif", "aiff", "mp3", "m4a", "aac", "flac", "caf", "mp4", "mov", "m4v", "mkv", "webm", "mxf"].contains(&e.to_ascii_lowercase().as_str()) => {
                            track[..track.len() - e.len() - 1].to_owned()
                        }
                        _ => track,
                    };
                    let alone = pm_audio::MixGraph { voices, master: 1., limit: None, ..graph.clone() };
                    let path = request.directory.join(pm_mcp::services::export_file_name(
                        &request.directory,
                        &format!("{name} - {track}"),
                        ext,
                        options.replace,
                    ));
                    write(alone, &path)?;
                    stems.push(path.display().to_string());
                }
                notes.push(format!("Stems: {}", stems.join(" | ")));
            }
            Ok(pm_mcp::services::VideoDelivered {
                path: mix,
                size: None,
                fps: None,
                notes,
                codec: Some(if m4a { format!("AAC {kbps} kb/s, 48 kHz stereo") } else { "WAV PCM 24-bit, 48 kHz stereo".into() }),
                seconds: Some(end - start),
                captions: None,
                verified: None,
            })
        })();
        cache.shutdown();
        result
    }
}
impl ExportChild for EngineJobs {
    fn video(&self, request: &VideoExportRequest) -> Result<pm_mcp::services::VideoDelivered> {
        let frozen = &request.snapshot;
        let cancelled = || Error {
            code: "export_cancelled".into(),
            message: "Export cancelled.".into(),
            backing: None,
        };
        if request.cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(cancelled());
        }
        let published = match &request.publication {
            Some(publication) => publication.clone(),
            None => self.published(frozen)?,
        };
        let project = &frozen.project;
        if pm_mcp::services::AUDIO_FORMATS.contains(&request.options.format.as_str()) {
            return self.audio_export(request, &published);
        }
        let options = sheet_options(project, &request.options)?;
        let time = request.options.at.unwrap_or_else(|| project["time"].as_f64().unwrap_or(0.));
        let plan = pm_builtins::delivery::plan(&published.snapshot, &options, time)
            .map_err(Error::invalid)?;
        let mut settings = plan
            .settings
            .clone()
            .ok_or_else(|| Error::invalid("Missing render settings"))?;
        // A data rate asked for, or one that keeps the file under a size.
        let compressed = matches!(
            settings.format,
            pm_protocol::priority::ExportFormat::H264 | pm_protocol::priority::ExportFormat::Hevc { .. } | pm_protocol::priority::ExportFormat::Webm { .. }
        );
        if compressed {
            let seconds = plan.frames as f64 * f64::from(settings.frame_rate.den) / f64::from(settings.frame_rate.num).max(1.);
            // The sound's own rate: AAC at 128 kb/s a channel (stereo), a
            // webm's 160 (w262: 192 assumed, a 20 MB copy came out 21.3).
            let sound_kbps = match settings.format {
                _ if !settings.audio => 0.,
                pm_protocol::priority::ExportFormat::Webm { .. } => 160.,
                _ => 256.,
            };
            let sized = request.options.target_megabytes.map(|mb| {
                // 6% for the container and the encoder's overshoot.
                ((mb * 8000. / seconds.max(0.1)) * 0.94 - sound_kbps).max(150.) as u32
            });
            settings.delivery.bitrate_kbps = match (request.options.bitrate_kbps, sized) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        // What the file is: the agent may have chosen its size and rate.
        let (settings_size, settings_rate) = (settings.size, settings.frame_rate);
        let codec_name = match &settings.format {
            pm_protocol::priority::ExportFormat::ProRes { profile } => format!("ProRes {profile:?}"),
            pm_protocol::priority::ExportFormat::H264 => "H.264".to_owned(),
            pm_protocol::priority::ExportFormat::Hevc { ten_bit, .. } => format!("HEVC {}-bit", if *ten_bit { 10 } else { 8 }),
            _ if request.options.format == "jpeg" => "JPEG".to_owned(),
            _ if request.options.format == "png" => "PNG".to_owned(),
            other => format!("{other:?}"),
        };
        // The captions the file should show, read back once it is written
        // (w243: a reel came out bare while every check read the project).
        // What the file should hold, read back once it is written (w257):
        // the words the edit keeps, its joins and every cue.
        let verify_plan = {
            use pm_promedia::export_panel::Format;
            let tick = pm_protocol::common::TICKS_PER_SECOND as f64;
            let (start, end) = (settings.range.start.get() as f64 / tick, settings.range.end.get() as f64 / tick);
            let snapshot = &published.snapshot;
            matches!(options.format, Format::Mp4 | Format::Prores | Format::Webm)
                .then(|| snapshot.root())
                .flatten()
                .and_then(|root| pm_kernel::model::comp_node(root, snapshot.open_comp().as_deref()))
                .and_then(|comp| serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(&comp.to_value())).ok())
                .map(|comp| crate::verified::plan(&published, &self.profile, &comp, start, end))
        };
        let burn_captions = {
            use pm_promedia::export_panel::Format;
            matches!(options.format, Format::Mp4 | Format::Prores | Format::Webm) && options.captions_burn && plan.captions > 0
        };
        let burned = {
            use pm_promedia::export_panel::Format;
            let video = matches!(options.format, Format::Mp4 | Format::Prores | Format::Webm);
            let tick = pm_protocol::common::TICKS_PER_SECOND as f64;
            let (start, end) = (
                settings.range.start.get() as f64 / tick,
                settings.range.end.get() as f64 / tick,
            );
            let rate = f64::from(settings_rate.num) / f64::from(settings_rate.den);
            let snapshot = &published.snapshot;
            snapshot
                .root()
                .filter(|_| video && options.captions_burn && plan.captions > 0)
                .and_then(|root| pm_kernel::model::comp_node(root, snapshot.open_comp().as_deref()))
                .and_then(|comp| {
                    serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(
                        &comp.to_value(),
                    ))
                    .ok()
                })
                .map(|comp| crate::captions_seen::expected(&comp, start, end, rate))
                .unwrap_or_default()
        };
        std::fs::create_dir_all(&request.directory)?;
        let name = request
            .options
            .name
            .clone()
            .or_else(|| project["name"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "Untitled".into());
        let replace = request.options.replace;
        // A jpeg still is written as png beside it, then converted.
        let jpeg = request.options.format == "jpeg";
        let shown = pm_mcp::services::export_file_name(
            &request.directory,
            &name,
            if jpeg { "jpg" } else { options.format.extension() },
            replace,
        );
        let destination = request.directory.join(if jpeg {
            format!(".{}.png", shown.trim_end_matches(".jpg"))
        } else {
            shown.clone()
        });
        // Caption files beside the video, as a person's export writes them.
        let sidecar = match options.captions_sidecar.as_str() {
            "srt" => Some(pm_captions::CaptionFormat::Srt),
            "vtt" => Some(pm_captions::CaptionFormat::Vtt),
            _ => None,
        };
        let sidecars = sidecar
            .filter(|_| plan.captions > 0)
            .map(|format| {
                crate::export_coordinator::sidecar_files(
                    &published,
                    &options.range,
                    format,
                    &destination,
                )
            })
            .unwrap_or_default();
        // Told before the encode: nothing already there is replaced unless
        // the agent asked to.
        let existing = crate::export_coordinator::existing_outputs(&destination, &sidecars);
        if !replace && let Some(first) = existing.first() {
            return Err(Error::invalid(format!(
                "“{}” is already in the export folder, and nothing there is replaced without replace true.",
                crate::export_coordinator::shown_name(first)
            )));
        }
        // Listed in Background Tasks beside the person's exports, where it can
        // be watched and cancelled.
        let task = crate::export_coordinator::AgentExport::start_with_cancel(
            &name, &frozen.project_id, plan.frames, request.cancel.clone(),
        )
        .map_err(failed)?;
        // Cancel in Background Tasks ends the wait for extensions too.
        let resources = match self.resources(&published, true, &|| task.cancelled()) {
            Ok(resources) => resources,
            Err(_) if task.cancelled() => {
                task.finish(Err("cancelled".into()));
                return Err(cancelled());
            }
            Err(error) => {
                task.finish(Err(error.to_string()));
                return Err(failed(error));
            }
        };
        if task.cancelled() {
            task.finish(Err("cancelled".into()));
            return Err(cancelled());
        }
        let handle = match self.start(
            &published,
            settings,
            destination,
            replace,
            false,
            false,
            false,
            request.options.studio_quality.clone(),
            request.options.studio_render_scale,
            resources,
        ) {
            Ok(handle) => handle,
            Err(error) => {
                task.finish(Err(error.to_string()));
                return Err(failed(error));
            }
        };
        let started = Instant::now();
        while !matches!(
            handle.status().state,
            JobState::Done | JobState::Failed | JobState::Cancelled
        ) {
            if task.cancelled() {
                handle.cancel();
                break;
            }
            let frames = (handle.status().progress * plan.frames as f64).round() as u64;
            task.progress(frames, plan.frames);
            self.progress.lock().unwrap().insert(
                frozen.document_id,
                Progress {
                    frames,
                    total: Some(plan.frames),
                    encoder: None,
                    seconds: started.elapsed().as_secs_f64(),
                },
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        self.progress.lock().unwrap().remove(&frozen.document_id);
        if task.cancelled() && handle.status().state != JobState::Done {
            let _ = handle.wait();
            task.finish(Err("cancelled".into()));
            return Err(cancelled());
        }
        let size = (settings_size.width, settings_size.height);
        let fps = settings_rate.num as f64 / settings_rate.den as f64;
        let seconds = plan.frames as f64 / fps.max(1e-6);
        let result = finished(handle).and_then(|(path, notes)| {
            if !jpeg {
                return Ok((path, notes));
            }
            let picture = image::open(&path).map_err(failed)?.to_rgb8();
            let out = request.directory.join(&shown);
            let file = std::fs::File::create(&out)?;
            image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 92)
                .encode_image(&picture)
                .map_err(failed)?;
            let _ = std::fs::remove_file(&path);
            Ok((out, notes))
        }).and_then(|(path, mut notes)| {
            crate::export_coordinator::write_sidecars(&sidecars, replace).map_err(failed)?;
            // The file read back: its words heard against the edit's, every
            // cue against when its words are said and what the frames show
            // (w257). Without a plan, the six-cue look of w243.
            let verified = verify_plan.as_ref().map(|p| crate::verified::check(&path, p, size, fps, burn_captions));
            let captions = match &verified {
                Some(v) if burn_captions => Some(v["captions"].clone()),
                Some(_) => None,
                None => crate::captions_seen::check(&path, &burned, size),
            };
            match &verified {
                Some(v) => notes.extend(crate::verified::note(v)),
                None => notes.extend(captions.as_ref().and_then(crate::captions_seen::note)),
            }
            Ok(pm_mcp::services::VideoDelivered {
                path,
                size: Some(size),
                fps: Some(fps),
                notes,
                codec: Some(codec_name),
                seconds: Some(seconds),
                captions,
                verified,
            })
        });
        task.finish(result.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
        result
    }
    fn video_progress(&self, document: u64) -> Option<Progress> {
        self.progress
            .lock()
            .unwrap()
            .get(&document)
            .cloned()
    }
}
/// One composition frame as PNG bytes, through the production export renderer.
/// The extension realm's `render.renderFrameTo`/`snapshot`: the open
/// composition of `project`, rendered by the engine as one PNG frame.
pub(crate) fn frame_renderer(
    kernel: KernelHandle,
    project: String,
    profile: PathBuf,
    overrides: OverrideWindows,
    capture: Capture,
) -> AnyResult<pm_compat_runner::FrameRenderer> {
    let jobs = EngineJobs::new(
        kernel.clone(),
        std::env::current_exe()?,
        Default::default(),
        profile,
        overrides,
    );
    let epochs = jobs.overrides.clone();
    let pins = jobs.clone();
    Ok(cached_frames(
        kernel,
        project,
        move |doc_id| epochs.of(doc_id).and_then(|o| o.epoch()),
        // An extension's own capture never waits for its realm's load.
        move |published, request| {
            pins.resources(
                published,
                capture != Capture::ExtensionSnapshot,
                request.stop,
            )
            .map_err(|e| e.to_string())
        },
        move |published, request, resources| {
            let root = published.snapshot.root().ok_or("No open project")?;
            let open = published.snapshot.open_comp();
            let comp = pm_kernel::model::comp_node(root, open.as_deref()).unwrap_or(root);
            let fps = comp
                .get("fps")
                .and_then(|n| n.to_value().as_f64())
                .unwrap_or(30.);
            std::fs::create_dir_all(&jobs.cache).map_err(|e| e.to_string())?;
            let look = Look {
                alpha: AlphaOutput::None,
                motion_blur: request.motion_blur,
            };
            // An extension's snapshot (renderFrameTo, PM.Export.snapshot) is a
            // delivery: offline media refuses, so no Media Offline card is ever
            // cached here or saved by an extension. Home's poster is a look at
            // the project and draws the card (its renderer is its own).
            frame(
                &jobs,
                published,
                fps,
                request.time,
                Size::new(request.width, request.height),
                look,
                request.stop,
                capture,
                resources,
            )
            .map_err(|e| e.to_string())
        },
    ))
}
/// A frame renderer that keeps the last few frames it drew: a panel that asks
/// for the same frame again (thumbnails, a check on every redraw) gets it
/// without a render. A kept frame is the same document revision drawn by the
/// same override wrappers (`epoch`) and the same extension definitions: the
/// resources are pinned (`pin`) before the lookup and `render` draws with
/// those, so a frame drawn before an extension reloaded is never the answer
/// after it. While extensions load nothing is kept or served: a frame drawn
/// then lacks, or is about to gain, an effect.
fn cached_frames(
    kernel: KernelHandle,
    project: String,
    epoch: impl Fn(u64) -> Option<u64> + Send + Sync + 'static,
    pin: impl Fn(
        &Arc<Published>,
        &pm_compat_runner::FrameRequest,
    ) -> std::result::Result<Resources, String>
    + Send
    + Sync
    + 'static,
    render: impl Fn(
        &Arc<Published>,
        &pm_compat_runner::FrameRequest,
        Resources,
    ) -> std::result::Result<Vec<u8>, String>
    + Send
    + Sync
    + 'static,
) -> pm_compat_runner::FrameRenderer {
    let cache: Mutex<std::collections::VecDeque<(String, Arc<Vec<u8>>)>> = Mutex::default();
    Arc::new(move |request: &pm_compat_runner::FrameRequest| {
        let published = match &request.published {
            Some(frozen) => frozen.clone(),
            None => kernel.published(&project).ok_or("No open project")?,
        };
        let doc_id = published.snapshot.doc_id;
        let resources = pin(&published, request)?;
        let key = if resources.pending {
            None
        } else {
            // A windowless v4 provider can change independently of the compat
            // publication number. A refreshed stale window pin can reuse that
            // number too: cache the actual pinned definitions, not just it.
            let pins = serde_json::to_vec(resources.as_ref()).map_err(|e| e.to_string())?;
            Some(format!(
                "{doc_id}:{}:{:?}:{}:{}:{}x{}:{}",
                published.revision(),
                epoch(doc_id),
                blake3::hash(&pins).to_hex(),
                request.time.to_bits(),
                request.width,
                request.height,
                request.motion_blur
            ))
        };
        if let Some(key) = &key
            && let Some((_, png)) = cache.lock().unwrap().iter().find(|(k, _)| k == key)
        {
            return Ok(png.as_ref().clone());
        }
        let png = render(&published, request, resources)?;
        if let Some(key) = key {
            let mut cache = cache.lock().unwrap();
            if cache.len() >= 4 {
                cache.pop_front();
            }
            cache.push_back((key, Arc::new(png.clone())));
        }
        Ok(png)
    })
}
/// How a captured frame looks: MCP captures keep alpha; an extension's
/// `renderFrameTo` is opaque over black with motion blur, as main draws it.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    alpha: AlphaOutput,
    motion_blur: bool,
}
/// An agent's still and contact sheet: opaque over the composition's
/// background, as the viewer shows it (v1's snapshots were JPEGs).
const MCP_LOOK: Look = Look {
    alpha: AlphaOutput::None,
    motion_blur: false,
};
fn never() -> bool {
    false
}
const CAPTURE_STOPPED: &str = "The frame capture was stopped";
/// Renders one frame; `stop` cancels the export (a stopped task, a deadline).
/// Who asked for a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Capture {
    /// An agent's render_frames: a look at the project.
    AgentStill,
    /// An extension's renderFrameTo or PM.Export.snapshot: a delivery.
    ExtensionSnapshot,
    /// A composition sheet.
    Sheet,
    /// Home's poster frame of a project: a look at it.
    Poster,
}
impl Capture {
    /// An agent's still draws the Media Offline card; Home's poster draws
    /// offline media as nothing (the card says what is missing, quietly); a
    /// delivery refuses offline media, as an export does.
    pub(crate) fn draws_offline_cards(self) -> bool {
        matches!(self, Capture::AgentStill)
    }
}
#[allow(clippy::too_many_arguments)]
fn frame(
    jobs: &EngineJobs,
    published: &Arc<Published>,
    fps: f64,
    time: f64,
    size: Size,
    look: Look,
    stop: &(dyn Fn() -> bool + Sync),
    capture: Capture,
    resources: Resources,
) -> AnyResult<Vec<u8>> {
    // Home's poster draws 3D at Draft: a card needs the picture, not a
    // clean render. A project with no 3D asks for nothing.
    let studio_quality = (matches!(capture, Capture::Poster)
        && pm_engine_service::draws_studio(
            &published.snapshot.document,
            &published.snapshot.render_comp(),
        ))
    .then(|| serde_json::json!("draft"));
    frame_with(
        jobs,
        published,
        fps,
        time,
        size,
        look,
        stop,
        capture,
        studio_quality,
        resources,
    )
}
/// How many frames an agent's look renders at once: each is its own engine
/// job (a child process that opens, seeks and decodes its media), so they
/// run side by side instead of one after another.
const FRAMES_AT_ONCE: usize = 4;
/// Frames of `published` at `times` for an agent's look, in order, rendered
/// [`FRAMES_AT_ONCE`] at a time. Past `budget` no new frames start and those
/// finished are returned (at least one round); `stop` cancels the renders,
/// and those finished before it are returned (an error when none are).
#[allow(clippy::too_many_arguments)]
fn frames_side_by_side(
    jobs: &EngineJobs,
    published: &Arc<Published>,
    fps: f64,
    times: &[f64],
    size: Size,
    capture: Capture,
    resources: &Resources,
    budget: Option<Duration>,
    stop: &(dyn Fn() -> bool + Sync),
) -> AnyResult<Vec<Vec<u8>>> {
    // Several frames reuse a single warm child process, so effect shaders
    // (a grade's compiled from source), opened and seeked media, and for 3D
    // MetalFX, Studio shaders, BLAS acceleration structures and photon maps
    // are built once across all requested frames instead of once per
    // timestamp (a child a frame took minutes for an agent's 48 frames of a
    // graded 4K cut). A budget past one round keeps rounds of children, so
    // those finished by then can be returned.
    if times.len() > 1 && (budget.is_none() || times.len() <= FRAMES_AT_ONCE) {
        return frames_studio_batch(jobs, published, fps, times, size, capture, resources.clone(), stop);
    }
    let started = Instant::now();
    let mut out = Vec::with_capacity(times.len());
    'rounds: for round in times.chunks(FRAMES_AT_ONCE) {
        if !out.is_empty() && budget.is_some_and(|b| started.elapsed() > b) {
            break;
        }
        if stop() {
            break;
        }
        let rendered: Vec<AnyResult<Vec<u8>>> = std::thread::scope(|s| {
            let running: Vec<_> = round
                .iter()
                .map(|&time| {
                    let resources = resources.clone();
                    s.spawn(move || {
                        frame(jobs, published, fps, time, size, MCP_LOOK, stop, capture, resources)
                    })
                })
                .collect();
            running
                .into_iter()
                .map(|r| r.join().unwrap_or_else(|_| Err(anyhow::anyhow!("A frame render failed."))))
                .collect()
        });
        for bytes in rendered {
            match bytes {
                Ok(bytes) => out.push(bytes),
                Err(_) if stop() => break 'rounds,
                Err(error) => return Err(error),
            }
        }
    }
    if out.is_empty() && stop() {
        anyhow::bail!(CAPTURE_STOPPED);
    }
    Ok(out)
}
#[allow(clippy::too_many_arguments)]
fn frame_with(
    jobs: &EngineJobs,
    published: &Arc<Published>,
    fps: f64,
    time: f64,
    size: Size,
    look: Look,
    stop: &(dyn Fn() -> bool + Sync),
    capture: Capture,
    studio_quality: Option<serde_json::Value>,
    resources: Resources,
) -> AnyResult<Vec<u8>> {
    let rate = pm_time::rate_from_document(None, fps)?.rate;
    let start = pm_time::ticks_from_seconds(time)?;
    let span = rate.den() as f64 / rate.num() as f64;
    let end = pm_time::ticks_from_seconds(time + span)?;
    let output = tempfile::tempdir_in(jobs.cache.as_path())?;
    let destination = output.path().join("frame");
    let settings = ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: look.alpha,
        quality: QualityTier::High,
        size,
        frame_rate: FrameRate::new(u32::try_from(rate.num())?, u32::try_from(rate.den())?),
        range: TickRange {
            start: Ticks::new(start)?,
            end: Ticks::new(end)?,
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: look.motion_blur,
        color: OutputColor::SrgbImage,
        precision: Precision::Float16,
        dither: false,
        // A look at the project, as the viewer shows it: proxy-only media
        // draws from its proxy. Exports still refuse it without a choice.
        draft_from_proxies: true,
        delivery: Default::default(),
    };
    let handle = jobs.start(
        published,
        settings,
        destination,
        false,
        true,
        capture.draws_offline_cards(),
        capture == Capture::Poster,
        studio_quality,
        None,
        resources,
    )?;
    while matches!(
        handle.status().state,
        JobState::Queued | JobState::Running | JobState::WaitingForMedia
    ) {
        if stop() {
            handle.cancel();
            let _ = handle.wait();
            anyhow::bail!(CAPTURE_STOPPED);
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    let (directory, notes) = finished(handle)?;
    if capture == Capture::Poster {
        // What the poster left out, for Home's card to say quietly.
        let left_out = notes.iter().any(|n| n.starts_with("Exported without"));
        poster_left_out(&published.project, left_out);
    }
    first_png(&directory)
}
/// Projects whose last poster left offline media out.
static POSTER_LEFT_OUT: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
fn poster_left_out(project: &str, left_out: bool) {
    let mut all = POSTER_LEFT_OUT.lock().unwrap();
    let all = all.get_or_insert_with(Default::default);
    if left_out {
        all.insert(project.to_owned());
    } else {
        all.remove(project);
    }
}
/// Whether `project`'s last poster left offline media out.
pub(crate) fn poster_missed_media(project: &str) -> bool {
    POSTER_LEFT_OUT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|all| all.contains(project))
}
/// How long a stopped still batch may take to finish the frame it is
/// drawing and write those drawn before it is cancelled.
const STOPPED_BATCH_GRACE: Duration = Duration::from_secs(2);
#[allow(clippy::too_many_arguments)]
fn frames_studio_batch(
    jobs: &EngineJobs,
    published: &Arc<Published>,
    fps: f64,
    times: &[f64],
    size: Size,
    capture: Capture,
    resources: Resources,
    stop: &(dyn Fn() -> bool + Sync),
) -> AnyResult<Vec<Vec<u8>>> {
    let rate = pm_time::rate_from_document(None, fps)?.rate;
    let still_ticks: Vec<i64> = times
        .iter()
        .map(|&t| pm_time::ticks_from_seconds(t))
        .collect::<std::result::Result<_, _>>()?;
    let start = still_ticks.first().copied().unwrap_or(0);
    let span = rate.den() as f64 / rate.num() as f64;
    let end = pm_time::ticks_from_seconds(times.first().copied().unwrap_or(0.0) + span)?;
    let output = tempfile::tempdir_in(jobs.cache.as_path())?;
    let destination = output.path().join("frames");
    let settings = ExportSettings {
        format: ExportFormat::PngSequence { sixteen_bit: false },
        alpha: MCP_LOOK.alpha,
        quality: QualityTier::High,
        size,
        frame_rate: FrameRate::new(u32::try_from(rate.num())?, u32::try_from(rate.den())?),
        range: TickRange {
            start: Ticks::new(start)?,
            end: Ticks::new(end)?,
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: MCP_LOOK.motion_blur,
        color: OutputColor::SrgbImage,
        precision: Precision::Float16,
        dither: false,
        draft_from_proxies: true,
        delivery: Default::default(),
    };
    let handle = jobs.start_with_still_times(
        published,
        settings,
        destination,
        false,
        true,
        capture.draws_offline_cards(),
        capture == Capture::Poster,
        None,
        None,
        Some(still_ticks),
        resources,
    )?;
    while matches!(
        handle.status().state,
        JobState::Queued | JobState::Running | JobState::WaitingForMedia
    ) {
        if stop() {
            // Nothing drawn yet: nothing to keep.
            if handle.status().progress <= 0. {
                handle.cancel();
                let _ = handle.wait();
                anyhow::bail!(CAPTURE_STOPPED);
            }
            // It finishes the frame it is drawing and hands back those
            // drawn; one that can't by then is cancelled.
            handle.finish();
            let told = Instant::now();
            while matches!(
                handle.status().state,
                JobState::Queued | JobState::Running | JobState::WaitingForMedia
            ) {
                if told.elapsed() > STOPPED_BATCH_GRACE {
                    handle.cancel();
                    break;
                }
                std::thread::sleep(Duration::from_millis(4));
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    let stopped = stop();
    let (directory, _) = match finished(handle) {
        Ok(done) => done,
        Err(_) if stopped => anyhow::bail!(CAPTURE_STOPPED),
        Err(error) => return Err(error.into()),
    };
    let mut files = std::fs::read_dir(&directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "png"))
        .collect::<Vec<_>>();
    files.sort();
    if files.is_empty() && stopped {
        anyhow::bail!(CAPTURE_STOPPED);
    }
    if files.len() != times.len() && !(stopped && files.len() < times.len()) {
        anyhow::bail!(
            "Studio still batch produced {} frames, expected {}",
            files.len(),
            times.len()
        );
    }
    files
        .into_iter()
        .map(|path| Ok(std::fs::read(path)?))
        .collect()
}
fn first_png(directory: &Path) -> AnyResult<Vec<u8>> {
    let mut frames = std::fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "png"))
        .collect::<Vec<_>>();
    frames.sort();
    Ok(std::fs::read(
        frames.first().context("Render produced no frame")?,
    )?)
}
fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
/// Import Media's kinds and types, plus the 3D models only agents import.
fn media_type(path: &Path) -> Option<(&'static str, String)> {
    if let Some(found) = pm_builtins::media_import::classify(path) {
        return Some(found);
    }
    let extension = path.extension()?.to_str()?.to_lowercase();
    let mime = match extension.as_str() {
        "hdr" => return Some(("image", "image/vnd.radiance".into())),
        "exr" => return Some(("image", "image/x-exr".into())),
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "obj" => "model/obj",
        "fbx" => "model/fbx",
        _ => return None,
    };
    Some(("model", mime.into()))
}
use pm_kernel::media_archive::sampled_fingerprint as fingerprint;
impl MediaImporter for EngineJobs {
    fn update_svg(
        &self,
        frozen: &FrozenProject,
        layer: &str,
        writer: u32,
    ) -> Result<pm_mcp::services::SvgUpdate> {
        let published = self.published(frozen)?;
        pm_builtins::svg_import::update_from_file(
            &self.kernel,
            &frozen.project_id,
            &published,
            &self.profile,
            layer,
            pm_kernel::Caller::realm(writer, 1, pm_kernel::Origin::Mcp),
        )
        .map(|outcome| pm_mcp::services::SvgUpdate {
            revision: outcome.revision,
            notes: outcome.notes,
        })
        .map_err(Error::invalid)
    }

    fn import(&self, request: &MediaImport) -> Result<ImportedMedia> {
        let path = &request.path;
        if !path.is_absolute() {
            return Err(Error::invalid("Provide an absolute local media file path."));
        }
        if let Some(fps) = request.sequence {
            return self.import_sequence(request, fps);
        }
        let size = std::fs::metadata(path)
            .map_err(|_| {
                Error::invalid(
                    "The source is unavailable locally. Download cloud files first; no media was changed.",
                )
            })?
            .len();
        // No size cap: Import Media takes camera originals of any size (a
        // minute of 4K ProRes HQ is several GiB) and streams them into the
        // archive; the MCP route imports what a person can.
        if crate::colour::lut_file(path).is_some() {
            return self.import_lut(request, size);
        }
        if let Some(error) = pm_scene3d::import::path::unsupported(path) {
            return Err(Error::invalid(error));
        }
        let (kind, mut mime) =
            media_type(path).ok_or_else(|| Error::invalid("Unsupported media file."))?;
        let fingerprint = fingerprint(path, size).map_err(failed)?;
        if request
            .expected_fingerprint
            .as_ref()
            .is_some_and(|expected| *expected != fingerprint)
        {
            return Err(Error::invalid(
                "The chosen file does not match expectedFingerprint; no media was changed.",
            ));
        }
        let project = &request.frozen.project;
        if let Some(asset) = &request.replace
            && project["assets"][asset]["kind"] != kind
        {
            return Err(Error::invalid(
                "Replace media with a file of the same kind.",
            ));
        }
        let environment = matches!(mime.as_str(), "image/vnd.radiance" | "image/x-exr");
        let image_size = environment
            .then(|| pm_engine_service::studio::probe_environment(path))
            .transpose()
            .map_err(|e| {
                Error::invalid(format!("This environment image could not be read: {e}"))
            })?;
        // The clip's own length (first frame start to last frame end), as
        // the Project panel's import records it.
        // A relinked asset keeps reading its file's times as it did, so its
        // lengths are measured that way.
        let timing = match &request.replace {
            Some(asset) => pm_builtins::media_import::asset_timing(project["assets"].get(asset)),
            None => pm_media::clip::ClipTiming::Presentation,
        };
        let unreadable = |_| Error::invalid("This file could not be read as media.");
        // A still is read as Import Media reads it (its displayed size), not
        // by the container probe, which refuses stills it cannot address
        // (TGA).
        let still_size = (kind == "image" && !environment)
            .then(|| pm_media::facts::media_facts_as(path, None, timing))
            .transpose()
            .map_err(unreadable)?
            .and_then(|facts| facts.display_size);
        let probe = (!matches!(kind, "model" | "image") && !environment)
            .then(|| pm_media::probe::probe(path).map(|probed| probed.probe))
            .transpose()
            .map_err(unreadable)?;
        let video = probe.as_ref().and_then(|probe| probe.video.as_ref());
        let [width, height] = [0, 1].map(|i| {
            image_size
                .or(still_size)
                .map(|d| f64::from(d[i]))
                // As the Project panel's import and the renderer's texture:
                // the display size (clean aperture, pixel aspect, rotation),
                // so a portrait phone clip is portrait.
                .or_else(|| {
                    video.map(|video| {
                        let reading =
                            pm_media::interpret::resolve_video(video, &Default::default());
                        let (w, h) = reading.display_size((video.width, video.height));
                        f64::from([w, h][i])
                    })
                })
        });
        let duration = probe
            .as_ref()
            .and_then(|probe| probe.duration_as(timing))
            .filter(|_| kind != "image");
        let has_audio = probe
            .as_ref()
            .is_some_and(|probe| probe.streams.iter().any(|stream| stream.audio.is_some()));
        let archive = Archive::open(&self.profile).map_err(failed)?;
        let prepared = (kind == "model")
            .then(|| pm_scene3d::import::path::prepare(path))
            .transpose()
            .map_err(failed)?;
        let staged = prepared
            .as_ref()
            .map(|model| {
                let dir = tempfile::tempdir()?;
                let file = dir.path().join(&model.name);
                std::fs::write(&file, &model.bytes)?;
                Ok::<_, std::io::Error>((dir, file))
            })
            .transpose()
            .map_err(failed)?;
        let retained_path = staged.as_ref().map_or(path.as_path(), |(_, p)| p.as_path());
        if kind == "model" {
            mime = media_type(retained_path)
                .ok_or_else(|| Error::invalid("Unsupported model"))?
                .1;
        }
        let original = archive
            .retain_path(retained_path, &mime, &AtomicBool::new(false))
            .map_err(failed)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let imported = |status, asset: String, revision, layer, svg_report| ImportedMedia {
            status,
            asset,
            name: name.clone(),
            kind: kind.into(),
            width,
            height,
            duration,
            has_audio,
            fingerprint: fingerprint.clone(),
            revision,
            note: None,
            layer,
            svg_report,
        };
        let published = self.published(&request.frozen)?;
        let placement =
            |asset: &str| -> Result<Option<(String, pm_kernel::Command, Option<Vec<String>>)>> {
                let Some(options) = &request.svg else {
                    return Ok(None);
                };
                if !pm_builtins::media_import::is_svg_path(path) {
                    return Ok(None);
                }
                let root = published
                    .snapshot
                    .root()
                    .ok_or_else(|| Error::invalid("Open a project first."))?;
                let comp = options
                    .comp
                    .clone()
                    .or_else(|| published.snapshot.open_comp());
                let node = pm_kernel::model::comp_node(root, comp.as_deref())
                    .ok_or_else(|| Error::invalid("The target composition was removed."))?;
                let number = |key: &str, fallback| {
                    node.get(key)
                        .and_then(|n| n.to_value().as_f64())
                        .unwrap_or(fallback)
                };
                let place = pm_builtins::svg_import::Placement {
                    file: &name,
                    source: Some(path),
                    asset,
                    at: options.at,
                    duration: (number("dur", 5.) - options.at).max(1. / number("fps", 30.)),
                    center: (number("w", 1920.) / 2., number("h", 1080.) / 2.),
                    index: None,
                    track: None,
                    comp,
                    update: None,
                };
                let bytes = std::fs::read(original.path()).map_err(failed)?;
                if options.image {
                    let size = pm_media::image::svg::SvgDocument::from_data(&bytes)
                        .map_err(failed)?
                        .size();
                    pm_builtins::svg_import::flat_image(asset, &name, size, &place)
                        .map(|(layer, command)| Some((layer, command, None)))
                        .map_err(Error::invalid)
                } else {
                    pm_builtins::svg_import::plan(&bytes, place)
                        .map(|(notice, command)| Some((notice.layer, command, Some(notice.notes))))
                        .map_err(Error::invalid)
                }
            };
        let same_bytes = |entry: &pm_kernel::project_io::MediaEntry| {
            use pm_kernel::project_io::MediaSource::{Embedded, File, Memory};
            match &entry.source {
                File { sha256, .. } | Embedded { sha256, .. } => {
                    sha256.as_deref() == Some(original.hash())
                }
                Memory(_) => false,
            }
        };
        if request.replace.is_none()
            && let Some(entry) = published.media.iter().find(|entry| {
                same_bytes(entry) && project["assets"][entry.id.to_string()].is_object()
            })
        {
            let asset = entry.id.to_string();
            let Some((layer, command, report)) = placement(&asset)? else {
                return Ok(imported(
                    "already_imported",
                    asset,
                    request.frozen.revision,
                    None,
                    None,
                ));
            };
            let reply = self
                .kernel
                .call(
                    &request.frozen.project_id,
                    pm_kernel::Request::new(
                        pm_kernel::Caller::realm(request.writer, 1, pm_kernel::Origin::Mcp),
                        pm_kernel::Call::Transact {
                            label: Some("Import SVG".into()),
                            expected_revision: Some(published.revision()),
                            body: pm_kernel::WriteBody::Commands(vec![command]),
                        },
                    )
                    .with_document(published.snapshot.doc_id),
                )
                .wait()
                .ok_or_else(|| Error::unavailable("The app is closing."))?
                .map_err(Error::kernel)?;
            if let pm_kernel::Reply::Throw(error) = &reply.reply {
                return Err(Error::kernel(error));
            }
            return Ok(imported(
                "already_imported",
                asset,
                reply.revision,
                Some(layer),
                report,
            ));
        }
        let id = request
            .replace
            .clone()
            .unwrap_or_else(|| pm_kernel::new_id("asset"));
        let previous = request
            .replace
            .as_ref()
            .and_then(|asset| published.media.get(asset))
            .map(|entry| archive.retain_entry(entry))
            .transpose()
            .map_err(failed)?;
        let mut metadata = json!({"name":name,"kind":kind,"mimeType":mime,"fingerprint":fingerprint,
            "sourcePath":path,"size":size,"w":width.unwrap_or(0.),"h":height.unwrap_or(0.),
            "dur":duration.unwrap_or(0.),"hasAudio":has_audio,"persisted":true});
        if kind == "model" {
            metadata["format"] = json!(
                retained_path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
            );
        }
        if kind == "video" {
            metadata["audioDur"] = json!(
                probe
                    .as_ref()
                    .and_then(|probe| pm_media::facts::audio_duration(probe, timing))
                    .unwrap_or(0.)
            );
        }
        // Every audio stream of a multi-track file is listed and heard, as
        // when a person imports it; a relink keeps what was heard.
        let streams = probe
            .as_ref()
            .map(pm_media::facts::audio_streams)
            .unwrap_or_default();
        if let Some(asset) = &request.replace {
            let old = published
                .snapshot
                .root()
                .and_then(|root| root.get("assets")?.get(asset)?.get("audioStreams"))
                .and_then(|streams| {
                    serde_json::from_str(&pm_model::json::to_canonical_string(&streams.to_value()))
                        .ok()
                });
            pm_builtins::media_import::relink_streams(
                &mut metadata,
                old.as_ref(),
                &streams,
                previous.as_ref(),
                &original,
            );
        } else if let Some(streams) = pm_media::facts::asset_audio_streams(&streams) {
            metadata["audioStreams"] = streams;
        }
        // As a person's import: a new clip's times address the file's
        // presentation; a replaced asset keeps the reading it was edited with.
        if request.replace.is_none() && matches!(kind, "video" | "audio") {
            metadata["timing"] = json!(pm_media::clip::ClipTiming::imported());
            pm_builtins::media_import::mark_new_video(
                &mut metadata,
                video.and_then(|v| pm_media::interpret::camera_log_record(&v.color)),
            );
        }
        let (layer, place, report) = placement(&id)?
            .map_or((None, vec![], None), |(layer, command, report)| {
                (Some(layer), vec![command], report)
            });
        let revision = self.admit(
            request, &published, &id, &metadata, original, previous, place,
        )?;
        let status = if request.replace.is_some() {
            "replaced"
        } else {
            "imported"
        };
        Ok(imported(status, id, revision, layer, report))
    }
}
impl EngineJobs {
    /// An image sequence, as File ▸ Import Image Sequence imports it
    /// (`pm_builtins::media_import::choose_image_sequence`): one clip read in
    /// place, its numbered files at `fps`, its manifest retained as its
    /// original. Replacing an asset with one relinks it to these files.
    fn import_sequence(&self, request: &MediaImport, fps: f64) -> Result<ImportedMedia> {
        use pm_builtins::media_import::{SEQUENCE_MIME, choose_image_sequence};
        let chosen = choose_image_sequence(&request.path, fps, &AtomicBool::new(false))
            .map_err(Error::invalid)?
            .ok_or_else(|| Error::unavailable("The import was cancelled."))?;
        let project = &request.frozen.project;
        if let Some(asset) = &request.replace
            && project["assets"][asset]["kind"] != "video"
        {
            return Err(Error::invalid(
                "Replace media with a file of the same kind.",
            ));
        }
        let size = std::fs::metadata(&chosen.path).map_err(failed)?.len();
        let fingerprint = fingerprint(&chosen.path, size).map_err(failed)?;
        let archive = Archive::open(&self.profile).map_err(failed)?;
        let original = archive
            .retain_path(&chosen.path, SEQUENCE_MIME, &AtomicBool::new(false))
            .map_err(failed)?;
        let mut metadata = chosen.asset.clone();
        metadata["mimeType"] = json!(SEQUENCE_MIME);
        metadata["fingerprint"] = json!(fingerprint);
        let number = |key: &str| metadata[key].as_f64();
        let imported = |status, asset: String, revision| ImportedMedia {
            status,
            asset,
            name: metadata["name"].as_str().unwrap_or_default().to_owned(),
            kind: "video".into(),
            width: number("w"),
            height: number("h"),
            duration: number("dur"),
            has_audio: false,
            fingerprint: fingerprint.clone(),
            revision,
            note: chosen.missing.clone(),
            layer: None,
            svg_report: None,
        };
        let published = self.published(&request.frozen)?;
        // The same frames at the same rate are the same manifest bytes.
        if request.replace.is_none()
            && let Some(entry) = published.media.iter().find(|entry| {
                use pm_kernel::project_io::MediaSource::{Embedded, File};
                matches!(&entry.source, File { sha256, .. } | Embedded { sha256, .. }
                    if sha256.as_deref() == Some(original.hash()))
                    && project["assets"][entry.id.to_string()].is_object()
            })
        {
            return Ok(imported(
                "already_imported",
                entry.id.to_string(),
                request.frozen.revision,
            ));
        }
        let id = request
            .replace
            .clone()
            .unwrap_or_else(|| pm_kernel::new_id("asset"));
        let previous = request
            .replace
            .as_ref()
            .and_then(|asset| published.media.get(asset))
            .map(|entry| archive.retain_entry(entry))
            .transpose()
            .map_err(failed)?;
        let revision = self.admit(
            request,
            &published,
            &id,
            &metadata,
            original,
            previous,
            vec![],
        )?;
        let status = if request.replace.is_some() {
            "replaced"
        } else {
            "imported"
        };
        Ok(imported(status, id, revision))
    }

    /// Admits the asset `id` with `metadata` and its retained `original`
    /// (replacing `previous`) into the project as one media edit; answers
    /// the project's revision.
    fn admit(
        &self,
        request: &MediaImport,
        published: &Published,
        id: &str,
        metadata: &serde_json::Value,
        original: pm_kernel::media_archive::Original,
        previous: Option<pm_kernel::media_archive::Original>,
        place: Vec<pm_kernel::Command>,
    ) -> Result<u64> {
        let catalog =
            pm_panel_media::Catalog::published(published).map_err(|e| failed(format!("{e:?}")))?;
        let edit = catalog
            .prepare_import(
                &catalog.stamp,
                vec![pm_panel_media::StoredAsset {
                    id: id.to_owned(),
                    metadata: pm_model::json::parse(&metadata.to_string()).map_err(failed)?,
                    original_version: original.version().into(),
                }],
                request.folder.clone(),
                request.replace.clone(),
                &[],
            )
            .map_err(|e| match e {
                pm_panel_media::Error::MissingItem => {
                    Error::invalid("Choose an existing media folder.")
                }
                other => failed(format!("{other:?}")),
            })?;
        let expected = published
            .snapshot
            .root()
            .and_then(|root| root.get("assets"))
            .and_then(|assets| assets.get(id))
            .map(pm_model::Node::to_value);
        let writer = pm_kernel::Caller::realm(request.writer, 1, pm_kernel::Origin::Mcp);
        let ack = self
            .kernel
            .call(
                &request.frozen.project_id,
                edit.request_with_media(
                    writer,
                    vec![pm_kernel::MediaBinding {
                        asset: id.to_owned(),
                        expected,
                        original,
                        previous,
                    }],
                    place,
                ),
            )
            .wait()
            .ok_or_else(|| Error::unavailable("The app is closing."))?
            .map_err(Error::kernel)?;
        if let pm_kernel::Reply::Throw(error) = &ack.reply {
            return Err(Error::kernel(error));
        }
        Ok(ack.revision)
    }

    /// A `.cube` or `.3dl` file, read as Apply LUT… reads it and kept in the
    /// media archive, becomes a `lut` asset; `add_effect applyColorLut` with
    /// `inputs: {lut: {kind: "asset", assetId}}` applies it.
    fn import_lut(&self, request: &MediaImport, size: u64) -> Result<ImportedMedia> {
        let path = &request.path;
        if request.replace.is_some() {
            return Err(Error::invalid(
                "Relink a LUT by importing it, then set_effect on the existing effect with \
                 patch {\"inputs\":{\"lut\":{\"kind\":\"asset\",\"assetId\":\"<new asset>\"}}}.",
            ));
        }
        let retained = crate::colour::retain_lut(&self.profile, path).map_err(Error::invalid)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fingerprint = fingerprint(path, size).map_err(failed)?;
        let id = pm_kernel::new_id("lut");
        let asset = crate::colour::lut_asset(&name, &retained);
        let writer = pm_kernel::Caller::realm(request.writer, 1, pm_kernel::Origin::Mcp);
        let ack = self
            .kernel
            .call(
                &request.frozen.project_id,
                pm_kernel::Request::new(
                    writer,
                    pm_kernel::Call::Transact {
                        label: Some("Import LUT".into()),
                        body: pm_kernel::WriteBody::Commands(vec![
                            pm_kernel::MediaCommand::AddAsset {
                                asset_id: id.clone(),
                                asset,
                            }
                            .into(),
                        ]),
                        expected_revision: Some(request.frozen.revision),
                    },
                )
                .with_document(request.frozen.document_id),
            )
            .wait()
            .ok_or_else(|| Error::unavailable("The app is closing."))?
            .map_err(Error::kernel)?;
        if let pm_kernel::Reply::Throw(error) = &ack.reply {
            return Err(Error::kernel(error));
        }
        Ok(ImportedMedia {
            status: "imported",
            asset: id,
            name,
            kind: "lut".into(),
            width: None,
            height: None,
            duration: None,
            has_audio: false,
            fingerprint,
            revision: ack.revision,
            note: None,
            layer: None,
            svg_report: None,
        })
    }
}
/// The last thing the agent said, which is what a caller wants at a glance.
fn thread_summary(thread: &Value) -> Value {
    let messages = thread["conversation"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    pm_agents::conversation::for_agent(messages)
        .into_iter()
        .rev()
        .find(|message| message.role == "assistant")
        .map_or(Value::Null, |message| json!(message.text))
}
fn describe_thread(thread: &Value) -> Value {
    let settings = |key: &str| thread[key].clone();
    let status = thread["lastRunStatus"].as_str().unwrap_or("idle");
    json!({"threadId":thread["id"],"title":thread["title"],"updatedAt":thread["updatedAt"],
        "provider":settings("provider"),"model":settings("model"),
        "reasoningEffort":settings("reasoningEffort"),"access":thread["access"].as_str().unwrap_or("project"),
        "busy":matches!(status, "queued" | "running" | "waiting"),"runId":thread["lastRunId"],
        "status":status,"summary":thread_summary(thread)})
}
impl ThreadArchive for EngineJobs {
    fn read(&self, tool: &str, project: Option<&str>, args: &Value) -> Result<Value> {
        use pm_kernel::profile::{ProfileCall, ProfileReply};
        let project_id = project.unwrap_or("builtin-application");
        let reply = self
            .kernel
            .profile(ProfileCall::AgentGet {
                application: project.is_none(),
                key: format!("agentThreads.{project_id}"),
            })
            .wait()
            .ok_or_else(|| Error::invalid("Agent storage is unavailable."))?
            .map_err(|error| Error::invalid(error.to_string()))?;
        let ProfileReply::AgentValue(archive) = reply else {
            return Err(Error::invalid("Agent storage is unavailable."));
        };
        let archive = archive.unwrap_or_else(|| json!({"threads":[]}));
        let threads = archive["threads"].as_array().map_or(&[][..], Vec::as_slice);
        let count = |key: &str, default: usize| args[key].as_u64().map_or(default, |n| n as usize);
        let offset = count("offset", 0);
        if tool == "thread_list" {
            let limit = count("limit", 30);
            let page = threads.iter().skip(offset).take(limit);
            return Ok(
                json!({"threads":page.map(describe_thread).collect::<Vec<_>>(),
                "total":threads.len(),
                "nextOffset":(offset + limit < threads.len()).then_some(offset + limit)}),
            );
        }
        let thread = threads
            .iter()
            .find(|thread| thread["id"] == args["threadId"])
            .ok_or_else(|| Error::invalid("This thread does not exist in the current project."))?;
        let conversation = thread["conversation"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let limit = count("limit", 20);
        let start = count("textOffset", 0);
        let width = count("maxCharsPerMessage", 12_000).min(160_000 / limit);
        let messages = conversation
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(position, message)| {
                let source = pm_agents::conversation::message_text(message)
                    .encode_utf16()
                    .collect::<Vec<_>>();
                let end = (start + width).min(source.len());
                let text = String::from_utf16_lossy(source.get(start..end).unwrap_or_default());
                let role = if message["role"] == "trace" {
                    json!("assistant")
                } else {
                    message["role"].clone()
                };
                json!({"position":position,"role":role,"text":text,"truncated":end < source.len(),
                "nextTextOffset":(end < source.len()).then_some(end)})
            })
            .collect::<Vec<_>>();
        Ok(
            json!({"thread":describe_thread(thread),"messages":messages,"activity":"","questions":[],
            "nextOffset":(offset + limit < conversation.len()).then_some(offset + limit)}),
        )
    }
}
impl MediaRegistry for EngineJobs {
    fn state(&self, project: &str, asset: &str) -> MediaState {
        let Some(published) = self.kernel.published(project) else {
            return MediaState::default();
        };
        let record = published
            .snapshot
            .root()
            .and_then(|root| root.get("assets")?.get(asset).map(|r| r.to_value()));
        let linked = || {
            let record = record.as_ref()?;
            let path = record.get("sourcePath").or_else(|| record.get("path"))?;
            Some(Path::new(&*path.as_js_string()?.to_string_lossy()).is_file())
        };
        // What the import recorded: an insert keeps a file's sound (it was
        // always placed silent) and its length.
        let field = |key: &str| record.as_ref().and_then(|r| r.get(key).cloned());
        MediaState {
            available: published.media.get(asset).is_some() || linked() == Some(true),
            has_audio: field("hasAudio").and_then(|v| v.as_bool()).unwrap_or(false),
            duration: field("dur").and_then(|v| v.as_f64()).filter(|d| *d > 0.),
            ..Default::default()
        }
    }
}

/// A media file's peak envelope and loudness blocks, decoded once and kept
/// (the last few files, keyed by file, size, change time, streams and
/// timing): every waveform read of the same media slices them instead of
/// decoding the whole file again (w227: up to 4.6 s a read in a reel pass).
type Measured = Arc<(Vec<f64>, f64, pm_audio::loudness::Blocks)>;
fn measured_audio(
    path: &std::path::Path,
    streams: &[Option<usize>],
    timing: pm_media::clip::ClipTiming,
    buckets: f64,
) -> Result<Measured> {
    static KEPT: Mutex<Vec<(String, Measured)>> = Mutex::new(Vec::new());
    let stamp = std::fs::metadata(path)
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    let key = format!("{path:?}|{stamp:?}|{streams:?}|{timing:?}|{buckets}");
    if let Some((_, hit)) = KEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(k, _)| *k == key)
    {
        return Ok(hit.clone());
    }
    let (envelope, rate) = pm_audio::waveform::clip_envelope(path, streams, timing, buckets)
        .map_err(|_| Error::invalid("This media has no audio."))?;
    let blocks = pm_audio::loudness::clip_blocks(path, streams, timing)
        .map_err(|_| Error::invalid("This media has no audio."))?;
    let measured: Measured = Arc::new((envelope.into_iter().map(f64::from).collect(), rate, blocks));
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|(k, _)| *k != key);
    if kept.len() >= 6 {
        kept.remove(0);
    }
    kept.push((key, measured.clone()));
    Ok(measured)
}

/// The loudness of each span of a measured programme (its 100 ms blocks
/// from `origin` seconds, its peaks at `rate` per second, linear) and of each
/// group of spans read together, as `{spans, groups}`.
fn span_loudness(
    blocks: &pm_audio::loudness::Blocks,
    origin: f64,
    peaks: &[f64],
    rate: f64,
    peak_key: &str,
    spans: &[(f64, f64, Option<String>)],
) -> Value {
    let block = |t: f64, up: bool| -> usize {
        let x = ((t - origin) * 10.).max(0.);
        (if up { x.ceil() } else { x.floor() }) as usize
    };
    let peak = |a: f64, b: f64| -> f64 {
        let lo = (((a - origin) * rate).floor().max(0.) as usize).min(peaks.len());
        let hi = (((b - origin) * rate).ceil().max(0.) as usize).clamp(lo, peaks.len());
        peaks[lo..hi].iter().copied().fold(0., f64::max)
    };
    let db = |v: Option<f64>| v.map(|x| (x * 10.).round() / 10.);
    let peak_db = |p: f64| (p > 1e-9).then(|| (20. * p.log10() * 10.).round() / 10.);
    let mut out = vec![];
    let mut groups: Vec<(String, Vec<(usize, usize)>, f64, f64, usize)> = vec![];
    for (a, b, g) in spans {
        let range = (block(*a, false), block(*b, true));
        let r = blocks.spans(&[range]);
        let p = peak(*a, *b);
        let mut v = json!({"start": a, "end": b, "integratedLufs": db(r.integrated), "shortTermMaxLufs": db(r.short_term_max),
            "momentaryMaxLufs": db(r.momentary_max)});
        v[peak_key] = json!(peak_db(p));
        if let Some(g) = g {
            v["group"] = json!(g);
            match groups.iter_mut().find(|x| &x.0 == g) {
                Some(x) => {
                    x.1.push(range);
                    x.2 += b - a;
                    x.3 = x.3.max(p);
                    x.4 += 1;
                }
                None => groups.push((g.clone(), vec![range], b - a, p, 1)),
            }
        }
        out.push(v);
    }
    let groups: Vec<Value> = groups
        .iter()
        .map(|(g, ranges, seconds, p, n)| {
            let r = blocks.spans(ranges);
            let mut v = json!({"group": g, "spans": n, "seconds": (seconds * 100.).round() / 100., "integratedLufs": db(r.integrated),
                "shortTermMaxLufs": db(r.short_term_max), "momentaryMaxLufs": db(r.momentary_max)});
            v[peak_key] = json!(peak_db(*p));
            v
        })
        .collect();
    json!({"spans": out, "groups": groups})
}
/// The file a media request plays and the streams and timing its clip
/// hears.
fn heard(
    jobs: &EngineJobs,
    request: &MediaRequest,
) -> Result<(PathBuf, Vec<Option<usize>>, pm_media::clip::ClipTiming)> {
    let path = jobs.original(request)?;
    let published = jobs.published(&request.snapshot)?;
    let record = request
        .asset
        .as_ref()
        .and_then(|asset| asset["id"].as_str())
        .and_then(|id| published.snapshot.root()?.get("assets")?.get(id));
    let streams = pm_audio::graph::selected_streams(record);
    if streams.is_empty() {
        return Err(Error::invalid("This media's audio streams are all off."));
    }
    // A file read by path is heard as it would play once imported (w262:
    // a camera whose picture starts a frame after its sound aligned a frame
    // apart by path and by asset).
    let timing = match record {
        Some(_) => pm_audio::graph::clip_timing(record),
        None => pm_media::clip::ClipTiming::of_asset(Some(pm_media::clip::ClipTiming::imported() as f64)),
    };
    Ok((path, streams, timing))
}

impl EngineHook for EngineJobs {
    fn prepare_definitions(&self, project: &str, document: u64, revision: u64) -> Result<()> {
        let published = self
            .kernel
            .published(project)
            .filter(|p| p.snapshot.doc_id == document && p.revision() == revision)
            .ok_or_else(|| Error::conflict("The project changed while loading its effects"))?;
        self.resources(&published, true, &|| false)
            .map(|_| ())
            .map_err(|error| Error::invalid(error.to_string()))
    }

    fn eval_registrations(&self, project: &str, document: u64, revision: u64) -> Result<Value> {
        use pm_protocol::definitions::DefinitionKind;
        let published = self.published_at(project, document, revision)?;
        let resources = self.resources(&published, true, &never).map_err(failed)?;
        let host = self
            .extensions
            .lock()
            .unwrap()
            .get(&document)
            .map(|entry| (entry.host.clone(), entry.v4.clone()));
        let mut owners = std::collections::BTreeMap::<String, String>::new();
        let mut panels = Vec::new();
        if let Some((host, runtime)) = host {
            let publication = host.publication();
            for (extension, definitions) in publication.provides {
                for id in definitions {
                    owners.insert(id, extension.clone());
                }
            }
            if let Some(contributions) = publication.contributions {
                for panel in contributions["panels"].as_array().into_iter().flatten() {
                    if let (Some(id), Some(owner)) =
                        (panel["id"].as_str(), panel["ownerId"].as_str())
                    {
                        panels.push(json!({"id":id,"extension":owner,"parameters":[]}));
                    }
                }
            }
            for (owner, definition) in runtime.iter().flat_map(|rt| rt.extension_effects()) {
                owners.insert(definition.id.as_str().into(), owner);
            }
        }
        let definitions = |kind| {
            resources.definitions.iter().filter(|def| def.kind == kind).map(|def| {
            let id = def.id.as_str();
            json!({"id":id,"extension":owners.get(id),"parameters":def.params.iter().map(|param|param.key()).collect::<Vec<_>>()})
        }).collect::<Vec<_>>()
        };
        Ok(
            json!({"registeredEffects":definitions(DefinitionKind::Effect),
            "registeredTransitions":definitions(DefinitionKind::Transition),"registeredPanels":panels}),
        )
    }

    fn extension_probe(
        &self,
        project: &str,
        document: u64,
        revision: u64,
        ids: &[String],
    ) -> Result<Value> {
        use pm_protocol::definitions::DefinitionKind;
        let published = self.published_at(project, document, revision)?;
        let resources = self.resources(&published, true, &never).map_err(failed)?;
        let registrations = self.eval_registrations(project, document, revision)?;
        let owned = ["registeredEffects", "registeredTransitions"]
            .into_iter()
            .flat_map(|key| registrations[key].as_array().into_iter().flatten())
            .filter(|row| {
                row["extension"]
                    .as_str()
                    .is_some_and(|id| ids.iter().any(|expected| expected == id))
            })
            .filter_map(|row| row["id"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        // Authored definitions are namespaced by the optional registration
        // origin in a live window. Do not infer ownership from source files.
        let mut probes = Vec::new();
        for definition in &resources.definitions {
            if matches!(
                definition.kind,
                DefinitionKind::Effect | DefinitionKind::Transition
            ) && owned.contains(definition.id.as_str())
            {
                probes.push(crate::effect_lab::probe(definition).map_err(failed)?);
            }
        }
        Ok(json!(probes))
    }

    fn measure_frame_time(
        &self,
        project: &str,
        document: u64,
        revision: u64,
        args: &Value,
    ) -> Result<Value> {
        let target = args["target"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::invalid("Name the enabled effect or transition to measure."))?;
        let times = args["times"]
            .as_array()
            .filter(|times| !times.is_empty() && times.len() <= 24)
            .ok_or_else(|| Error::invalid("Supply from 1 to 24 frame times."))?;
        let samples = args["samples"]
            .as_u64()
            .filter(|n| (1..=32).contains(n))
            .ok_or_else(|| Error::invalid("Choose from 1 to 32 paired measurements."))?;
        let width = args["width"]
            .as_u64()
            .filter(|n| (160..=1920).contains(n))
            .ok_or_else(|| Error::invalid("Choose an output width from 160 to 1920."))?
            as u32;
        let published = self.published_at(project, document, revision)?;
        let comp = published.snapshot.render_comp();
        let comp = comp.as_str();
        let original = &published.snapshot.document;
        let mut raw: Value = serde_json::from_str(&to_canonical_string(
            &original
                .to_value()
                .ok_or_else(|| Error::invalid("Missing composition"))?,
        ))
        .map_err(failed)?;
        // The stored document keeps every composition, the main one included,
        // under comps; a document without that entry keeps its layers at the root.
        let project_node = if raw["comps"].get(comp).is_some() {
            &mut raw["comps"][comp]
        } else {
            &mut raw
        };
        let w = project_node["w"].as_f64().unwrap_or(1920.);
        let h = project_node["h"].as_f64().unwrap_or(1080.);
        let height = (h * f64::from(width) / w).round().clamp(2., 1920.) as u32;
        let mut active = Vec::new();
        for layer in project_node["layers"].as_array_mut().into_iter().flatten() {
            if layer["on"] == false {
                continue;
            }
            let from = layer["from"].as_f64().unwrap_or_default();
            let end = from + layer["dur"].as_f64().unwrap_or_default();
            for effect in layer["fx"].as_array_mut().into_iter().flatten() {
                if (effect["type"] == target || effect["id"] == target) && effect["on"] != false {
                    effect["on"] = json!(false);
                    active.push((from, end));
                }
            }
            for edge in ["transitionIn", "transitionOut"] {
                if layer[edge]["type"] == target {
                    let duration = layer[edge]["dur"].as_f64().unwrap_or_default();
                    active.push(if edge == "transitionIn" {
                        (from, from + duration)
                    } else {
                        (end - duration, end)
                    });
                    layer[edge] = Value::Null;
                }
            }
        }
        if active.is_empty() {
            return Err(Error::invalid(format!(
                "{target} is not a switched-on effect or transition of a switched-on layer in composition {comp}. Name an effect type, effect id or transition type the composition uses."
            )));
        }
        let times = times
            .iter()
            .map(|time| {
                time.as_f64()
                    .filter(|time| {
                        time.is_finite()
                            && active.iter().any(|(from, end)| time >= from && time < end)
                    })
                    .ok_or_else(|| {
                        Error::invalid(format!("{target} is not active at frame time {time}."))
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut disabled = pm_model::Document::new(
            Some(pm_model::json::parse(&raw.to_string()).map_err(failed)?),
            revision + 1,
        );
        disabled.set_saving_app_version(original.saving_app_version().map(str::to_owned));
        let resources = self.resources(&published, true, &never).map_err(failed)?;
        let media = crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&self.profile),
        )
        .map_err(failed)?;
        let resolver = pm_render::MapResolver {
            paths: media.catalog.originals.into_iter().collect(),
            ..Default::default()
        };
        let mut renderer = pm_render::Renderer::headless().map_err(failed)?;
        let failures = renderer
            .set_document_effects(original, &resources.definitions)
            .map_err(failed)?;
        if !failures.is_empty() || !renderer.missing_effects().is_empty() {
            return Err(Error::invalid(
                "Some effects failed to load. Fix the definitions before timing the project.",
            ));
        }
        let mut request =
            pm_render::RenderRequest::sized(Size::new(width, height), Precision::Float16);
        request.export = true;
        let mut enabled_ms = Vec::new();
        let mut disabled_ms = Vec::new();
        for time in times {
            let ticks =
                Ticks::new(pm_time::ticks_from_seconds(time).map_err(failed)?).map_err(failed)?;
            let mut render = |tree: &pm_model::Document| -> Result<f64> {
                let started = Instant::now();
                let frame = renderer
                    .render(tree, comp, ticks, &request, &resolver)
                    .map_err(failed)?;
                if !frame.failures.is_empty() {
                    return Err(Error::invalid(format!(
                        "Frame {time} failed: {:?}",
                        frame.failures
                    )));
                }
                renderer.wait_idle();
                let ms = started.elapsed().as_secs_f64() * 1000.;
                renderer.recycle(frame);
                Ok(ms)
            };
            render(original)?;
            render(&disabled)?;
            for i in 0..samples {
                if i % 2 == 0 {
                    enabled_ms.push(render(original)?);
                    disabled_ms.push(render(&disabled)?);
                } else {
                    disabled_ms.push(render(&disabled)?);
                    enabled_ms.push(render(original)?);
                }
            }
        }
        self.published_at(project, document, revision)?;
        Ok(json!({"revision":revision,"enabledMs":enabled_ms,"disabledMs":disabled_ms}))
    }

    fn render_effect_lab(
        &self,
        request: &pm_mcp::effect_lab::Request,
        context: &pm_mcp::effect_lab::Context,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<pm_mcp::services::ToolOutput> {
        use pm_mcp::effect_lab::Backdrop;
        let deadline = Instant::now() + EXTENSIONS_WAIT;
        let stop = || cancelled() || Instant::now() >= deadline;

        let backdrop = if let Backdrop::Composition {
            composition_id,
            time,
        } = &request.backdrop
        {
            let frozen = context
                .project
                .as_ref()
                .ok_or_else(|| Error::invalid("Open the backdrop's project first."))?;
            let mut published =
                (*self.published_at(&frozen.id, frozen.document, frozen.revision)?).clone();
            published.snapshot =
                pm_mcp::automation::composition_snapshot(&published.snapshot, composition_id)?;
            let published = Arc::new(published);
            let root = published
                .snapshot
                .root()
                .ok_or_else(|| Error::invalid("No open project"))?;
            let comp = pm_kernel::model::comp_node(root, Some(composition_id)).unwrap_or(root);
            let number = |key| comp.get(key).and_then(|value| value.to_value().as_f64());
            let duration = number("dur").unwrap_or(10.);
            if *time >= duration {
                return Err(Error::invalid(
                    "Choose a time within the backdrop composition.",
                ));
            }
            let resources = self.resources(&published, true, &stop).map_err(failed)?;
            std::fs::create_dir_all(&self.cache)?;
            Some(
                frame(
                    self,
                    &published,
                    number("fps").unwrap_or(30.),
                    *time,
                    Size::new(request.width, request.height),
                    MCP_LOOK,
                    &stop,
                    Capture::AgentStill,
                    resources,
                )
                .map_err(failed)?,
            )
        } else {
            None
        };
        let definition = self.lab_definition(request, context, &stop)?;
        crate::effect_lab::render(request, context, &definition, backdrop.as_deref(), &stop)
            .map_err(|error| Error::invalid(error.to_string()))
    }
    fn capture(&self, _: &CaptureRequest) -> Result<Value> {
        Err(Error::invalid("Frame capture needs a frozen project"))
    }
    fn scene3d_assets(
        &self,
        frozen: &FrozenProject,
    ) -> Result<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        let published = self.published(frozen)?;
        let media = crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&self.profile),
        )
        .map_err(failed)?;
        Ok(Arc::new(pm_scene3d::geometry::FileAssets::new(
            media.catalog.originals.into_iter().collect(),
        )))
    }
    fn capture_snapshot(&self, request: &CaptureRequest, frozen: &FrozenProject) -> Result<Value> {
        self.capture_snapshot_until(request, frozen, &Stop::default())
    }
    fn capture_snapshot_until(&self, request: &CaptureRequest, frozen: &FrozenProject, stop: &Stop) -> Result<Value> {
        let stop = || stop.now();
        let published = self.published(frozen)?;
        let project = &frozen.project;
        let (w, h) = (
            project["w"].as_f64().unwrap_or(1920.),
            project["h"].as_f64().unwrap_or(1080.),
        );
        let fps = project["fps"].as_f64().unwrap_or(30.);
        // Electron's snapshot width is a maximum: small compositions retain
        // their authored pixel grid instead of being enlarged for an agent.
        let scale = (f64::from(request.width.clamp(160, 8192)) / w).min(1.0);
        let width = (w * scale).round().max(2.0) as u32;
        let height = (h * scale).round().max(2.0) as u32;
        std::fs::create_dir_all(&self.cache)?;
        // render_frames is a look at the project: offline media draws the
        // Media Offline card. Nothing caches these stills.
        let resources = self.resources(&published, true, &stop).map_err(failed)?;
        let size = Size::new(width, height);
        let images: Vec<String> = frames_side_by_side(
            self,
            &published,
            fps,
            &request.times,
            size,
            Capture::AgentStill,
            &resources,
            None,
            &stop,
        )
        .map_err(failed)?
        .iter()
        .map(|bytes| format!("data:image/png;base64,{}", base64(bytes)))
        .collect();
        // Stopped: the frames finished by then, in order.
        Ok(json!({"times":request.times[..images.len()],"images":images}))
    }
    fn resolve_media(&self, request: &MediaRequest) -> Result<MediaSource> {
        let path = self.original(request)?;
        let timing = pm_media::probe::probe_timing(&path).map_err(failed)?;
        Ok(MediaSource {
            asset: request.asset.clone().unwrap_or_default(),
            duration: seconds(timing.duration_us),
            proxy: false,
            layer: None,
        })
    }
    fn probe(&self, request: &MediaRequest, _: &MediaSource) -> Result<Probe> {
        let probe = pm_media::probe::probe(&self.original(request)?)
            .map_err(failed)?
            .probe;
        let fps = probe.video.as_ref().and_then(|video| {
            video
                .nominal_rate
                .as_ref()
                .map(|rate| rate.rate.num() as f64 / rate.rate.den() as f64)
        });
        let video = probe
            .video
            .iter()
            .map(|video| {
                // How the picture is encoded (log curves included) and turned.
                let colour = &video.color.interpreted;
                // The picture's own frames and span (w262: agents worked the
                // frame count out from the container's length and came out a
                // frame or two short at 29.97).
                let [num, den] = video.timebase;
                let at = |pts: i64| (den != 0).then(|| (pts as f64 * num as f64 / den as f64 * 1e6).round() / 1e6);
                json!({"index":probe.video_stream,"codec":video.codec.codec,"width":video.width,
                    "height":video.height,"fps":fps,"frames":video.frames,
                    "pictureStart":at(video.start_pts),"pictureEnd":at(video.end_pts),"alpha":video.alpha.is_some(),
                    "rotation":video.rotation.unwrap_or(0.),"variableRate":video.variable_rate,
                    "color":{"primaries":colour.primaries,"transfer":colour.transfer,
                        "matrix":colour.matrix,"range":colour.range,"bitDepth":colour.bit_depth,
                        "hdr":video.color.hdr.as_ref().map(|h| h.label())}})
            })
            .collect();
        let mut audio = vec![];
        let mut other = 0;
        for stream in &probe.streams {
            match &stream.audio {
                Some(a) => audio.push(json!({"index":stream.index,"codec":a.codec,
                    "sampleRate":a.sample_rate,"channels":a.channels})),
                None if Some(stream.index) != probe.video_stream => other += 1,
                None => {}
            }
        }
        let duration = seconds(probe.duration_us);
        Ok(Probe {
            format: Some(probe.container.clone()),
            duration,
            start: seconds(probe.start_us).unwrap_or(0.),
            bitrate_kbps: duration
                .filter(|d| *d > 0.)
                .map(|d| probe.size as f64 * 8. / d / 1000.),
            video,
            audio,
            other_streams: other,
        })
    }
    /// Scene changes in a window of source footage: small frames at two a
    /// second (fewer on long windows) compared by a coarse luma grid and
    /// histogram; a sharp change starts a new visual state. Picks the longest
    /// states (up to `maximum`), each at its middle, with when it began.
    fn scan(&self, r: &pm_mcp::media_tools::ScanRequest) -> Result<pm_mcp::media_tools::Scan> {
        use pm_mcp::media_tools::{Scan, ScanPick};
        let span = (r.end - r.start).max(0.);
        let step = (span / 240.).max(0.5);
        let times: Vec<f64> = (0..)
            .map(|i| r.start + i as f64 * step)
            .take_while(|t| *t < r.end - 1e-3)
            .collect();
        if times.is_empty() {
            return Ok(Scan {
                picks: vec![],
                distinct_states: 0,
            });
        }
        let frames = self.source_frames(&r.request, &times, (64, 36))?;
        // A frame's look: the mean luma of a 4×4 grid and a 16-bin histogram.
        let look = |(pixels, w, h): &Rgba| -> Vec<f64> {
            let (w, h) = (*w as usize, *h as usize);
            let mut grid = vec![0f64; 16];
            let mut bins = vec![0f64; 16];
            let mut counts = vec![0f64; 16];
            for y in 0..h {
                for x in 0..w {
                    let at = (y * w + x) * 4;
                    let Some(p) = pixels.get(at..at + 3) else {
                        continue;
                    };
                    let luma =
                        (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.;
                    let cell = (y * 4 / h.max(1)) * 4 + x * 4 / w.max(1);
                    grid[cell] += luma;
                    counts[cell] += 1.;
                    bins[((luma * 16.) as usize).min(15)] += 1.;
                }
            }
            let total = (w * h).max(1) as f64;
            grid.iter()
                .zip(&counts)
                .map(|(sum, n)| sum / n.max(1.))
                .chain(bins.iter().map(|b| b / total))
                .collect()
        };
        let looks: Vec<Vec<f64>> = frames.iter().map(look).collect();
        let distance = |a: &[f64], b: &[f64]| {
            a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>() / a.len() as f64
        };
        let diffs: Vec<f64> = looks
            .windows(2)
            .map(|pair| distance(&pair[0], &pair[1]))
            .collect();
        let mean = diffs.iter().sum::<f64>() / diffs.len().max(1) as f64;
        let spread = (diffs.iter().map(|d| (d - mean).powi(2)).sum::<f64>()
            / diffs.len().max(1) as f64)
            .sqrt();
        let threshold = (mean + 3. * spread).max(0.06);
        // States between sharp changes: (first frame, last frame).
        let mut states = vec![];
        let mut first = 0;
        for (i, d) in diffs.iter().enumerate() {
            if *d > threshold {
                states.push((first, i));
                first = i + 1;
            }
        }
        states.push((first, times.len() - 1));
        let starts = |s: usize| {
            if s == 0 {
                r.start
            } else {
                (times[s - 1] + times[s]) / 2.
            }
        };
        let mut longest: Vec<(usize, usize)> = states.clone();
        longest.sort_by(|a, b| (b.1 - b.0).cmp(&(a.1 - a.0)).then(a.0.cmp(&b.0)));
        longest.truncate(r.maximum.max(1));
        longest.sort();
        let picks = longest
            .iter()
            .map(|&(a, b)| ScanPick {
                time: (times[a] + times[b]) / 2.,
                since: (a > 0).then(|| starts(a)),
            })
            .collect();
        Ok(Scan {
            picks,
            distinct_states: states.len(),
        })
    }
    /// Shots and transitions over a window of source footage (w251): small
    /// frames at about four a second (fewer on long windows) read by
    /// `pm_mcp::structure`, then the faces and text on each shot from two
    /// larger frames inside it. Kept per file and window: a programme read
    /// once serves every script after it.
    fn structure(&self, r: &pm_mcp::media_tools::StructureRequest) -> Result<pm_mcp::media_tools::Structure> {
        use pm_mcp::media_tools::{Structure, StructureShot};
        static KEPT: std::sync::Mutex<Vec<((std::path::PathBuf, u64, u64), Structure)>> = std::sync::Mutex::new(vec![]);
        let path = self.original(&r.request)?;
        let key = (path.clone(), r.start.to_bits(), r.end.to_bits());
        if let Some((_, s)) = KEPT.lock().ok().and_then(|k| k.iter().find(|(k, _)| *k == key).cloned()) {
            return Ok(s);
        }
        let span = (r.end - r.start).max(0.);
        let step = (span / 720.).max(0.25);
        let times: Vec<f64> = (0..).map(|i| r.start + i as f64 * step).take_while(|t| *t < r.end - 1e-3).collect();
        if times.len() < 2 {
            return Err(Error::invalid("The window is too short to read its structure."));
        }
        let small = self.source_frames(&r.request, &times, (64, 36))?;
        if small.len() != times.len() {
            return Err(Error::invalid("Engine did not return every requested media frame"));
        }
        let looks: Vec<pm_mcp::structure::Look> = small.iter().map(|(p, w, h)| pm_mcp::structure::look(p, *w, *h)).collect();
        let probe = self.probe(&r.request, &r.source).ok();
        let fps = probe.as_ref().and_then(|p| p.video.first().and_then(|v| v["fps"].as_f64())).filter(|f| *f > 1.).unwrap_or(30.);
        // Each hard cut narrowed to the frame (a card's first frame is the
        // card's, never the shot before): a few more small frames per cut.
        let mut boundaries = pm_mcp::structure::boundaries(&times, &looks);
        for b in boundaries.iter_mut().filter(|b| b.kind == pm_mcp::structure::Transition::Cut).take(400) {
            *b = pm_mcp::structure::refine_cut(b, 1. / fps, |t| {
                self.source_frames(&r.request, &[t], (64, 36)).ok()?.first().map(|(p, w, h)| pm_mcp::structure::look(p, *w, *h))
            });
            // On the frame grid, at the new shot's first frame: the old shot
            // ends where the new one starts (w263: the old shot's end was its
            // last frame's start, a frame before the next shot, so a split
            // between the two, or at their midpoint, landed a frame early).
            let frame = |t: f64| (t * fps + 1e-6).floor() / fps;
            let (a, z) = (frame(b.start), frame(b.end));
            let at = if z > a { z } else { a + 1. / fps };
            *b = pm_mcp::structure::Boundary { kind: b.kind, start: at, end: at };
        }
        let shots = pm_mcp::structure::assemble(&times, &looks, &boundaries, r.start, r.end);
        // Faces and text on each shot, from frames at a third and two thirds
        // of it, at the picture's aspect (the first 120 shots).
        // At the picture's shape as it plays (a phone clip turned 90° reads
        // taller than wide; squashed, Vision finds no face in it).
        let (w, h) = probe.as_ref().and_then(|p| {
            p.video.first().and_then(|v| {
                let (w, h) = (v["width"].as_f64()?, v["height"].as_f64()?);
                Some(if (v["rotation"].as_f64().unwrap_or(0.).abs() % 180. - 90.).abs() < 1. { (h, w) } else { (w, h) })
            })
        }).unwrap_or((16., 9.));
        let k = (384f64.powi(2) / (w * h).max(1.)).sqrt();
        let size = (((w * k / 2.).round().max(8.) as u32) * 2, ((h * k / 2.).round().max(8.) as u32) * 2);
        const READ: usize = 120;
        let probes: Vec<f64> = shots
            .iter()
            .take(READ)
            .flat_map(|s| [s.start + (s.end - s.start) / 3., s.start + 2. * (s.end - s.start) / 3.])
            .collect();
        let big = if probes.is_empty() { vec![] } else { self.source_frames(&r.request, &probes, size).unwrap_or_default() };
        let read = big.len() == probes.len();
        let texts = if read { crate::faces::text(&big) } else { vec![] };
        let out = Structure {
            step,
            boundaries,
            shots: shots
                .into_iter()
                .enumerate()
                .map(|(i, shot)| {
                    let here = read && i < READ;
                    StructureShot {
                        faces: here.then(|| crate::faces::detect(&big[2 * i..2 * i + 2])),
                        // The text both frames show (a card holds still; a
                        // caption over moving footage changes): the frame
                        // with less of it.
                        text: here.then(|| {
                            let (a, b) = (&texts[2 * i], &texts[2 * i + 1]);
                            let area = |v: &Vec<[f64; 4]>| v.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum::<f64>();
                            if area(a) <= area(b) { a.clone() } else { b.clone() }
                        }),
                        shot,
                    }
                })
                .collect(),
        };
        if let Ok(mut k) = KEPT.lock() {
            if k.len() >= 16 {
                k.remove(0);
            }
            k.push((key, out.clone()));
        }
        Ok(out)
    }
    /// The picture's change between two source moments: small frames, the
    /// mean absolute difference of their 8×8 luma grids (0–1). A still shot
    /// (a ceiling, a slide) reads near 0; a face or subject that moved, more.
    fn compare_frames(&self, r: &pm_mcp::media_tools::CompareRequest) -> Result<Vec<f64>> {
        let times: Vec<f64> = r.pairs.iter().flat_map(|&(a, b)| [a, b]).collect();
        let frames = self.source_frames(&r.request, &times, (64, 36))?;
        let grid = |(pixels, w, h): &Rgba| -> Vec<f64> {
            let (w, h) = (*w as usize, *h as usize);
            let mut sum = vec![0f64; 64];
            let mut n = vec![0f64; 64];
            for y in 0..h {
                for x in 0..w {
                    let at = (y * w + x) * 4;
                    let Some(p) = pixels.get(at..at + 3) else { continue };
                    let cell = (y * 8 / h.max(1)) * 8 + x * 8 / w.max(1);
                    sum[cell] += (0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64) / 255.;
                    n[cell] += 1.;
                }
            }
            sum.iter().zip(&n).map(|(s, c)| s / c.max(1.)).collect()
        };
        if frames.len() != times.len() {
            return Err(Error::invalid("Engine did not return every requested media frame"));
        }
        Ok(frames
            .chunks(2)
            .map(|pair| {
                let (a, b) = (grid(&pair[0]), grid(&pair[1]));
                a.iter().zip(&b).map(|(x, y)| (x - y).abs()).sum::<f64>() / 64.
            })
            .collect())
    }
    /// Each pair in full (w236): the change as `compare_frames` reads it,
    /// the slide that best lines the two small pictures up (within 4 px of
    /// 64×36), and each side's faces read at the source's aspect.
    fn compare_pictures(
        &self,
        r: &pm_mcp::media_tools::CompareRequest,
    ) -> Result<Vec<pm_mcp::media_tools::PictureCompare>> {
        let changes = self.compare_frames(r)?;
        let times: Vec<f64> = r.pairs.iter().flat_map(|&(a, b)| [a, b]).collect();
        let small = self.source_frames(&r.request, &times, (64, 36))?;
        let (w, h) = r.size.unwrap_or((16., 9.));
        let k = (384f64.powi(2) / (w * h).max(1.)).sqrt();
        let face_size = (((w * k / 2.).round().max(8.) as u32) * 2, ((h * k / 2.).round().max(8.) as u32) * 2);
        let big = self.source_frames(&r.request, &times, face_size)?;
        if small.len() != times.len() || big.len() != times.len() {
            return Err(Error::invalid("Engine did not return every requested media frame"));
        }
        Ok(changes
            .into_iter()
            .enumerate()
            .map(|(i, change)| pm_mcp::media_tools::PictureCompare {
                change,
                shift: Some(picture_shift(&small[2 * i], &small[2 * i + 1])),
                faces: [
                    crate::faces::detect(std::slice::from_ref(&big[2 * i])),
                    crate::faces::detect(std::slice::from_ref(&big[2 * i + 1])),
                ],
            })
            .collect())
    }
    fn sample(&self, request: &FrameRequest) -> Result<Vec<Image>> {
        let times: Vec<f64> = request.frames.iter().map(|f| f.source).collect();
        self.source_frames_until(&request.request, &times, (request.width, request.height), &request.stop)?
            .iter()
            .map(|(pixels, w, h)| image(pixels, *w, *h))
            .collect()
    }
    fn insets(&self, request: &FrameRequest) -> Result<Vec<[f64; 4]>> {
        let times: Vec<f64> = request.frames.iter().map(|f| f.source).collect();
        let frames = self.source_frames(&request.request, &times, (request.width, request.height))?;
        Ok(crate::insets::detect(&frames))
    }
    fn layout(&self, request: &FrameRequest) -> Result<pm_mcp::media_tools::Layout> {
        let times: Vec<f64> = request.frames.iter().map(|f| f.source).collect();
        let frames = self.source_frames(&request.request, &times, (request.width, request.height))?;
        let frames_out = frames
            .iter()
            .map(|(pixels, w, h)| pm_mcp::media_tools::FrameLayout {
                faces: crate::faces::in_one(pixels, *w, *h),
                bodies: crate::faces::bodies_in_one(pixels, *w, *h),
                text: crate::overlays::text_lines(pixels, *w, *h),
            })
            .collect();
        Ok(pm_mcp::media_tools::Layout { frames: frames_out, graphics: crate::overlays::graphics(&frames) })
    }
    fn luma(&self, request: &FrameRequest, regions: &[[f64; 4]]) -> Result<Vec<Vec<[f64; 4]>>> {
        let times: Vec<f64> = request.frames.iter().map(|f| f.source).collect();
        let frames =
            self.source_frames(&request.request, &times, (request.width, request.height))?;
        Ok(crate::backdrop::regions(&frames, regions))
    }
    fn faces(&self, request: &FrameRequest) -> Result<Vec<[f64; 4]>> {
        let times: Vec<f64> = request.frames.iter().map(|f| f.source).collect();
        let frames = self.source_frames(&request.request, &times, (request.width, request.height))?;
        Ok(crate::faces::detect(&frames))
    }
    fn sheet(&self, request: &SheetRequest) -> Result<Image> {
        let times: Vec<f64> = request.cells.iter().map(|c| c.source).collect();
        let size = (request.plan.cell_width, request.plan.cell_height);
        let cells = self.source_frames_until(&request.request, &times, size, &request.stop)?;
        if cells.len() < times.len() {
            return Err(Error::invalid(CAPTURE_STOPPED));
        }
        sheet(&cells, &request.plan, &cell_labels(request))
    }
    /// Each cell is a full engine job, so a long sheet returns a finished prefix.
    fn composition_sheet(&self, request: &SheetRequest) -> Result<SheetOutput> {
        let frozen = &request.request.snapshot;
        let published = self.published(frozen)?;
        let fps = frozen.project["fps"].as_f64().unwrap_or(30.);
        let size = Size::new(request.plan.cell_width, request.plan.cell_height);
        std::fs::create_dir_all(&self.cache)?;
        let stop = || request.stop.now();
        let resources = self.resources(&published, true, &stop).map_err(failed)?;
        let times: Vec<f64> = request.cells.iter().map(|c| c.source).collect();
        let cells = frames_side_by_side(
            self,
            &published,
            fps,
            &times,
            size,
            Capture::Sheet,
            &resources,
            Some(Duration::from_secs(45)),
            &stop,
        )
        .map_err(failed)?
        .iter()
        .map(|bytes| decode_png(bytes))
        .collect::<AnyResult<Vec<_>>>()
        .map_err(failed)?;
        let aspect = request.plan.cell_width as f64 / request.plan.cell_height as f64;
        let plan = pm_mcp::media_tools::plan_sheet(
            cells.len(),
            aspect,
            Some(request.plan.columns).filter(|_| cells.len() == request.cells.len()),
        );
        Ok(SheetOutput {
            image: sheet(&cells, &plan, &cell_labels(request))?,
            completed: cells.len(),
        })
    }
    /// Where b sounds against a: cross-correlation of their loudness
    /// contours (`pm_audio::align`), at 1 ms.
    fn align(&self, request: &pm_mcp::media_tools::AlignRequest) -> Result<Value> {
        let contour = |l: &pm_mcp::media_tools::Listen| -> Result<(Vec<f32>, f64)> {
            let (path, streams, timing) = heard(self, &l.request)?;
            let levels = pm_audio::waveform::clip_levels(&path, &streams, timing, 1000.)
                .map_err(|_| Error::invalid("This media has no audio."))?;
            let at = |t: f64| ((t.max(0.) * levels.rate) as usize).min(levels.rms.len());
            let rms = levels.rms[at(l.start)..at(l.end)].iter().map(|[x, y]| (x + y) / 2.).collect();
            Ok((rms, levels.rate))
        };
        let ((a, rate), (b, b_rate)) = (contour(&request.a)?, contour(&request.b)?);
        // Both at a's rate (rates differ by a hair across sample rates).
        let b: Vec<f32> = if (b_rate - rate).abs() > 1e-6 {
            (0..((b.len() as f64) * rate / b_rate) as usize)
                .map(|i| b[((i as f64 * b_rate / rate) as usize).min(b.len() - 1)])
                .collect()
        } else {
            b
        };
        let Some(found) = pm_audio::align::align(&a, &b, rate, request.search) else {
            return Err(Error::invalid("The two recordings share too little sound to line up (each needs a few seconds of it)."));
        };
        let r = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        // Offsets between the windows, back to the full sources' seconds.
        let shift = request.b.start - request.a.start;
        Ok(json!({
            "offset": r(found.offset + shift, 4),
            "confidence": r(found.confidence, 2),
            "correlation": r(found.correlation, 3),
            "runnerUp": found.runner_up.map(|(o, c)| json!({"offset": r(o + shift, 2), "correlation": r(c, 3)})),
            "driftPpm": found.drift_ppm.map(|d| r(d, 1)),
            "overlap": [r(found.overlap.0 + request.a.start, 3), r(found.overlap.1 + request.a.start, 3)],
            "windows": found.windows.iter().map(|(t, o, c)| json!([r(t + request.a.start, 2), r(o + shift, 4), r(*c, 3)])).collect::<Vec<_>>(),
        }))
    }
    /// Tempo, beats, bars and onsets of what the source plays
    /// (`pm_audio::beats`), from its sound at about 11 kHz.
    fn beats(&self, request: &pm_mcp::media_tools::BeatsRequest) -> Result<Value> {
        let l = &request.listen;
        if l.end - l.start > 1200. {
            return Err(Error::invalid("Beats read at most 20 minutes at a time: pass start and end."));
        }
        let (path, streams, timing) = heard(self, &l.request)?;
        let (samples, rate) = pm_audio::waveform::clip_mono(&path, &streams, timing, l.start, l.end, 11025.)
            .map_err(|_| Error::invalid("This media has no audio."))?;
        let b = pm_audio::beats::beats(&samples, rate, request.tempo_hint);
        let r = |v: f64, d: i32| (v * 10f64.powi(d)).round() / 10f64.powi(d);
        let at = |t: f64| r(t + l.start, 3);
        Ok(json!({
            "tempo": r(b.tempo, 2),
            "tempoConfidence": r(b.tempo_confidence, 2),
            "alternatives": b.alternatives.iter().map(|(bpm, s)| json!({"tempo": bpm, "score": s})).collect::<Vec<_>>(),
            "meter": b.meter,
            "beats": b.beats.iter().map(|t| at(*t)).collect::<Vec<_>>(),
            "beatStrength": b.beat_strength,
            "downbeats": b.downbeats.iter().map(|t| at(*t)).collect::<Vec<_>>(),
            "downbeatConfidence": r(b.downbeat_confidence, 2),
            "onsets": b.onsets.iter().map(|(t, s)| json!([at(*t), r(*s, 2)])).collect::<Vec<_>>(),
        }))
    }
    /// Loudness and silences of what the mix plays from the asset: its heard
    /// streams on its clip's timeline (`pm_audio::waveform::clip_envelope`).
    fn waveform(&self, request: &WaveformRequest) -> Result<Waveform> {
        const BUCKETS_PER_SECOND: f64 = 100.;
        let path = self.original(&request.request)?;
        let published = self.published(&request.request.snapshot)?;
        let record = request
            .request
            .asset
            .as_ref()
            .and_then(|asset| asset["id"].as_str())
            .and_then(|id| published.snapshot.root()?.get("assets")?.get(id));
        let streams = pm_audio::graph::selected_streams(record);
        if streams.is_empty() {
            return Err(Error::invalid("This media's audio streams are all off."));
        }
        let timing = pm_audio::graph::clip_timing(record);
        let measured = measured_audio(&path, &streams, timing, BUCKETS_PER_SECOND)?;
        let (envelope, rate, blocks) = (&measured.0, measured.1, &measured.2);
        let bucket_at = |time: f64| ((time * rate) as usize).min(envelope.len());
        let span = &envelope[bucket_at(request.start)..bucket_at(request.end)];
        let peak = span.iter().copied().fold(0., f64::max);
        let threshold = 10f64.powf(request.threshold_db / 20.);
        let mut silences = vec![];
        let mut quiet = None;
        for (index, level) in span.iter().chain([&f64::MAX]).enumerate() {
            let time = request.start + index as f64 / rate;
            match (quiet, *level < threshold) {
                (None, true) => quiet = Some(time),
                (Some(start), false) => {
                    if time - start >= request.min_silence {
                        silences.push([start, time.min(request.end)]);
                    }
                    quiet = None;
                }
                _ => {}
            }
        }
        let picture = if request.image && !span.is_empty() {
            const HEIGHT: u32 = 120;
            let mut pixels = vec![0u8; (request.width * HEIGHT * 4) as usize];
            for x in 0..request.width as usize {
                let level = span[x * span.len() / request.width as usize].min(1.);
                let reach = (level * HEIGHT as f64 / 2.) as i64;
                for offset in -reach..=reach {
                    let y = (HEIGHT as i64 / 2 + offset).clamp(0, HEIGHT as i64 - 1) as usize;
                    let at = (y * request.width as usize + x) * 4;
                    pixels[at..at + 4].copy_from_slice(&[255; 4]);
                }
            }
            Some(image(&pixels, request.width, HEIGHT)?)
        } else {
            None
        };
        // Programme loudness of the same window, as a mixer reads it
        // (BS.1770 gated integrated loudness and loudness range).
        let measured = blocks.loudness(
            (request.start * 10.).floor().max(0.) as usize,
            (request.end * 10.).ceil().max(0.) as usize,
        );
        let round1 = |v: f64| (v * 10.).round() / 10.;
        let mut loudness = json!({"peakDb":decibels(peak),"clipping":peak >= 1.,
            "integratedLufs":measured.integrated.map(round1),
            "loudnessRangeLu":measured.range.map(round1)});
        if measured.integrated.is_none() {
            loudness["note"] = json!("Every 400 ms block is under the −70 LUFS gate: silence.");
        }
        if !request.spans.is_empty() {
            let read = span_loudness(blocks, 0., envelope, rate, "peakDb", &request.spans);
            loudness["spans"] = read["spans"].clone();
            loudness["groups"] = read["groups"].clone();
        }
        // The peak envelope itself, dBFS per 10 ms (the loudest bucket in
        // each), for edge placement.
        let levels = request.levels.then(|| {
            let slots = ((request.end - request.start) * 100.).round().max(0.) as usize;
            (0..slots)
                .map(|i| {
                    let t = request.start + i as f64 / 100.;
                    let (a, b) = (bucket_at(t), bucket_at(t + 0.01).max(bucket_at(t) + 1));
                    let peak = envelope[a.min(envelope.len())..b.min(envelope.len())]
                        .iter()
                        .copied()
                        .fold(0., f64::max);
                    ((20. * peak.max(1e-5).log10()) * 10.).round() as f32 / 10.
                })
                .collect()
        });
        Ok(Waveform {
            loudness,
            silences,
            image: picture,
            levels,
        })
    }
    /// Measures the composition's rendered audio mix (`measure_mix`).
    fn mix_loudness(
        &self,
        request: &pm_mcp::media_tools::MixLoudnessRequest,
    ) -> Result<pm_mcp::media_tools::MixLoudness> {
        let published = self.published(&request.request.snapshot)?;
        measure_mix(&published, &self.profile, request.start, request.end, &request.spans)
    }
    /// What a span sounds like (`pm.watch`): the composition's mix as the
    /// person hears it, one clip's own sound as it plays there, or a media
    /// file's own sound; 16 kHz mono, with where it holds speech, music and
    /// silence and how loud it is.
    fn sound(&self, request: &pm_mcp::media_tools::SoundRequest) -> Result<pm_mcp::media_tools::Sound> {
        span_sound(self, request)
    }
}

/// [`EngineHook::sound`]: the span rendered through the app's own offline
/// mixer (the composition, or one clip's voices with the master off) or read
/// from the file's heard streams, made mono 16 kHz by the speech path's
/// resampler and read by its voice check and music detector, with the clips
/// it plays as the mixer plays them. Loudness is BS.1770 on the span at its
/// own rate, of what sounds: a file's streams summed. It stops between
/// blocks when the request's `stop` says so.
fn span_sound(jobs: &EngineJobs, r: &pm_mcp::media_tools::SoundRequest) -> Result<pm_mcp::media_tools::Sound> {
    use pm_transcribe::pipeline::Resampler;
    const MIX_RATE: u32 = 48_000;
    const CHUNK: usize = 1 << 14;
    let rate = pm_transcribe::runtime::SAMPLE_RATE as u32;
    if r.rate != rate {
        return Err(Error::invalid(format!("A span's sound is read at {rate} Hz.")));
    }
    let (start, end) = (r.start.max(0.), r.end.max(r.start));
    if end - start < 0.0125 {
        return Err(Error::invalid("The span is too short to hear (under 12.5 ms)."));
    }
    let stopped = || Error::invalid("The watch was stopped.");
    let mut mono: Vec<f32> = vec![];
    let mut peak = 0f32;
    let mut notes: Vec<String> = vec![];
    let mut voices: Vec<pm_mcp::media_tools::Voice> = vec![];
    let blocks = if r.request.arguments["target"] == "composition" || r.request.layer.is_some() {
        let published = jobs.published(&r.request.snapshot)?;
        let comp_id = published.snapshot.render_comp();
        let media = crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&jobs.profile),
        )
        .map_err(failed)?;
        let originals = media.catalog.originals;
        let resolver = move |asset_id: &str| originals.get(asset_id).cloned();
        let cache = pm_audio::SourceCache::new(64 << 20, 0);
        let read = (|| -> Result<pm_audio::loudness::Blocks> {
            let mut graph = pm_audio::MixGraph::build(
                &published.snapshot.document,
                &comp_id,
                &mut pm_eval::Evaluator::new(),
                &cache,
                &resolver,
            )
            .map_err(failed)?;
            let clip = r.request.layer.as_ref().and_then(|l| l["id"].as_str());
            let asset = r.request.asset.as_ref().and_then(|a| a["id"].as_str());
            notes.extend(
                graph
                    .problems
                    .iter()
                    .filter(|(_, problem_asset, _)| clip.is_none() || asset == Some(problem_asset.as_str()))
                    .map(|(layer, _, why)| format!("{layer} is silent here: {why}")),
            );
            // One clip: its own voices as they play (gain, fades, its own
            // effects), the master fader, limiter and bus effects off.
            if let Some(clip) = clip {
                graph.voices.retain(|v| {
                    v.strip == clip || v.id.split('/').any(|part| part.trim_end_matches(":embedded-audio") == clip)
                });
                graph.master = 1.;
                graph.limit = None;
                graph.master_fx = None;
            }
            voices = heard_voices(&graph, &published.snapshot.document, start, end)?;
            let mut mixer = pm_audio::Mixer::new(
                pm_audio::MixFormat::stereo(MIX_RATE),
                published.snapshot.document.clone(),
                Arc::new(graph),
                pm_eval::Evaluator::new(),
                cache.clone(),
            );
            let first = (start * f64::from(MIX_RATE)).round() as i64;
            let last = (end * f64::from(MIX_RATE)).round() as i64;
            let mut resampler = Resampler::new(MIX_RATE);
            let mut meter = pm_audio::loudness::Meter::new(MIX_RATE, 2);
            let mut planar = vec![Vec::new(), Vec::new()];
            let summary = pm_audio::offline::render(&mut mixer, first, last, 4096, |_, interleaved| {
                if r.stop.now() {
                    return Err(pm_audio::AudioError::invalid("stopped"));
                }
                let n = interleaved.len() / 2;
                for (c, channel) in planar.iter_mut().enumerate() {
                    channel.clear();
                    channel.extend(interleaved.iter().skip(c).step_by(2).copied());
                }
                peak = interleaved.iter().fold(peak, |p, v| p.max(v.abs()));
                let channels: Vec<&[f32]> = planar.iter().map(|c| &c[..n]).collect();
                meter.push(&channels, n);
                resampler.push(&planar, &mut mono);
                Ok(())
            });
            if r.stop.now() {
                return Err(stopped());
            }
            let summary = summary.map_err(failed)?;
            resampler.finish(&mut mono);
            notes.extend(summary.errors.iter().map(|(voice, why)| format!("{voice} could not be heard: {why}")));
            Ok(meter.finish())
        })();
        cache.shutdown();
        read?
    } else {
        let (path, streams, timing) = heard(jobs, &r.request)?;
        let id = r.request.asset.as_ref().and_then(|a| a["id"].as_str()).unwrap_or_default().to_owned();
        // Interpret Footage's conformed rate plays the sound with the
        // picture (as the mixer does): source second t is the file's
        // t × factor, read at the factor's speed.
        let factor = if id.starts_with("file:") {
            1.
        } else {
            let published = jobs.published(&r.request.snapshot)?;
            let record = published.snapshot.root().and_then(|root| root.get("assets")).and_then(|assets| assets.get(&id));
            pm_audio::conform::conformed_rate(record)
                .map_or(1., |conformed| pm_audio::conform::conform_factor(Some(conformed), pm_audio::conform::native_rate(&path)))
        };
        if (factor - 1.).abs() > 0.01 {
            notes.push(format!(
                "Interpret Footage plays it at {:.3}× its own speed: its sound here follows the picture, its pitch with it",
                factor
            ));
        }
        let name = r.request.asset.as_ref().and_then(|a| a["name"].as_str()).unwrap_or(&id).to_owned();
        voices.push(pm_mcp::media_tools::Voice {
            clip: None,
            name,
            asset: id,
            runs: vec![vec![[start, start * factor], [end, end * factor]]],
        });
        let cache = pm_audio::SourceCache::new(16 << 20, 0);
        let read = (|| -> Result<pm_audio::loudness::Blocks> {
            // Its streams sound together, summed as the mixer sums them (each
            // folded to stereo when their layouts differ): the sum is metered
            // and heard. Streams of different rates are metered one by one.
            let sources = cache.open_heard(&path, &streams, timing).map_err(failed)?;
            let rate = sources.first().map(|(_, s)| s.sample_rate());
            let together = sources.iter().all(|(_, s)| Some(s.sample_rate()) == rate);
            if !together {
                notes.push("Its audio streams play at different rates: its loudness and peak are measured stream by stream, not as they sum".into());
            }
            let groups: Vec<Vec<_>> =
                if together && !sources.is_empty() { vec![sources] } else { sources.into_iter().map(|s| vec![s]).collect() };
            let mut total = pm_audio::loudness::Blocks::default();
            for group in groups {
                let source_rate = group[0].1.sample_rate();
                let speakers = &group[0].1.info.speakers;
                let folds: Option<Vec<Vec<Vec<f32>>>> = group.iter().any(|(_, s)| s.info.speakers != *speakers).then(|| {
                    group.iter().map(|(_, s)| pm_audio::layout::matrix(&s.info.speakers, &pm_audio::layout::stereo())).collect()
                });
                let channels = if folds.is_some() { 2 } else { group[0].1.channels().max(1) };
                let mut resampler = Resampler::new(((f64::from(source_rate) * factor).round() as u32).max(1));
                let mut meter = pm_audio::loudness::Meter::new(source_rate, channels);
                let mut heard = vec![];
                let first = (start * factor * f64::from(source_rate)).round() as i64;
                let last = (end * factor * f64::from(source_rate)).round() as i64;
                let mut sum = vec![vec![0f32; CHUNK]; channels];
                let mut scratch: Vec<Vec<Vec<f32>>> = group.iter().map(|(_, s)| vec![vec![0f32; CHUNK]; s.channels().max(1)]).collect();
                let mut at = first;
                while at < last {
                    if r.stop.now() {
                        return Err(stopped());
                    }
                    let len = CHUNK.min((last - at) as usize);
                    for channel in sum.iter_mut() {
                        channel.clear();
                        channel.resize(len, 0.);
                    }
                    for (k, ((_, source), own)) in group.iter().zip(scratch.iter_mut()).enumerate() {
                        for channel in own.iter_mut() {
                            channel.resize(len, 0.);
                        }
                        let mut out: Vec<&mut [f32]> = own.iter_mut().map(|c| &mut c[..]).collect();
                        cache.read(source, at, len, &mut out, true).map_err(failed)?;
                        for (o, into) in sum.iter_mut().enumerate() {
                            for (c, from) in own.iter().enumerate() {
                                let gain = folds
                                    .as_ref()
                                    .map_or(f32::from(o == c), |m| m[k].get(o).and_then(|row| row.get(c)).copied().unwrap_or(0.));
                                if gain != 0. {
                                    for (s, v) in into.iter_mut().zip(from) {
                                        *s += gain * v;
                                    }
                                }
                            }
                        }
                    }
                    peak = sum.iter().flatten().fold(peak, |p, v| p.max(v.abs()));
                    let channels: Vec<&[f32]> = sum.iter().map(|c| &c[..]).collect();
                    meter.push(&channels, len);
                    resampler.push(&sum, &mut heard);
                    at += len as i64;
                }
                resampler.finish(&mut heard);
                if mono.len() < heard.len() {
                    mono.resize(heard.len(), 0.);
                }
                for (sum, v) in mono.iter_mut().zip(heard) {
                    *sum += v;
                }
                let blocks = meter.finish();
                if total.energy.len() < blocks.energy.len() {
                    total.energy.resize(blocks.energy.len(), 0.);
                }
                for (sum, e) in total.energy.iter_mut().zip(blocks.energy) {
                    *sum += e;
                }
            }
            Ok(total)
        })();
        cache.shutdown();
        read?
    };
    // Exactly the span: the resampler's tail flush adds a few samples.
    mono.resize(((end - start) * f64::from(rate)).round() as usize, 0.);
    let seconds = |samples: usize| samples as f64 / f64::from(rate);
    if r.stop.now() {
        return Err(stopped());
    }
    let (speech, music) = speech_and_music(&mono, rate);
    // Where nothing sounds: 10 ms steps under −50 dBFS for half a second.
    let quiet = 10f32.powf(-50. / 20.);
    let step = rate as usize / 100;
    let mut silence: Vec<[f64; 2]> = vec![];
    let mut from: Option<usize> = None;
    let steps = mono.len().div_ceil(step.max(1));
    for k in 0..=steps {
        let loud = mono
            .get(k * step..((k + 1) * step).min(mono.len()))
            .is_some_and(|s| s.iter().any(|v| v.abs() >= quiet));
        match (from, k == steps || loud) {
            (None, false) => from = Some(k),
            (Some(a), true) => {
                if (k - a) * step >= rate as usize / 2 {
                    silence.push([seconds(a * step), seconds((k * step).min(mono.len()))]);
                }
                from = None;
            }
            _ => {}
        }
    }
    let shift = |spans: Vec<[f64; 2]>| spans.into_iter().map(|[a, b]| [start + a, start + b]).collect::<Vec<_>>();
    let measured = blocks.loudness(0, blocks.energy.len());
    Ok(pm_mcp::media_tools::Sound {
        samples: mono,
        rate,
        speech: shift(speech),
        music: shift(music),
        silence: shift(silence),
        integrated_lufs: measured.integrated,
        peak_db: (peak > 1e-6).then(|| 20. * f64::from(peak).log10()),
        notes,
        voices,
    })
}

/// A stretch the voice check calls speech-like is notes when the loudest
/// half of its steps has a median spectral flatness under this: a plucked
/// guitar's notes read 0.004 or less, a voice's vowels between its
/// consonants and breaths 0.02 or more (ENT's footage).
const NOTES_FLATNESS: f64 = 0.005;
/// …and a knock or a breath when less than this (seconds) of it stands
/// 6 dB over the floor.
const VOICE_SECONDS: f64 = 0.25;
/// Music this close (seconds) is one stretch.
const MUSIC_JOIN: f64 = 0.5;

/// Where a watched span (16 kHz mono) holds speech and music. The voice
/// check leans towards speech, so what it calls speech-like (its 1.6 s
/// windows 0.8 s apart and 0.8 s windows 0.4 s apart, which catch a short
/// line, each with one ending at the span's end when they leave a tail)
/// counts as speech only when the music detector's steps don't explain it:
/// deeply tonal steps are notes, and a stretch with too little sound over
/// the floor is a knock or a breath. Music is the detector's runs outside
/// speech and notes, with the notes, joined across short gaps, and never
/// over speech.
fn speech_and_music(mono: &[f32], rate: u32) -> (Vec<[f64; 2]>, Vec<[f64; 2]>) {
    let hz = f64::from(rate);
    let length = mono.len() as f64 / hz;
    let speechlike = |pcm: &[f32]| pm_transcribe::vad::windows(pcm).first().is_some_and(|w| w.speechlike());
    let mut candidates: Vec<[f64; 2]> = vec![];
    let windows = pm_transcribe::vad::windows(mono);
    for (i, w) in windows.iter().enumerate() {
        if w.speechlike() {
            candidates.push([i as f64 * 0.8, (i as f64 * 0.8 + 1.6).min(length)]);
        }
    }
    let window = (1.6 * hz) as usize;
    if !windows.is_empty()
        && (windows.len() - 1) as f64 * 0.8 + 1.6 < length - 0.02
        && mono.len() > window
        && speechlike(&mono[mono.len() - window..])
    {
        candidates.push([(length - 1.6).max(0.), length]);
    }
    let (short, hop) = ((0.8 * hz) as usize, (0.4 * hz) as usize);
    let mut at = 0;
    while short > 0 && at + short <= mono.len() {
        if speechlike(&mono[at..at + short]) {
            candidates.push([at as f64 / hz, (at + short) as f64 / hz]);
        }
        at += hop.max(1);
    }
    if at > 0 && at - hop.max(1) + short + ((0.02 * hz) as usize) < mono.len() && speechlike(&mono[mono.len() - short..]) {
        candidates.push([(mono.len() - short) as f64 / hz, length]);
    }
    let (floor, steps) = pm_transcribe::music::steps(mono, hz);
    let step = (hz * 0.032).round().max(1.) / hz;
    let (mut speech, mut notes) = (vec![], vec![]);
    for [a, b] in candidates {
        let at = |t: f64| ((t / step) as usize).min(steps.len());
        let mut heard = steps[at(a)..at(b)].to_vec();
        if heard.is_empty() {
            continue;
        }
        let sounding = heard.iter().filter(|(db, _)| *db >= floor + 6.).count() as f64 * step;
        heard.sort_by(|p, q| q.0.total_cmp(&p.0));
        let mut loudest: Vec<f64> = heard[..heard.len().div_ceil(2)].iter().map(|(_, flatness)| *flatness).collect();
        loudest.sort_by(f64::total_cmp);
        if loudest[(loudest.len() - 1) / 2] < NOTES_FLATNESS {
            notes.push([a, b]);
        } else if sounding >= VOICE_SECONDS {
            speech.push([a, b]);
        }
    }
    let speech = joined(speech, 0.);
    let notes = joined(notes, 0.);
    let words: Vec<(f64, f64)> = speech.iter().chain(&notes).map(|[a, b]| (*a, *b)).collect();
    let runs = pm_transcribe::music::runs(mono, hz, &words);
    let music = joined(runs.iter().map(|run| [run.start, run.end]).chain(notes).collect(), MUSIC_JOIN);
    let music = without(reach(music, floor, &steps, step, length), &speech, 0.8);
    (speech, music)
}

/// Music reaches as far as the detector's steps (`step` seconds each over
/// `floor`) are music: a bed's opening before the voice check's first
/// window of its notes is too short to be read on its own, and is no pause
/// between words (a guitar bed was read from 0.8 s).
fn reach(music: Vec<[f64; 2]>, floor: f64, steps: &[(f64, f64)], step: f64, length: f64) -> Vec<[f64; 2]> {
    let musical = |k: usize| {
        steps.get(k).is_some_and(|(db, flatness)| {
            *db >= floor + pm_transcribe::music::OVER_NOISE_DB && *flatness < pm_transcribe::music::TONAL
        })
    };
    joined(
        music
            .into_iter()
            .map(|[a, b]| {
                let (mut from, mut to) = ((a / step) as usize, (b / step).ceil() as usize);
                while from > 0 && musical(from - 1) {
                    from -= 1;
                }
                while musical(to) {
                    to += 1;
                }
                [(from as f64 * step).min(a), (to as f64 * step).min(length).max(b)]
            })
            .collect(),
        0.,
    )
}

/// `spans` in order, joined where they overlap or lie under `gap` apart.
fn joined(mut spans: Vec<[f64; 2]>, gap: f64) -> Vec<[f64; 2]> {
    spans.sort_by(|p, q| p[0].total_cmp(&q[0]));
    let mut out: Vec<[f64; 2]> = vec![];
    for [a, b] in spans {
        match out.last_mut() {
            Some(last) if a <= last[1] + gap => last[1] = last[1].max(b),
            _ => out.push([a, b]),
        }
    }
    out
}

/// `spans` with the (ordered) `cut` taken out, keeping pieces that last
/// `min` seconds or more.
fn without(spans: Vec<[f64; 2]>, cut: &[[f64; 2]], min: f64) -> Vec<[f64; 2]> {
    let mut out = vec![];
    for [mut a, b] in spans {
        for [c, d] in cut {
            if *d <= a || *c >= b {
                continue;
            }
            if c - a >= min {
                out.push([a, *c]);
            }
            a = a.max(*d);
        }
        if b - a >= min {
            out.push([a, b]);
        }
    }
    out
}

/// The clips a mix plays in `start`–`end`, as it plays them: for each
/// voice, the stretches where it sounds and the second of its media heard
/// at each second there, by the mixer's own evaluation (on, solo, groups,
/// precompositions, trims, speeds, remaps and conformed rates).
fn heard_voices(
    graph: &pm_audio::MixGraph,
    doc: &pm_model::Document,
    start: f64,
    end: f64,
) -> Result<Vec<pm_mcp::media_tools::Voice>> {
    let comps = graph.resolve(doc).map_err(failed)?;
    let Some(open) = comps.first().cloned() else {
        return Ok(vec![]);
    };
    let mut ev = pm_eval::Evaluator::new();
    let mut retime = pm_eval::retime::RetimeCache::new();
    // About 20 a second; a long span fewer (2,000 a voice at most).
    let step = ((end - start) / 2000.).clamp(0.05, 0.25);
    let mut out = vec![];
    for plan in &graph.voices {
        let (a, b) = (start.max(plan.window.0), end.min(plan.window.1));
        if b <= a {
            continue;
        }
        // The open composition's audioGain is the master fader: at 0 its
        // mix plays nothing.
        let sounds = |p: &pm_audio::graph::Point| p.active && p.in_span && p.gain * graph.master > 1e-3;
        let mut runs: Vec<Vec<[f64; 2]>> = vec![];
        match (plan.offset, plan.animated, plan.static_point) {
            // Media time is the span's less an offset: its window, exactly.
            (Some(offset), false, Some(point)) => {
                if sounds(&point) {
                    runs.push(vec![[a, a - offset], [b, b - offset]]);
                }
            }
            _ => {
                let mut run: Vec<[f64; 2]> = vec![];
                let mut k = 0;
                loop {
                    // The last point just inside the window's end.
                    let at = a + k as f64 * step;
                    let t = at.min(b - 1e-6).max(a);
                    let point = plan.evaluate(&mut ev, &comps, &open, t, &mut retime).map_err(failed)?;
                    if sounds(&point) {
                        run.push([t, point.source_time]);
                    } else if !run.is_empty() {
                        runs.push(std::mem::take(&mut run));
                    }
                    if at >= b {
                        break;
                    }
                    k += 1;
                }
                runs.push(run);
                runs.retain(|run| run.len() > 1);
            }
        }
        if runs.is_empty() {
            continue;
        }
        let clip = plan.id.rsplit('/').next().unwrap_or(&plan.id).trim_end_matches(":embedded-audio").to_owned();
        out.push(pm_mcp::media_tools::Voice { clip: Some(clip), name: plan.name.clone(), asset: plan.asset.clone(), runs });
    }
    Ok(out)
}

/// Measures the composition's rendered audio mix through the app's own
/// offline mixer and BS.1770 loudness + 4× oversampled true-peak meter:
/// `pm.audio.mixLoudness` and the Audio panel's loudness target.
pub(crate) fn measure_mix(
    published: &Published,
    profile: &std::path::Path,
    start: f64,
    end: f64,
    spans: &[(f64, f64, Option<String>)],
) -> Result<pm_mcp::media_tools::MixLoudness> {
    const RATE: u32 = 48_000;
    let comp_id = published.snapshot.render_comp();
    let media = crate::media::for_session(
        &published.snapshot,
        &published.media,
        published.path.as_deref(),
        &crate::media::cache_root(profile),
    )
    .map_err(failed)?;
    let originals = media.catalog.originals;
    let resolver = move |asset_id: &str| originals.get(asset_id).cloned();
    let cache = pm_audio::SourceCache::new(64 << 20, 0);
    let result = (|| -> Result<pm_mcp::media_tools::MixLoudness> {
        let graph = pm_audio::MixGraph::build(
            &published.snapshot.document,
            &comp_id,
            &mut pm_eval::Evaluator::new(),
            &cache,
            &resolver,
        )
        .map_err(failed)?;
        let master_gain = graph.master;
        let first = (start * f64::from(RATE)).round().max(0.0) as i64;
        let end = (end * f64::from(RATE))
            .round()
            .max(first as f64) as i64;
        if end <= first || (graph.voices.is_empty() && graph.problems.is_empty()) {
            return Ok(pm_mcp::media_tools::MixLoudness {
                integrated_lufs: None,
                loudness_range_lu: None,
                true_peak_db: None,
                sample_peak_db: None,
                clipping: false,
                peak_p95_db: None,
            noise_floor_lufs: None,
            sibilance_db: None,
                master_gain,
                errors: vec![],
                spans: Value::Null,
            });
        }
        let mut errors: Vec<(String, String)> = graph
            .problems
            .iter()
            .map(|(voice, _, message)| (voice.clone(), message.clone()))
            .collect();
        let mut mixer = pm_audio::Mixer::new(
            pm_audio::MixFormat::stereo(RATE),
            published.snapshot.document.clone(),
            Arc::new(graph),
            pm_eval::Evaluator::new(),
            cache.clone(),
        );
        let measured = pm_audio::loudness::measure_mix(&mut mixer, first, end).map_err(failed)?;
        errors.extend(measured.errors.iter().cloned());
        let spans = if spans.is_empty() {
            Value::Null
        } else {
            let peaks: Vec<f64> = measured.peaks.iter().map(|p| f64::from(*p)).collect();
            span_loudness(&measured.blocks, first as f64 / f64::from(RATE), &peaks, 100., "truePeakDb", &spans)
        };
        Ok(pm_mcp::media_tools::MixLoudness {
            integrated_lufs: measured.integrated_lufs,
            loudness_range_lu: measured.loudness_range_lu,
            true_peak_db: measured.true_peak_db,
            sample_peak_db: measured.sample_peak_db,
            clipping: measured.clipping,
            peak_p95_db: measured.peak_p95_db,
        noise_floor_lufs: measured.noise_floor_lufs,
        sibilance_db: measured.sibilance_db,
            master_gain,
            errors,
            spans,
        })
    })();
    cache.shutdown();
    result
}

pub(crate) type Rgba = (Vec<u8>, u32, u32);

/// How far one small picture slid to the next: the whole-pixel slide (within
/// 4 px) with the least mean luma difference over the overlap, as a share of
/// the frame (w236). A still shot reads 0; a jump cut on a handheld or a
/// lean, more.
pub(crate) fn picture_shift(a: &Rgba, b: &Rgba) -> f64 {
    let (w, h) = (a.1 as i64, a.2 as i64);
    if w == 0 || h == 0 || (b.1, b.2) != (a.1, a.2) {
        return 0.;
    }
    let luma = |p: &[u8], x: i64, y: i64| -> f64 {
        let at = ((y * w + x) * 4) as usize;
        p.get(at..at + 3).map_or(0., |c| 0.2126 * c[0] as f64 + 0.7152 * c[1] as f64 + 0.0722 * c[2] as f64)
    };
    let mut best = (f64::INFINITY, 0.);
    for dy in -4i64..=4 {
        for dx in -4i64..=4 {
            let (mut sum, mut n) = (0f64, 0f64);
            for y in dy.max(0)..(h + dy.min(0)) {
                for x in dx.max(0)..(w + dx.min(0)) {
                    sum += (luma(&a.0, x - dx, y - dy) - luma(&b.0, x, y)).abs();
                    n += 1.;
                }
            }
            let mad = sum / n.max(1.);
            let far = ((dx as f64 / w as f64).powi(2) + (dy as f64 / h as f64).powi(2)).sqrt();
            if mad < best.0 - 1e-9 || ((mad - best.0).abs() <= 1e-9 && far < best.1) {
                best = (mad, far);
            }
        }
    }
    best.1
}
pub(crate) fn png(pixels: &[u8], width: u32, height: u32) -> AnyResult<Vec<u8>> {
    let mut bytes = vec![];
    let mut encoder = ::png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(::png::ColorType::Rgba);
    encoder.set_depth(::png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(bytes)
}
pub(crate) fn decode_png(bytes: &[u8]) -> AnyResult<Rgba> {
    let mut decoder = ::png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(::png::Transformations::ALPHA | ::png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let mut pixels = vec![0; reader.output_buffer_size().context("Frame too large")?];
    let info = reader.next_frame(&mut pixels)?;
    pixels.truncate(info.buffer_size());
    Ok((pixels, info.width, info.height))
}
/// Nearest-neighbour fit. These frames are for an agent to look at, not deliver.
pub(crate) fn fit(source: &Rgba, width: u32, height: u32) -> Vec<u8> {
    let (pixels, w, h) = source;
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let sx = (x as u64 * *w as u64 / width as u64) as usize;
            let sy = (y as u64 * *h as u64 / height as u64) as usize;
            let at = (sy * *w as usize + sx) * 4;
            out.extend_from_slice(&pixels[at..at + 4]);
        }
    }
    out
}
pub(crate) fn image(pixels: &[u8], width: u32, height: u32) -> Result<Image> {
    let bytes = png(pixels, width, height).map_err(failed)?;
    Ok(Image {
        data: base64(&bytes),
        mime_type: "image/png".into(),
    })
}
/// Each cell's time as its label ("12.40"), in the sheet's own time base.
fn cell_labels(request: &SheetRequest) -> Vec<String> {
    request.cells.iter().map(|c| format!("{:.2}", c.composition.unwrap_or(c.source))).collect()
}
/// Digits, a point and a colon, 3×5, one row of bits per line (top first).
fn glyph(ch: char) -> Option<[u8; 5]> {
    Some(match ch {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '.' => [0, 0, 0, 0, 2],
        ':' => [0, 2, 0, 2, 0],
        '-' => [0, 0, 7, 0, 0],
        _ => return None,
    })
}
/// `text` in white on a dark plate at (x, y) of an RGBA canvas `width`
/// wide, each font pixel `k`×`k`.
fn stamp(canvas: &mut [u8], width: u32, height: u32, x: u32, y: u32, text: &str, k: u32) {
    let chars: Vec<[u8; 5]> = text.chars().filter_map(glyph).collect();
    let (pw, ph) = ((chars.len() as u32 * 4 + 1) * k, 7 * k);
    let mut put = |px: u32, py: u32, rgb: [u8; 3]| {
        if px < width && py < height {
            let i = ((py * width + px) * 4) as usize;
            canvas[i..i + 3].copy_from_slice(&rgb);
            canvas[i + 3] = 255;
        }
    };
    for py in 0..ph {
        for px in 0..pw {
            put(x + px, y + py, [16, 16, 16]);
        }
    }
    for (n, g) in chars.iter().enumerate() {
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3u32 {
                if bits & (4 >> col) != 0 {
                    for dy in 0..k {
                        for dx in 0..k {
                            put(x + (1 + n as u32 * 4 + col) * k + dx, y + (1 + row as u32) * k + dy, [255, 255, 255]);
                        }
                    }
                }
            }
        }
    }
}
fn sheet(cells: &[Rgba], plan: &SheetPlan, labels: &[String]) -> Result<Image> {
    let (cell_w, cell_h) = (plan.cell_width, plan.cell_height);
    let (width, height) = (cell_w * plan.columns as u32, cell_h * plan.rows as u32);
    let mut canvas = vec![0u8; (width * height * 4) as usize];
    for (index, cell) in cells.iter().enumerate() {
        let (column, row) = (index % plan.columns, index / plan.columns);
        let fitted = fit(cell, cell_w, cell_h);
        for line in 0..cell_h as usize {
            let start =
                ((row * cell_h as usize + line) * width as usize + column * cell_w as usize) * 4;
            let source = line * cell_w as usize * 4;
            canvas[start..start + cell_w as usize * 4]
                .copy_from_slice(&fitted[source..source + cell_w as usize * 4]);
        }
        // Its time in the cell's corner (w252: no cell said when it was).
        if let Some(label) = labels.get(index) {
            let k = (cell_h / 60).clamp(1, 4);
            stamp(&mut canvas, width, height, column as u32 * cell_w + k, row as u32 * cell_h + k, label, k);
        }
    }
    image(&canvas, width, height)
}
impl EngineJobs {
    fn lab_definition(
        &self,
        request: &pm_mcp::effect_lab::Request,
        context: &pm_mcp::effect_lab::Context,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<pm_protocol::definitions::DefinitionSnapshot> {
        use pm_protocol::definitions::{DefinitionKind, DefinitionSnapshot};
        let find = |defs: &[DefinitionSnapshot]| {
            defs.iter()
                .find(|definition| {
                    definition.kind == DefinitionKind::Effect
                        && definition.id.as_str() == request.effect_id
                })
                .cloned()
        };
        let staged = request.extension_id.as_deref().or_else(|| {
            // Stage and live start with the same files. Prefer an explicitly
            // selected draft, or a new/changed package named like its effect.
            context.stage.as_ref().and_then(|stage| {
                pm_mcp::extensions::is_draft(stage, &request.effect_id)
                    .then_some(request.effect_id.as_str())
            })
        });
        if let Some(id) = staged {
            let stage = context.stage.as_ref().ok_or_else(|| {
                Error::invalid("This session has no extension staging directory.")
            })?;
            let scratch = tempfile::tempdir()?;
            let host = crate::extension_authoring::AppExtensions::new(self.profile.clone());
            let manifest = pm_mcp::extensions::preview_source(&host, stage, id, scratch.path())?;
            let definitions =
                crate::extension_authoring::effect_definitions(scratch.path(), &manifest)
                    .map_err(Error::invalid)?;
            return find(&definitions).ok_or_else(|| {
                Error::invalid(format!(
                    "Staged extension {id} did not register effect {}.",
                    request.effect_id
                ))
            });
        }

        let resources = match &context.project {
            Some(project) => {
                let published = self.published_at(&project.id, project.document, project.revision)?;
                Some(self.resources(&published, true, stop).map_err(failed)?)
            }
            None => self.settled_installed_resources(),
        };
        if let Some(definition) = resources.as_ref().and_then(|r| find(&r.definitions)) {
            return Ok(definition);
        }
        if let Some(definition) =
            find(&pm_render::effects::versions::builtin_snapshot().definitions)
        {
            return Ok(definition);
        }
        if resources.is_none()
            && let Some(definition) = find(&self.lab_installed_definitions(stop)?)
        {
            return Ok(definition);
        }
        Err(Error::invalid(format!(
            "Unknown effect {}. For a staged effect, supply its extensionId.",
            request.effect_id
        )))
    }

    /// A project-free session can still use installed effects. Start the
    /// production windowless loader on a private actor, seeded with the live
    /// enable/disable preferences. The scratch document never enters the app.
    fn lab_installed_definitions(
        &self,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<pm_protocol::definitions::DefinitionSnapshot>> {
        use pm_kernel::state::{StateOp, StateTransaction};
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let kernel = actor.handle();
        let ops = self
            .kernel
            .state()
            .extensions
            .values()
            .cloned()
            .map(StateOp::Extension)
            .collect();
        kernel
            .state_transaction(StateTransaction {
                expected_revision: None,
                ops,
            })
            .wait()
            .ok_or_else(|| Error::unavailable("private extension loader"))?
            .map_err(Error::kernel)?;
        let document = pm_model::json::parse(&pm_compat_runner::initial()["document"].to_string())
            .map_err(Error::kernel)?;
        let project = "effect-lab";
        kernel
            .open(project, pm_kernel::OpenSource::Untitled(document))
            .wait()
            .ok_or_else(|| Error::unavailable("private extension loader"))?
            .map_err(Error::kernel)?;
        let jobs = EngineJobs::new(
            kernel.clone(),
            self.executable.clone(),
            Default::default(),
            self.profile.clone(),
            self.overrides.clone(),
        );
        let published = kernel
            .published(project)
            .ok_or_else(|| Error::unavailable("private extension loader"))?;
        let resources = jobs.resources(&published, true, stop).map_err(failed)?;
        Ok(resources.definitions.clone())
    }
    fn original(&self, request: &MediaRequest) -> Result<PathBuf> {
        let asset = request
            .asset
            .as_ref()
            .and_then(|asset| asset["id"].as_str())
            .ok_or_else(|| Error::invalid("Supply assetId or layerId."))?;
        // A file read by path (pm.look/measure/probe { path }): not in the project.
        if asset.starts_with("file:")
            && let Some(path) = request.asset.as_ref().and_then(|a| a["path"].as_str())
        {
            return Ok(PathBuf::from(path));
        }
        let published = self.published(&request.snapshot)?;
        crate::media::for_session(
            &published.snapshot,
            &published.media,
            published.path.as_deref(),
            &crate::media::cache_root(&self.profile),
        )
        .map_err(failed)?
        .catalog
        .originals
        .remove(asset)
        .ok_or_else(|| Error::invalid("This media's original is offline. Relink it first."))
    }
    /// The asset's source frames at `times` (seconds of its source, as its
    /// layers read them), `width` × `height`, drawn by the renderer the way
    /// every other path reads the file: Interpret Footage, a v1 project's
    /// video reading (`videoColor`), the asset's timing and the image
    /// sequence rule (`pm_render::footage`). Straight RGBA8 for the PNG.
    fn source_frames(
        &self,
        request: &MediaRequest,
        times: &[f64],
        size: (u32, u32),
    ) -> Result<Vec<Rgba>> {
        self.source_frames_until(request, times, size, &Stop::default())
    }
    /// [`Self::source_frames`], stopped between reads when `stop` says so:
    /// the frames read by then (an error when none were).
    fn source_frames_until(
        &self,
        request: &MediaRequest,
        times: &[f64],
        (width, height): (u32, u32),
        stop: &Stop,
    ) -> Result<Vec<Rgba>> {
        let stopped = || Error::invalid(CAPTURE_STOPPED);
        let path = self.original(request)?;
        let id = request
            .asset
            .as_ref()
            .and_then(|a| a["id"].as_str())
            .unwrap_or_default();
        let published = self.published(&request.snapshot)?;
        let record = published
            .snapshot
            .root()
            .and_then(|root| root.get("assets"))
            .and_then(|assets| assets.get(id));
        let interpretation = record.and_then(pm_render::footage::interpretation);
        let sequence = record.is_some_and(pm_render::footage::is_sequence);
        let mut renderer = pm_render::Renderer::headless().map_err(failed)?;
        let size = Size::new(width, height);
        let ticks = |seconds: f64| {
            Ticks::saturating_from_i128((seconds * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i128)
        };
        let unpremultiply = |mut pixels: Vec<u8>| {
            for px in pixels.chunks_exact_mut(4) {
                let a = u32::from(px[3]);
                if a > 0 && a < 255 {
                    for c in &mut px[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            (pixels, width, height)
        };
        // A batch of frames per readback (w255: the structure read waited on
        // the GPU once per small frame, hundreds of times a clip); a batch
        // that fails is read a frame at a time.
        let fit = pm_protocol::snapshot::SourceFit::Stretch;
        let mut out = Vec::with_capacity(times.len());
        for chunk in times.chunks(pm_render::Renderer::source_batch_limit(size).max(1)) {
            if stop.now() {
                break;
            }
            let at: Vec<Ticks> = chunk.iter().map(|t| ticks(*t)).collect();
            match renderer.source_rgba8_batch(&path, &at, size, fit, interpretation.as_ref(), sequence) {
                Ok(frames) if frames.len() == chunk.len() => out.extend(frames.into_iter().map(unpremultiply)),
                _ => {
                    for &time in &at {
                        if stop.now() {
                            break;
                        }
                        let pixels = renderer
                            .source_rgba8_export(&path, time, size, fit, interpretation.as_ref(), sequence)
                            .map_err(failed)?;
                        out.push(unpremultiply(pixels));
                    }
                }
            }
        }
        if out.is_empty() && stop.now() {
            return Err(stopped());
        }
        Ok(out)
    }
}
fn seconds(micros: Option<i64>) -> Option<f64> {
    micros.map(|us| us as f64 / 1_000_000.)
}
fn decibels(level: f64) -> f64 {
    (20. * level.max(1e-9).log10() * 10.).round() / 10.
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_engine_service::resources::ResourceSnapshot;

    /// A picture slid 2 px right reads as a 2/64 slide; the same picture as 0 (w236).
    #[test]
    fn picture_shift_finds_the_slide_between_two_frames() {
        let (w, h) = (64u32, 36u32);
        let px = |dx: i64| -> Rgba {
            let mut v = vec![0u8; (w * h * 4) as usize];
            for y in 0..h as i64 {
                for x in 0..w as i64 {
                    let at = ((y * w as i64 + x) * 4) as usize;
                    let g = (((x - dx).rem_euclid(64) * 37 + y * 11) % 200) as u8;
                    v[at..at + 3].copy_from_slice(&[g, g, g]);
                }
            }
            (v, w, h)
        };
        assert_eq!(picture_shift(&px(0), &px(0)), 0.);
        assert!((picture_shift(&px(0), &px(2)) - 2. / 64.).abs() < 1e-9);
    }

    /// Every Export sheet option an agent gives reaches the export as the
    /// sheet sets it; absent ones keep today's defaults.
    #[test]
    fn native_readiness_waits_for_admission_and_mount_completion() {
        let document = u64::MAX - 810;
        let load = begin_native_load(document);
        admit_native(document, 7);
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            tx.send(native_ready(document, 8, true, &|| false).is_ok())
                .unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(10)).is_err());
        admit_native(document, 8);
        assert!(rx.recv_timeout(Duration::from_millis(10)).is_err());
        drop(load);
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        waiter.join().unwrap();
        set_resources(document, None);
    }
    #[test]
    fn native_readiness_old_generation_cannot_release_a_new_mount() {
        let document = u64::MAX - 811;
        let old = begin_native_load(document);
        set_resources(document, None);
        let new = begin_native_load(document);
        drop(old);
        assert_eq!(NATIVE_ADMISSION.lock().unwrap()[&document].loads, 1);
        drop(new);
        set_resources(document, None);
    }
    #[test]
    fn an_agents_export_options_are_the_sheets() {
        use pm_promedia::export_panel::{
            AudioCoding, Codec, ColorTag, DynamicRange, Profile, Scale,
        };
        let project = json!({"w": 1920, "h": 1080, "fps": 29.97});
        let agent = |args: Value| {
            let options = pm_mcp::services::VideoOptions::parse(&args).unwrap();
            sheet_options(&project, &options)
        };
        let plain = agent(json!({})).unwrap();
        assert_eq!(
            (plain.scale.clone(), plain.width, plain.height, plain.fps),
            (Scale::Preset(1.), 1920, 1080, 29.97)
        );
        assert_eq!(
            (plain.quality.as_str(), plain.range.as_str()),
            ("high", "all")
        );
        assert!(!plain.use_proxies && plain.captions_burn);
        let prores = agent(json!({
            "format": "prores",
            "profile": "422hq",
            "colorTag": "rec709",
            "timecode": "01:00:00;00",
            "audioCoding": "pcmFloat",
            "fps": 23.976,
            "useProxies": true,
            "captionsBurn": true,
            "captionsSidecar": "vtt",
            "dynamicRange": "hlg",
            "scale": "custom",
            "width": 1280,
            "height": 720,
            "motionBlur": false,
            "range": "work",
        }))
        .unwrap();
        assert_eq!(prores.profile, Profile::Hq);
        assert_eq!(prores.color_tag, ColorTag::Rec709);
        assert_eq!(prores.timecode, "01:00:00;00");
        assert_eq!(prores.audio_coding, AudioCoding::PcmFloat);
        assert_eq!(prores.fps, 23.976);
        assert!(prores.use_proxies && prores.captions_burn && !prores.mblur);
        assert_eq!(prores.captions_sidecar, "vtt");
        assert_eq!(prores.dynamic_range, DynamicRange::Hlg);
        assert_eq!(
            (
                prores.scale,
                prores.width,
                prores.height,
                prores.range.as_str()
            ),
            (Scale::Custom("custom".into()), 1280, 720, "work")
        );
        let hlg = agent(json!({"dynamicRange": "hlg", "dolbyVision": false})).unwrap();
        assert!(!hlg.dolby_vision && plain.dolby_vision);
        let mp4 = agent(json!({"codec": "hevc", "quality": "draft", "scale": 0.5})).unwrap();
        assert_eq!(
            (mp4.codec, mp4.quality.as_str(), mp4.scale),
            (Codec::Hevc, "draft", Scale::Preset(0.5))
        );
        // A choice the sheet does not offer is refused, as the sheet would.
        assert!(agent(json!({"quality": "best"})).is_err());
        let refused = pm_mcp::services::VideoOptions::parse(&json!({"width": 1280})).unwrap_err();
        assert!(
            refused.message.contains("custom size"),
            "{}",
            refused.message
        );
        let refused = pm_mcp::services::VideoOptions::parse(
            &json!({"format": "prores", "profile": "422", "alpha": true}),
        )
        .unwrap_err();
        assert!(refused.message.contains("4444"), "{}", refused.message);
    }
    /// An agent export takes the name it asked for while that file isn't
    /// there (w242), a fresh name when it is, and replaces it only when it
    /// asked to.
    #[test]
    fn an_agent_replaces_only_when_it_asks_to() {
        let dir = tempfile::tempdir().unwrap();
        let file_name = pm_mcp::services::export_file_name;
        assert_eq!(file_name(dir.path(), "Film", "mp4", false), "Film.mp4");
        std::fs::write(dir.path().join("Film.mp4"), b"x").unwrap();
        assert_eq!(file_name(dir.path(), "Film", "mp4", true), "Film.mp4");
        assert_eq!(file_name(dir.path(), "Film", "mp4", false), "Film 2.mp4");
        // Names are kept as asked (w262: "Ep. 3 — final" came back as Ep__3___final).
        assert_eq!(file_name(dir.path(), "Ep. 3 — final", "mp4", false), "Ep. 3 — final.mp4");
        let parse = |args| {
            pm_mcp::services::VideoOptions::parse(&args)
                .unwrap()
                .replace
        };
        assert!(parse(json!({"replace": true})));
        assert!(!parse(json!({})));
    }
    /// A capture's pin from its window alone (production adds the pageless
    /// host for a project with no window).
    fn window_pin(
        wait: bool,
    ) -> impl Fn(
        &Arc<Published>,
        &pm_compat_runner::FrameRequest,
    ) -> std::result::Result<Resources, String> {
        move |published, request| {
            resources_of(published.snapshot.doc_id, wait, request.stop)
                .map_err(|Stopped| CAPTURE_STOPPED.to_owned())?
                .ok_or_else(|| "no window".to_owned())
        }
    }
    fn snapshot(generation: u64, pending: bool) -> Option<Resources> {
        Some(Arc::new(ResourceSnapshot {
            generation,
            pending,
            ..Default::default()
        }))
    }
    /// An export, poster or agent still of a document whose window is still
    /// loading extensions waits for them; an extension's own capture (its
    /// realm may be the one loading) takes what is registered.
    /// A capture taken after the wait while an extension still loads (one
    /// that hangs) is refused, never drawn without that extension's effect.
    #[test]
    fn a_capture_never_bypasses_an_effect_still_loading() {
        let loaded = ResourceSnapshot::default();
        let loading = ResourceSnapshot {
            pending: true,
            ..Default::default()
        };
        assert!(bypasses_missing(true, &loaded));
        assert!(!bypasses_missing(true, &loading));
        assert!(!bypasses_missing(false, &loaded));
    }
    /// A frame an extension captured (a GLSL-only effect: no override
    /// wrapper, so no epoch moves) is not the answer after that effect's
    /// extension reloaded with other code, at the same document revision:
    /// the kept frame is of the definitions it was drawn with, nothing is
    /// kept or served while the reload runs, and each render draws with the
    /// resources pinned for its lookup.
    #[test]
    fn a_kept_capture_is_never_served_after_its_effect_reloaded() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let kernel = actor.handle();
        let project = json!({"id":"p","name":"Film","compId":"c","w":64,"h":36,"fps":25,"dur":1,
            "bg":"#000000","comps":{},"layers":[],"assets":{}});
        kernel
            .open(
                "capture-cache",
                pm_kernel::OpenSource::Untitled(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let doc = kernel.published("capture-cache").unwrap().snapshot.doc_id;
        let renders = Arc::new(AtomicUsize::new(0));
        let count = renders.clone();
        // Stands in for the engine child: the "pixels" are the generation of
        // the definitions the frame was drawn with; a frame drawn while they
        // load is refused, as the engine refuses it.
        let capture = cached_frames(
            kernel.clone(),
            "capture-cache".into(),
            |_| None,
            window_pin(false),
            move |_, _, resources| {
                count.fetch_add(1, Ordering::Relaxed);
                if resources.pending {
                    return Err("still loading".into());
                }
                let mut pixels = resources.generation.to_le_bytes().to_vec();
                if let Some(source) = resources.definitions.first().and_then(|d| d.glsl.as_ref()) {
                    pixels.extend_from_slice(source.source.as_bytes());
                }
                Ok(pixels)
            },
        );
        let ask = || {
            capture(&pm_compat_runner::FrameRequest {
                time: 0.5,
                width: 64,
                height: 36,
                motion_blur: true,
                stop: &never,
                published: None,
            })
        };
        let drawn = |generation: u64| Ok(generation.to_le_bytes().to_vec());
        set_resources(doc, snapshot(1, false));
        assert_eq!(ask(), drawn(1));
        assert_eq!(ask(), drawn(1));
        assert_eq!(renders.load(Ordering::Relaxed), 1, "the same frame is kept");
        // The reload starts: the old frame is not the answer, and what is
        // drawn meanwhile is not kept.
        set_resources(doc, snapshot(2, true));
        assert_eq!(ask(), Err("still loading".into()));
        assert_eq!(ask(), Err("still loading".into()));
        assert_eq!(renders.load(Ordering::Relaxed), 3);
        // The reloaded code: drawn again with it, at the same revision.
        set_resources(doc, snapshot(3, false));
        assert_eq!(ask(), drawn(3));
        assert_eq!(ask(), drawn(3));
        assert_eq!(renders.load(Ordering::Relaxed), 4);
        // A native provider changes while the compat host and document stay
        // unchanged. The first new pin must replace the kept frame anyway.
        let mut definition = pm_render::all_builtin_definitions()
            .definitions
            .into_iter()
            .find(|d| d.glsl.is_some())
            .unwrap();
        for round in ["first native registration", "native source reload"] {
            definition
                .glsl
                .as_mut()
                .unwrap()
                .source
                .push_str(&format!("\n// {round}"));
            let mut expected = 3u64.to_le_bytes().to_vec();
            expected.extend_from_slice(definition.glsl.as_ref().unwrap().source.as_bytes());
            set_resources(
                doc,
                Some(Arc::new(ResourceSnapshot {
                    generation: 3,
                    definitions: vec![definition.clone()],
                    ..Default::default()
                })),
            );
            assert_eq!(ask(), Ok(expected.clone()));
            assert_eq!(ask(), Ok(expected));
        }
        assert_eq!(
            renders.load(Ordering::Relaxed),
            6,
            "each native source gets one fresh frame"
        );
        set_resources(doc, None);
        actor.shutdown();
    }
    #[test]
    fn captures_wait_for_their_window_extensions_to_load() {
        let doc = 0x5e77_1ed0;
        set_resources(doc, snapshot(1, true));
        let of = |wait| resources_of(doc, wait, &never).unwrap();
        assert_eq!(of(false).map(|r| r.pending), Some(true));
        let waiter = std::thread::spawn(move || {
            resources_of(doc, true, &never)
                .unwrap()
                .map(|r| r.generation)
        });
        std::thread::sleep(Duration::from_millis(150));
        assert!(!waiter.is_finished(), "a capture went ahead while loading");
        set_resources(doc, snapshot(2, true));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!waiter.is_finished(), "still loading");
        set_resources(doc, snapshot(3, false));
        assert_eq!(waiter.join().unwrap(), Some(3));
        set_resources(doc, None);
        assert!(of(true).is_none());
    }
    /// Cancelling an agent's export in Background Tasks while it waits for
    /// extensions that are still loading ends the wait at once (it used to
    /// last until they settled, or two minutes); so does stopping a still.
    #[test]
    fn a_cancelled_export_or_stopped_still_stops_waiting_for_extensions_at_once() {
        let doc = 0x5e77_1ed1;
        set_resources(doc, snapshot(1, true));
        // The export, as `export_video` waits: its Background Tasks row's
        // Cancel is the stop.
        let task = crate::export_coordinator::AgentExport::start("Film", "p-wait", 10).unwrap();
        let id = task.id();
        let waiting = std::thread::spawn(move || {
            let stopped = resources_of(doc, true, &|| task.cancelled());
            task.finish(Err("cancelled".into()));
            stopped.map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!waiting.is_finished(), "it waits while extensions load");
        assert!(crate::export_coordinator::cancel_export(id));
        let cancelled = Instant::now();
        assert_eq!(waiting.join().unwrap(), Err(Stopped));
        assert!(cancelled.elapsed() < Duration::from_secs(2));
        // A still whose task is stopped: no render is started for it.
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let kernel = actor.handle();
        let project = json!({"id":"p","name":"Film","compId":"c","w":64,"h":36,"fps":25,"dur":1,
            "bg":"#000000","comps":{},"layers":[],"assets":{}});
        kernel
            .open(
                "still-wait",
                pm_kernel::OpenSource::Untitled(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let open = kernel.published("still-wait").unwrap().snapshot.doc_id;
        set_resources(open, snapshot(1, true));
        let still = cached_frames(
            kernel.clone(),
            "still-wait".into(),
            |_| None,
            window_pin(true),
            |_, _, _| panic!("a stopped still was rendered"),
        );
        let started = Instant::now();
        let stop = move || started.elapsed() > Duration::from_millis(150);
        let answer = still(&pm_compat_runner::FrameRequest {
            time: 0.,
            width: 64,
            height: 36,
            motion_blur: false,
            stop: &stop,
            published: None,
        });
        assert_eq!(answer, Err(CAPTURE_STOPPED.to_owned()));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the stop was honoured after {:?}",
            started.elapsed()
        );
        set_resources(doc, None);
        set_resources(open, None);
        actor.shutdown();
    }
    /// The watch's sound facts on stand-ins for ENT's footage: a
    /// fingerpicked guitar and a knock on the phone pass the voice check,
    /// and a short exclamation slips between its 1.6 s windows.
    mod sound_facts {
        use super::super::{reach, speech_and_music};
        use std::f64::consts::PI;
        const RATE: f64 = 16_000.;

        fn noise(seed: &mut u64) -> f64 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 7;
            *seed ^= *seed << 17;
            (*seed >> 11) as f64 / (1u64 << 53) as f64 * 2. - 1.
        }
        /// Outdoor ambience: a brown rumble with a little hiss.
        fn room(seconds: f64, level: f64, seed: u64) -> Vec<f64> {
            let mut seed = seed | 1;
            let mut brown = 0.;
            (0..(seconds * RATE) as usize)
                .map(|_| {
                    brown = (brown + 0.02 * noise(&mut seed)) * 0.995;
                    level * (brown * 4. + 0.15 * noise(&mut seed))
                })
                .collect()
        }
        /// Fingerpicked: a string plucked every 0.2 s through Am, F, C and
        /// G, each a harmonic series to 4 kHz whose upper partials die
        /// first, ringing on under the next pluck.
        fn guitar(seconds: f64, level: f64) -> Vec<f64> {
            let chords = [
                [220., 261.63, 329.63, 440.],
                [174.61, 220., 261.63, 349.23],
                [261.63, 329.63, 392., 523.25],
                [196., 246.94, 293.66, 392.],
            ];
            let n = (seconds * RATE) as usize;
            let mut out = vec![0.; n];
            let mut k = 0;
            while k as f64 * 0.2 < seconds {
                let at = k as f64 * 0.2;
                let f = chords[(at / 1.6) as usize % 4][k % 4];
                for (i, v) in out.iter_mut().enumerate().skip((at * RATE) as usize) {
                    let t = i as f64 / RATE - at;
                    let mut h = 1;
                    while f * (h as f64) < 4000. {
                        *v += (2. * PI * f * h as f64 * t).sin() / h as f64 * (-t * (2.5 + 1.5 * h as f64)).exp();
                        h += 1;
                    }
                }
                k += 1;
            }
            let peak = out.iter().fold(0f64, |m, v| m.max(v.abs()));
            out.iter().map(|v| level * v / peak).collect()
        }
        /// A hand on the phone: 40 ms of broadband noise, falling fast.
        fn knock(seconds: f64, at: f64, level: f64, seed: u64) -> Vec<f64> {
            let mut seed = seed | 1;
            let mut out = vec![0.; (seconds * RATE) as usize];
            let from = (at * RATE) as usize;
            for i in 0..(0.04 * RATE) as usize {
                out[from + i] = level * noise(&mut seed) * (-(i as f64) / RATE * 90.).exp();
            }
            out
        }
        /// "Oh my god": three voiced syllables 40 ms apart on a falling,
        /// jittering pitch, a glottal pulse through three formants with
        /// breath in the voice, and a /g/ burst before the last.
        fn exclaim(seconds: f64, at: f64, level: f64, seed: u64) -> Vec<f64> {
            let mut seed = seed | 1;
            let mut out = vec![0.; (seconds * RATE) as usize];
            let syllables = [
                (0., 0.22, 210., [700., 1200., 2600.]),
                (0.26, 0.18, 190., [650., 1700., 2500.]),
                (0.48, 0.26, 160., [550., 900., 2500.]),
            ];
            for (start, length, pitch, formants) in syllables {
                let from = ((at + start) * RATE) as usize;
                let m = (length * RATE) as usize;
                let mut voice = vec![0.; m];
                let mut left = 0.;
                for (i, v) in voice.iter_mut().enumerate() {
                    let t = i as f64 / RATE;
                    let f = pitch * (1. - 0.25 * t / length) * (1. + 0.03 * noise(&mut seed));
                    left -= 1.;
                    if left <= 0. {
                        *v = 1.;
                        left = RATE / f;
                    }
                }
                for (formant, width) in formants.into_iter().zip([130., 200., 300.]) {
                    let r = (-PI * width / RATE).exp();
                    let (a1, a2) = (-2. * r * (2. * PI * formant / RATE).cos(), r * r);
                    let (mut z1, mut z2) = (0., 0.);
                    for v in voice.iter_mut() {
                        let o = *v - a1 * z1 - a2 * z2;
                        (z2, z1) = (z1, o);
                        *v = o;
                    }
                }
                let peak = voice.iter().fold(0f64, |p, v| p.max(v.abs())) + 1e-9;
                for v in voice.iter_mut() {
                    *v = *v / peak + 0.1 * noise(&mut seed);
                }
                for (i, v) in voice.iter().enumerate() {
                    out[from + i] += v * (PI * i as f64 / m as f64).sin().powf(0.6);
                }
            }
            let burst = ((at + 0.44) * RATE) as usize;
            for i in 0..(0.02 * RATE) as usize {
                out[burst + i] += 0.5 * noise(&mut seed) * (-(i as f64) / RATE * 150.).exp();
            }
            out.iter().map(|v| level * v).collect()
        }
        fn pcm(parts: &[Vec<f64>]) -> Vec<f32> {
            (0..parts[0].len()).map(|i| parts.iter().map(|p| p[i]).sum::<f64>() as f32).collect()
        }
        /// What the voice check alone (the facts before) called speech.
        fn speechlike(pcm: &[f32]) -> bool {
            pm_transcribe::vad::windows(pcm).iter().any(|w| w.speechlike())
        }
        fn seconds(spans: &[[f64; 2]]) -> f64 {
            spans.iter().map(|[a, b]| b - a).sum()
        }

        /// A span 2.39 s long whose only speech is in its last 0.8 s, past
        /// the voice check's one full window (0–1.6 s) and its last short
        /// one (1.2–2 s), is still heard: the tail they leave is checked.
        #[test]
        fn speech_in_a_short_spans_tail_is_speech() {
            let mut pcm = pcm(&[room(3., 0.004, 13), exclaim(3., 1.65, 0.08, 17)]);
            pcm.truncate((2.39 * RATE) as usize);
            let (speech, _) = speech_and_music(&pcm, 16_000);
            assert!(speech.iter().any(|[a, b]| *a <= 1.7 && *b >= 2.3), "{speech:?}");
        }

        #[test]
        fn a_fingerpicked_guitar_is_music_not_speech() {
            let pcm = pcm(&[room(10., 0.004, 3), guitar(10., 0.25)]);
            assert!(speechlike(&pcm), "the voice check alone hears the plucks as syllables");
            let (speech, music) = speech_and_music(&pcm, 16_000);
            assert!(speech.is_empty(), "{speech:?}");
            assert!(seconds(&music) >= 6., "{music:?}");
        }

        /// A bed is music from its first note: the stretch before the
        /// voice check's first window of its notes is no pause between
        /// words. These are the detector's steps over the opening of the
        /// guitar bed that was read as music from 0.8 s: 0.16 s of silence,
        /// then notes.
        #[test]
        fn a_bed_is_music_from_its_first_note() {
            let floor = -59.4;
            let opening = [
                (-40., 0.12), (-24., 0.01), (-27., 0.03), (-25., 0.12), (-8., 0.08), (12., 0.02), (17., 0.), (21., 0.),
                (17., 0.), (15., 0.), (13., 0.), (11., 0.), (11., 0.), (10., 0.), (9., 0.01), (13., 0.01), (14., 0.),
                (14., 0.), (13., 0.), (13., 0.), (13., 0.), (13., 0.), (12., 0.), (14., 0.01), (23., 0.), (22., 0.),
            ];
            let steps: Vec<(f64, f64)> =
                opening.iter().chain(std::iter::repeat_n(&(13., 0.), 600)).map(|(db, flatness)| (floor + db, *flatness)).collect();
            let length = steps.len() as f64 * 0.032;
            let music = reach(vec![[0.8, 20.]], floor, &steps, 0.032, length);
            assert_eq!(music.len(), 1, "{music:?}");
            assert!((music[0][0] - 0.16).abs() < 1e-9 && music[0][1] == length, "{music:?}");
        }

        #[test]
        fn a_knock_on_the_phone_is_not_speech() {
            let pcm = pcm(&[room(10., 0.012, 5), knock(10., 0.05, 0.25, 9)]);
            assert!(speechlike(&pcm), "the voice check alone hears the knock as a word");
            assert_eq!(speech_and_music(&pcm, 16_000), (vec![], vec![]));
        }

        #[test]
        fn a_short_exclamation_is_speech() {
            let pcm = pcm(&[room(10., 0.004, 7), exclaim(10., 7., 0.08, 11)]);
            assert!(!speechlike(&pcm), "the voice check's 1.6 s windows miss it");
            let (speech, music) = speech_and_music(&pcm, 16_000);
            assert!(speech.iter().any(|[a, b]| *a <= 7. && *b >= 7.7), "{speech:?}");
            assert!(seconds(&speech) <= 1.6, "{speech:?}");
            assert!(music.is_empty(), "{music:?}");
        }
    }
}

#[cfg(test)]
mod relink_tests {
    use super::*;
    use pm_kernel::{KernelActor, KernelConfig, persistence::DiskFormat, session::*};

    const RATE: usize = 48_000;
    const CLICKS: [usize; 3] = [4_800, 24_000, 14_400];

    #[test]
    fn layer_media_resolves_original_with_trim_offset_and_retime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = clip(&root, "clip.mkv", &[]);
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let asset = json!({"id":"a","name":"clip.mkv","kind":"video","format":"mkv","w":64,"h":64,"fps":25,"dur":1,"timing":2,"sourcePath":path});
        let layer = json!({"id":"l","name":"Trimmed","type":"video","from":5,"dur":0.3,
            "p":{},"d":{"asset":"a","trim":{"v":0.2,"kf":[],"expr":null},"speed":{"v":2,"kf":[],"expr":null}}});
        let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":8,
            "layers":[layer],"assets":{"a":asset},"comps":{}});
        kernel
            .open(
                "p",
                pm_kernel::OpenSource::Untitled(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(
            kernel.clone(),
            PathBuf::new(),
            Default::default(),
            root,
            OverrideWindows::default(),
        );
        let (published, _) = root_of(&kernel);
        // MCP freezes the realized composition, not the kernel's canonical storage.
        let project: Value = serde_json::from_str(&to_canonical_string(
            &pm_model::canonical::realize_project(published.snapshot.document.to_value().unwrap()),
        ))
        .unwrap();
        let request = MediaRequest {
            operation: pm_mcp::services::MediaOperation::Probe,
            snapshot: FrozenProject {
                project_id: "p".into(),
                document_id: published.snapshot.doc_id,
                revision: published.snapshot.revision,
                project: Arc::new(project.clone()),
            },
            asset: Some(project["assets"]["a"].clone()),
            layer: Some(project["layers"][0].clone()),
            arguments: json!({}),
        };
        let result = pm_mcp::media_tools::run(jobs.as_ref(), &request)
            .unwrap()
            .value;
        assert_eq!(result["asset"]["id"], "a");
        assert_eq!(result["layer"]["id"], "l");
        assert_eq!(result["layer"]["from"], json!(5.));
        assert_eq!(result["layer"]["duration"], json!(0.3));
        assert_eq!(result["layer"]["sourceStart"], json!(0.2));
        assert_eq!(result["layer"]["sourceEnd"], json!(0.8));
        assert_eq!(
            result["layer"]["from"].as_f64().unwrap()
                + result["layer"]["duration"].as_f64().unwrap(),
            5.3
        );
        // Asset inspection still uses source time and has no clip metadata.
        let mut asset_request = request.clone();
        asset_request.layer = None;
        let asset_result = pm_mcp::media_tools::run(jobs.as_ref(), &asset_request)
            .unwrap()
            .value;
        assert_eq!(asset_result["asset"]["id"], "a");
        assert!(asset_result.get("layer").is_none());
        actor.shutdown();
    }

    fn ffmpeg_path() -> PathBuf {
        std::env::var_os("PM_FFMPEG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var("HOME").unwrap())
                    .join("Library/Caches/powermove-engine/ffmpeg/out")
            })
            .join("bin/ffmpeg")
    }

    /// A one-second clip with a picture and one mono PCM stream per click.
    fn clip(root: &Path, name: &str, clicks: &[usize]) -> PathBuf {
        let path = root.join(name);
        let mut command = std::process::Command::new(ffmpeg_path());
        command.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"]);
        command.args(["-i", "testsrc2=size=64x64:rate=25:duration=1"]);
        for at in clicks {
            command
                .args(["-f", "lavfi", "-i"])
                .arg(format!("aevalsrc='0.9*eq(n\\,{at})':s={RATE}:d=1"));
        }
        command.args(["-map", "0:v"]);
        for k in 0..clicks.len() {
            command.args(["-map", &format!("{}:a", k + 1)]);
        }
        command.args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le"]);
        assert!(command.arg(&path).status().unwrap().success());
        path
    }

    fn root_of(kernel: &KernelHandle) -> (Arc<Published>, Value) {
        let published = kernel.published("p").unwrap();
        let root = serde_json::from_str(&to_canonical_string(
            &published.snapshot.root().unwrap().to_value(),
        ))
        .unwrap();
        (published, root)
    }

    /// The clicks heard from `asset` as the only clip, through the mix graph.
    fn heard(kernel: &KernelHandle, asset: &str) -> Vec<usize> {
        let (_, mut root) = root_of(kernel);
        root["layers"] = json!([{"id":"V","type":"video","name":"V","from":0,"dur":1,"on":true,
            "solo":false,"group":null,"parent":null,"p":{},"fx":[],"masks":[],
            "d":{"asset":asset,"trim":0,"speed":1,"embeddedAudio":true}}]);
        let source = PathBuf::from(root["assets"][asset]["sourcePath"].as_str().unwrap());
        let doc =
            pm_model::Document::new(Some(pm_model::json::parse(&root.to_string()).unwrap()), 1);
        let cache = pm_audio::SourceCache::new(64 << 20, 0);
        let resolver = move |_: &str| Some(source.clone());
        let graph =
            pm_audio::MixGraph::build(&doc, "c", &mut pm_eval::Evaluator::new(), &cache, &resolver)
                .unwrap();
        let mut mixer = pm_audio::Mixer::new(
            pm_audio::MixFormat::stereo(RATE as u32),
            Arc::new(doc),
            Arc::new(graph),
            pm_eval::Evaluator::new(),
            cache.clone(),
        );
        let mut left = vec![];
        let summary = pm_audio::offline::render(&mut mixer, 0, RATE as i64, 4096, |_, inter| {
            left.extend(inter.iter().step_by(2).copied());
            Ok(())
        })
        .unwrap();
        cache.shutdown();
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        CLICKS
            .iter()
            .enumerate()
            .filter(|(_, at)| left[*at - 2..*at + 3].iter().any(|v| v.abs() > 0.2))
            .map(|(k, _)| k)
            .collect()
    }

    /// What a watch says is heard is what the mix plays: a clip switched
    /// off, one in a group switched off and, while another solos, every
    /// other clip are silent; a precomposition's clip sounds where the
    /// composition plays it; Interpret Footage's rate reads its media
    /// faster (each second of the clip two of the file).
    #[test]
    fn a_watch_hears_the_clips_the_mix_plays() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = clip(&root, "v.mov", &CLICKS[..1]);
        let layer = |id: &str, from: f64, dur: f64, extra: Value| {
            let mut l = json!({"id":id,"type":"video","name":id,"from":from,"dur":dur,"on":true,"solo":false,
                "group":null,"parent":null,"p":{},"fx":[],"masks":[],
                "d":{"asset":"a","trim":0,"speed":1,"embeddedAudio":true}});
            for (k, v) in extra.as_object().unwrap() {
                l[k] = v.clone();
            }
            l
        };
        let doc = |layers: Value| {
            let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":8,"bg":"#000000",
                "assets":{"a":{"id":"a","name":"v.mov","kind":"video","dur":1,"sourcePath":file},
                    "fast":{"id":"fast","name":"v.mov","kind":"video","dur":0.5,"sourcePath":file,"interpret":{"frameRate":50}}},
                "comps":{"pre":{"id":"pre","name":"Pre","w":64,"h":64,"fps":25,"dur":1,"bg":"#000000",
                    "layers":[layer("inner", 0., 1., json!({}))]}},
                "layers": layers});
            pm_model::Document::new(Some(pm_model::json::parse(&project.to_string()).unwrap()), 1)
        };
        let heard = |doc: &pm_model::Document| -> std::collections::BTreeMap<String, Vec<[f64; 2]>> {
            let cache = pm_audio::SourceCache::new(64 << 20, 0);
            let path = file.clone();
            let resolver = move |_: &str| Some(path.clone());
            let graph =
                pm_audio::MixGraph::build(doc, "c", &mut pm_eval::Evaluator::new(), &cache, &resolver).unwrap();
            let voices = heard_voices(&graph, doc, 0., 8.).unwrap();
            cache.shutdown();
            let r3 = |v: f64| (v * 1000.).round() / 1000.;
            voices
                .into_iter()
                .map(|v| (v.clip.unwrap(), v.runs.concat().into_iter().map(|[t, m]| [r3(t), r3(m)]).collect()))
                .collect()
        };
        let got = heard(&doc(json!([
            layer("L1", 0., 1., json!({})),
            layer("off", 1., 1., json!({"on": false})),
            {"id":"P","type":"precomp","name":"P","from":2,"dur":1,"on":true,"solo":false,"group":null,"parent":null,
             "p":{},"fx":[],"masks":[],"d":{"comp":"pre","trim":0,"speed":1}},
            {"id":"G","type":"group","name":"G","from":0,"dur":8,"on":false,"solo":false,"group":null,"parent":null,
             "p":{},"fx":[],"masks":[],"d":{}},
            layer("grouped", 3., 1., json!({"group": "G"})),
            layer("F", 4., 0.5, json!({"d":{"asset":"fast","trim":0,"speed":1,"embeddedAudio":true}})),
        ])));
        assert_eq!(got.keys().map(String::as_str).collect::<Vec<_>>(), ["F", "L1", "inner"], "{got:?}");
        assert_eq!(got["L1"], [[0., 0.], [1., 1.]]);
        assert_eq!(got["inner"], [[2., 0.], [3., 1.]], "the precomposition plays it at 2 s");
        let fast = &got["F"];
        assert_eq!(fast[0], [4., 0.]);
        let last = fast.last().unwrap();
        assert!((last[0] - 4.5).abs() < 1e-3 && (last[1] - 1.).abs() < 2e-3, "{fast:?}");
        let solo = heard(&doc(json!([layer("L1", 0., 1., json!({"solo": true})), layer("L2", 1., 1., json!({}))])));
        assert_eq!(solo.keys().map(String::as_str).collect::<Vec<_>>(), ["L1"], "{solo:?}");
    }

    /// A composition with its audioGain (the master fader) at 0 plays
    /// nothing: none of its clips is a voice, so a watch reads no words of
    /// it; any gain over 0 plays them again.
    #[test]
    fn a_composition_at_no_gain_plays_no_voices() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = clip(&root, "v.mov", &CLICKS[..1]);
        let voices = |gain: f64| {
            let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":8,"bg":"#000000","audioGain":gain,
                "assets":{"a":{"id":"a","name":"v.mov","kind":"video","dur":1,"sourcePath":file}},"comps":{},
                "layers":[{"id":"L1","type":"video","name":"L1","from":0,"dur":1,"on":true,"solo":false,"group":null,
                    "parent":null,"p":{},"fx":[],"masks":[],"d":{"asset":"a","trim":0,"speed":1,"embeddedAudio":true}}]});
            let doc = pm_model::Document::new(Some(pm_model::json::parse(&project.to_string()).unwrap()), 1);
            let cache = pm_audio::SourceCache::new(64 << 20, 0);
            let path = file.clone();
            let resolver = move |_: &str| Some(path.clone());
            let graph =
                pm_audio::MixGraph::build(&doc, "c", &mut pm_eval::Evaluator::new(), &cache, &resolver).unwrap();
            let voices = heard_voices(&graph, &doc, 0., 8.).unwrap();
            cache.shutdown();
            voices.into_iter().filter_map(|v| v.clip).collect::<Vec<_>>()
        };
        assert_eq!(voices(0.), Vec::<String>::new());
        assert_eq!(voices(0.5), ["L1"]);
    }

    /// Media watched with Interpret Footage's rate is heard as its picture
    /// plays it: a click 0.1 s into the file sounds 0.05 s into media
    /// conformed to twice its rate, and its voice reads the file at twice
    /// the speed.
    #[test]
    fn conformed_media_is_heard_with_its_picture() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = clip(&root, "v.mov", &[4_800]);
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let asset = json!({"id":"a","name":"v.mov","kind":"video","format":"mov","w":64,"h":64,"fps":25,"dur":1,
            "timing":2,"sourcePath":path,"interpret":{"frameRate":50}});
        let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":8,"layers":[],"assets":{"a":asset},"comps":{}});
        kernel
            .open("p", pm_kernel::OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()))
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(kernel.clone(), PathBuf::new(), Default::default(), root, OverrideWindows::default());
        let (published, _) = root_of(&kernel);
        let project: Value = serde_json::from_str(&to_canonical_string(&pm_model::canonical::realize_project(
            published.snapshot.document.to_value().unwrap(),
        )))
        .unwrap();
        let request = MediaRequest {
            operation: pm_mcp::services::MediaOperation::SampleFrames,
            snapshot: FrozenProject {
                project_id: "p".into(),
                document_id: published.snapshot.doc_id,
                revision: published.snapshot.revision,
                project: Arc::new(project.clone()),
            },
            asset: Some(project["assets"]["a"].clone()),
            layer: None,
            arguments: json!({"assetId": "a"}),
        };
        let sound = span_sound(
            &jobs,
            &pm_mcp::media_tools::SoundRequest { request, start: 0., end: 0.5, rate: 16_000, stop: Default::default() },
        )
        .unwrap();
        let loudest = sound.samples.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!((loudest as i64 - 800).abs() < 48, "the click at sample {loudest} (0.05 s is 800)");
        assert_eq!(sound.voices[0].runs, [vec![[0., 0.], [0.5, 1.]]]);
        assert!(sound.notes.iter().any(|n| n.starts_with("Interpret Footage plays it at 2.000×")), "{:?}", sound.notes);
        actor.shutdown();
    }

    /// A file's streams sound summed, as the mixer sums them: the same click
    /// on two streams reads 6 dB louder, in peak and in loudness, than on
    /// one.
    #[test]
    fn a_files_streams_are_metered_as_they_sound_together() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (one, two) = (clip(&root, "one.mov", &[4_800]), clip(&root, "two.mov", &[4_800, 4_800]));
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let entry = |index: u32| json!({"index":index,"channels":1,"sampleRate":48000,"on":true});
        let asset = |id: &str, path: &Path, streams: Value| {
            json!({"id":id,"name":id,"kind":"video","format":"mov","w":64,"h":64,"fps":25,"dur":1,
                "timing":2,"sourcePath":path,"audioStreams":streams})
        };
        let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":8,"layers":[],"comps":{},"assets":{
            "one":asset("one", &one, json!([entry(1)])),"two":asset("two", &two, json!([entry(1), entry(2)]))}});
        kernel
            .open("p", pm_kernel::OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()))
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(kernel.clone(), PathBuf::new(), Default::default(), root, OverrideWindows::default());
        let (published, _) = root_of(&kernel);
        let project: Value = serde_json::from_str(&to_canonical_string(&pm_model::canonical::realize_project(
            published.snapshot.document.to_value().unwrap(),
        )))
        .unwrap();
        let sound = |id: &str| {
            let request = MediaRequest {
                operation: pm_mcp::services::MediaOperation::SampleFrames,
                snapshot: FrozenProject {
                    project_id: "p".into(),
                    document_id: published.snapshot.doc_id,
                    revision: published.snapshot.revision,
                    project: Arc::new(project.clone()),
                },
                asset: Some(project["assets"][id].clone()),
                layer: None,
                arguments: json!({"assetId": id}),
            };
            let stop = Default::default();
            span_sound(&jobs, &pm_mcp::media_tools::SoundRequest { request, start: 0., end: 1., rate: 16_000, stop }).unwrap()
        };
        let (one, two) = (sound("one"), sound("two"));
        let louder = |a: Option<f64>, b: Option<f64>| b.unwrap() - a.unwrap();
        assert!((louder(one.peak_db, two.peak_db) - 6.02).abs() < 0.05, "peaks {:?}, {:?}", one.peak_db, two.peak_db);
        assert!(
            (louder(one.integrated_lufs, two.integrated_lufs) - 6.02).abs() < 0.05,
            "loudness {:?}, {:?}",
            one.integrated_lufs,
            two.integrated_lufs
        );
        actor.shutdown();
    }

    /// The agent's source frames read the file as every other path does:
    /// an untagged HD FFV1 clip as a v1 project showed it (Rec. 601, with
    /// `videoColor`), natively (Rec. 709), and with a matrix chosen in
    /// Interpret Footage over the v1 reading (the native picture again).
    #[test]
    fn the_agents_source_frames_follow_interpret_footage_and_the_v1_reading() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let clip = root.join("untagged.mkv");
        let made = std::process::Command::new(ffmpeg_path())
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=25",
            ])
            .args(["-frames:v", "2", "-c:v", "ffv1", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(root.join("journals")),
            ..Default::default()
        });
        let kernel = actor.handle();
        kernel
            .shell(ShellCall::AttachLibrary {
                profile: root.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let asset = |id: &str, extra: Value| {
            let mut a = json!({"id":id,"name":"untagged.mkv","kind":"video","format":"mkv",
                "w":1280,"h":720,"dur":0.08,"fps":25,"timing":2,"sourcePath":clip});
            for (k, v) in extra.as_object().unwrap() {
                a[k] = v.clone();
            }
            a
        };
        let project = json!({"id":"p","name":"Film","compId":"c","w":64,"h":36,"fps":25,"dur":1,
        "bg":"#000000","comps":{},"layers":[],"assets":{
            "native": asset("native", json!({})),
            "v1": asset("v1", json!({"videoColor":"electron"})),
            "chosen": asset("chosen", json!({"videoColor":"electron","interpret":{"matrix":"bt709"}})),
        }});
        kernel
            .shell(ShellCall::Open {
                id: "p".into(),
                source: SessionSource::New(pm_model::json::parse(&project.to_string()).unwrap()),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(
            kernel.clone(),
            PathBuf::new(),
            Default::default(),
            root.clone(),
            OverrideWindows::default(),
        );
        let frames = |id: &str| -> Vec<u8> {
            let (published, project) = root_of(&kernel);
            let request = MediaRequest {
                operation: pm_mcp::services::MediaOperation::SampleFrames,
                snapshot: FrozenProject {
                    project_id: "p".into(),
                    document_id: published.snapshot.doc_id,
                    revision: published.revision(),
                    project: Arc::new(project),
                },
                arguments: json!({}),
                asset: Some(json!({"id": id})),
                layer: None,
            };
            let times = [0.0];
            jobs.source_frames(&request, &times, (64, 36))
                .unwrap()
                .remove(0)
                .0
        };
        let apart =
            |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        let (native, v1, chosen) = (frames("native"), frames("v1"), frames("chosen"));
        assert!(apart(&native, &v1) > 8, "the v1 reading is another picture");
        assert!(
            apart(&native, &chosen) <= 1,
            "a chosen matrix wins over the v1 reading"
        );
        actor.shutdown();
    }

    /// An agent loads a LUT as Apply LUT… does: `import_media` reads and
    /// keeps the file as a `lut` asset (the record the menu writes), which
    /// `add_effect applyColorLut` takes as its input; a broken file is
    /// refused in a sentence and changes nothing.
    #[test]
    fn an_agent_imports_a_lut_file_as_a_lut_asset() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(root.join("journals")),
            ..Default::default()
        });
        let kernel = actor.handle();
        kernel
            .shell(ShellCall::AttachLibrary {
                profile: root.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let project = json!({"id":"p","name":"Film","compId":"c","w":64,"h":64,"fps":25,"dur":1,
            "bg":"#000000","comps":{},"layers":[],"assets":{}});
        kernel
            .shell(ShellCall::Open {
                id: "p".into(),
                source: SessionSource::New(pm_model::json::parse(&project.to_string()).unwrap()),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(
            kernel.clone(),
            PathBuf::new(),
            Default::default(),
            root.clone(),
            OverrideWindows::default(),
        );
        let import = |path: &Path| {
            let (published, project) = root_of(&kernel);
            jobs.import(&MediaImport {
                frozen: FrozenProject {
                    project_id: "p".into(),
                    document_id: published.snapshot.doc_id,
                    revision: published.revision(),
                    project: Arc::new(project),
                },
                path: path.to_owned(),
                folder: None,
                replace: None,
                expected_fingerprint: None,
                writer: 1,
                sequence: None,
                svg: None,
            })
        };
        let mut table = String::from("LUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    table.push_str(&format!("{} {} {}\n", r as f64 * 0.9, g, b));
                }
            }
        }
        let file = root.join("Warm.cube");
        std::fs::write(&file, table).unwrap();
        let imported = import(&file).unwrap();
        assert_eq!(
            (imported.status, imported.kind.as_str()),
            ("imported", "lut")
        );
        let asset = &root_of(&kernel).1["assets"][&imported.asset];
        assert_eq!(asset["kind"], "lut");
        assert_eq!(asset["format"], "cube");
        assert_eq!(asset["name"], "Warm.cube");
        let kept = PathBuf::from(asset["sourcePath"].as_str().unwrap());
        assert_ne!(kept, file, "a retained copy outlives the original");
        std::fs::remove_file(&file).unwrap();
        assert!(kept.is_file());
        let broken = root.join("Broken.cube");
        std::fs::write(&broken, "LUT_3D_SIZE 2\n0 0 0\n").unwrap();
        let revision = root_of(&kernel).0.revision();
        let refused = import(&broken).unwrap_err().to_string();
        assert!(
            refused.starts_with("This LUT couldn’t be read."),
            "{refused}"
        );
        assert_eq!(root_of(&kernel).0.revision(), revision);
    }

    /// Agent imports and relinks follow the same asset reading rules as a
    /// person's (`pm_builtins` tests the full audio routing table).
    #[test]
    fn an_agent_relink_keeps_which_audio_streams_are_heard() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let actor = KernelActor::spawn(KernelConfig {
            journal_root: Some(root.join("journals")),
            ..Default::default()
        });
        let kernel = actor.handle();
        kernel
            .shell(ShellCall::AttachLibrary {
                profile: root.clone(),
                format: DiskFormat::V1_2,
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let entry =
            |index: u32, on: bool| json!({"index":index,"channels":1,"sampleRate":48000,"on":on});
        let project = json!({"id":"p","name":"Film","compId":"c","w":640,"h":360,"fps":25,"dur":1,
            "bg":"#000000","comps":{},"layers":[],"assets":{
                "older":{"id":"older","name":"Older.mov","kind":"video","dur":1},
                "muted":{"id":"muted","name":"Muted.mov","kind":"video","dur":1,
                    "audioStreams":[entry(1, true), entry(2, false)]},
                "first_off":{"id":"first_off","name":"First off.mov","kind":"video","dur":1,
                    "audioStreams":[entry(1, false), entry(2, true)]},
                "late":{"id":"late","name":"Late.mp4","kind":"video","dur":1}}});
        kernel
            .shell(ShellCall::Open {
                id: "p".into(),
                source: SessionSource::New(pm_model::json::parse(&project.to_string()).unwrap()),
                electron_profile: None,
            })
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(
            kernel.clone(),
            PathBuf::new(),
            Default::default(),
            root.clone(),
            OverrideWindows::default(),
        );
        let ffmpeg = ffmpeg_path();
        let recorder = clip(&root, "recorder.mov", &CLICKS[..2]);
        let mono = clip(&root, "mono.mov", &CLICKS[2..]);
        let import = |replace: Option<&str>, path: &Path| {
            let (published, project) = root_of(&kernel);
            jobs.import(&MediaImport {
                frozen: FrozenProject {
                    project_id: "p".into(),
                    document_id: published.snapshot.doc_id,
                    revision: published.revision(),
                    project: Arc::new(project),
                },
                path: path.to_owned(),
                folder: None,
                replace: replace.map(str::to_owned),
                expected_fingerprint: None,
                writer: 1,
                sequence: None,
                svg: None,
            })
            .unwrap()
        };
        let relink = |asset: &str, path: &Path| {
            assert_eq!(import(Some(asset), path).status, "replaced");
        };
        let fresh = import(None, &recorder);
        assert_eq!(fresh.status, "imported");
        assert_eq!(
            root_of(&kernel).1["assets"][&fresh.asset]["videoColor"],
            pm_media::interpret::CAMERA_LOG_VIDEO_COLOR
        );
        relink("older", &recorder);
        assert!(
            root_of(&kernel).1["assets"]["older"]
                .get("videoColor")
                .is_none()
        );
        assert_eq!(heard(&kernel, "older"), [0]);
        relink("muted", &recorder);
        assert_eq!(heard(&kernel, "muted"), [0]);
        relink("first_off", &mono);
        assert_eq!(heard(&kernel, "first_off"), Vec::<usize>::new());
        assert_eq!(
            root_of(&kernel).1["assets"]["first_off"]["audioStreams"],
            json!([entry(1, false)])
        );
        // An older asset measures its clip as it reads it: twenty frames
        // 0.4 s into the file end 1.2 s in.
        let late = root.join("late.mp4");
        let status = std::process::Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
            .args([
                "-i",
                "testsrc2=size=64x64:rate=25:duration=0.8",
                "-c:v",
                "mpeg4",
            ])
            .args(["-output_ts_offset", "0.4"])
            .arg(&late)
            .status()
            .unwrap();
        assert!(status.success());
        relink("late", &late);
        let dur = root_of(&kernel).1["assets"]["late"]["dur"]
            .as_f64()
            .unwrap();
        assert!((dur - 1.2).abs() < 1e-3, "{dur}");
    }

    /// A watch's frames stop with its script (Stop, its time): a capture or
    /// sheet of the composition stops waiting for extensions still loading
    /// at once (it waited on them, two minutes at most), and no frame of a
    /// file is read once the watch is stopped.
    #[test]
    fn a_watchs_frames_stop_with_its_script() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = clip(&root, "clip.mkv", &[]);
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let asset = json!({"id":"a","name":"clip.mkv","kind":"video","format":"mkv","w":64,"h":64,"fps":25,"dur":1,"sourcePath":path});
        let project = json!({"id":"p","compId":"c","w":64,"h":64,"fps":25,"dur":1,"layers":[],"assets":{"a":asset},"comps":{}});
        kernel
            .open(
                "p",
                pm_kernel::OpenSource::Untitled(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                ),
            )
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(
            kernel.clone(),
            PathBuf::new(),
            Default::default(),
            root,
            OverrideWindows::default(),
        );
        let (published, _) = root_of(&kernel);
        let doc = published.snapshot.doc_id;
        let project: Value = serde_json::from_str(&to_canonical_string(
            &pm_model::canonical::realize_project(published.snapshot.document.to_value().unwrap()),
        ))
        .unwrap();
        let frozen = FrozenProject {
            project_id: "p".into(),
            document_id: doc,
            revision: published.snapshot.revision,
            project: Arc::new(project.clone()),
        };
        let composition = MediaRequest {
            operation: pm_mcp::services::MediaOperation::ContactSheet,
            snapshot: frozen.clone(),
            arguments: json!({"target": "composition"}),
            asset: None,
            layer: None,
        };
        let cell = |source| pm_mcp::media_tools::Frame { source, composition: None, since: None };
        let plan = SheetPlan { columns: 2, rows: 1, cell_width: 32, cell_height: 32 };
        // The project's window is still loading its extensions.
        set_resources(
            doc,
            Some(Arc::new(pm_engine_service::resources::ResourceSnapshot {
                generation: 1,
                pending: true,
                ..Default::default()
            })),
        );
        let started = Instant::now();
        let stop = Stop::new(move || started.elapsed() > Duration::from_millis(150));
        let capture = std::thread::spawn({
            let (jobs, frozen, stop) = (jobs.clone(), frozen.clone(), stop.clone());
            move || {
                let request = CaptureRequest { project_id: "p".into(), revision: frozen.revision, times: vec![0., 0.5], width: 64 };
                jobs.capture_snapshot_until(&request, &frozen, &stop).map(|_| ())
            }
        });
        let sheet = std::thread::spawn({
            let (jobs, request, plan, stop) = (jobs.clone(), composition.clone(), plan.clone(), stop.clone());
            move || {
                let request = SheetRequest { request, source: None, cells: vec![cell(0.), cell(0.5)], plan, stop };
                jobs.composition_sheet(&request).map(|_| ())
            }
        });
        while !(capture.is_finished() && sheet.is_finished()) && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            capture.is_finished() && sheet.is_finished(),
            "a stopped watch still waited for extensions after {:?}",
            started.elapsed()
        );
        for done in [capture.join().unwrap(), sheet.join().unwrap()] {
            let error = done.unwrap_err();
            assert!(error.message.contains(CAPTURE_STOPPED), "{error:?}");
        }
        set_resources(doc, None);
        // The file's frames, one to an image or on a sheet: none read.
        let media = MediaRequest {
            operation: pm_mcp::services::MediaOperation::SampleFrames,
            arguments: json!({}),
            asset: Some(project["assets"]["a"].clone()),
            ..composition
        };
        let source = MediaSource { asset: project["assets"]["a"].clone(), duration: Some(1.), proxy: false, layer: None };
        let stopped = Stop::new(|| true);
        let frames = FrameRequest {
            request: media.clone(),
            source: source.clone(),
            frames: vec![cell(0.), cell(0.5)],
            width: 32,
            height: 32,
            stop: stopped.clone(),
        };
        let error = jobs.sample(&frames).unwrap_err();
        assert!(error.message.contains(CAPTURE_STOPPED), "{error:?}");
        let request = SheetRequest { request: media, source: Some(source), cells: vec![cell(0.), cell(0.5)], plan, stop: stopped };
        let error = jobs.sheet(&request).unwrap_err();
        assert!(error.message.contains(CAPTURE_STOPPED), "{error:?}");
        actor.shutdown();
    }

    /// Measures an agent's frames of a graded 2D composition: a child a
    /// frame (rounds of four, as before) against one warm child for them
    /// all, and that both draw the same pictures. Needs an engine child
    /// executable: `PM_ENGINE_CHILD=…/pm-engine-service cargo test … --ignored`.
    #[test]
    #[ignore]
    fn measure_composition_frames_in_one_warm_child() {
        let child = PathBuf::from(std::env::var_os("PM_ENGINE_CHILD").expect("PM_ENGINE_CHILD"));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("shot.mov");
        let status = std::process::Command::new(ffmpeg_path())
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi"])
            .args(["-i", "testsrc2=size=1920x1080:rate=25:duration=8", "-c:v", "mpeg4", "-q:v", "4"])
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let actor = KernelActor::spawn(KernelConfig::default());
        let kernel = actor.handle();
        let layer = |id: &str, kind: &str, d: Value, fx: Value| {
            json!({"id":id,"type":kind,"name":id,"from":0,"dur":8,"on":true,"solo":false,"group":null,"parent":null,
                "p":{},"fx":fx,"masks":[],"d":d})
        };
        let project = json!({"id":"p","compId":"c","w":1920,"h":1080,"fps":25,"dur":8,"bg":"#000000","comps":{},
            "assets":{"a":{"id":"a","name":"shot.mov","kind":"video","w":1920,"h":1080,"fps":25,"dur":8,"sourcePath":path}},
            "layers":[
                layer("grade", "adjustment", json!({}), json!([
                    {"id":"wheels","type":"colorWheels","on":true,"p":{}},
                    {"id":"vignette","type":"vignette","on":true,"p":{}}])),
                layer("shot", "video", json!({"asset":"a","trim":0,"speed":1}), json!([]))]});
        kernel
            .open("p", pm_kernel::OpenSource::Untitled(pm_model::json::parse(&project.to_string()).unwrap()))
            .wait()
            .unwrap()
            .unwrap();
        let jobs = EngineJobs::new(kernel.clone(), child, Default::default(), root, OverrideWindows::default());
        std::fs::create_dir_all(&jobs.cache).unwrap();
        let (published, _) = root_of(&kernel);
        let resources: Resources = Arc::new(pm_engine_service::resources::ResourceSnapshot::default());
        let times: Vec<f64> = (0..16).map(|k| k as f64 * 0.48).collect();
        let size = Size::new(768, 432);
        let draw = |budget| {
            let began = Instant::now();
            let frames = frames_side_by_side(&jobs, &published, 25., &times, size, Capture::AgentStill, &resources, budget, &never).unwrap();
            (began.elapsed(), frames)
        };
        let (apart, before) = draw(Some(Duration::from_secs(3600)));
        let (warm, after) = draw(None);
        eprintln!("16 frames 768x432 of a graded 1080p composition: a child a frame {apart:?}, one warm child {warm:?}");
        assert_eq!(before.len(), after.len());
        for (a, b) in before.iter().zip(&after) {
            let (a, b) = (decode_png(a).unwrap(), decode_png(b).unwrap());
            let diff = a.0.iter().zip(&b.0).map(|(x, y)| u64::from(x.abs_diff(*y))).sum::<u64>() as f64 / a.0.len() as f64;
            assert!(diff < 1., "the same picture either way: {diff}");
        }
        actor.shutdown();
    }
}
