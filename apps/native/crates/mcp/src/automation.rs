use crate::{Error, Result, json_value, model};
pub use pm_exports::project::{composition_snapshot, export_projection};
pub(crate) use pm_exports::project::{document_json, working_document};
use pm_kernel::session::{SessionHandle, SessionSource, ShellCall, ShellReply};
use pm_kernel::{
    Ack, ActorHistoryMark, Call, Caller, Command, Kernel, KernelConfig, KernelEvent, KernelHandle,
    Origin, Published, Reply, Request, Selection, Snapshot, WriteBody, state::StateSnapshot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, mpsc},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AutomationEvent {
    pub project_id: String,
    pub revision: u64,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CaptureRequest {
    pub project_id: String,
    pub revision: u64,
    pub times: Vec<f64>,
    pub width: u32,
}
/// Renders a project's frames as MCP base64 image blocks.
pub trait EngineHook: Send + Sync {
    /// Settle live extension registrations before registry-dependent edits.
    /// Called on the MCP worker without the Automation mutex held.
    fn prepare_definitions(&self, _project: &str, _document: u64, _revision: u64) -> Result<()> {
        Ok(())
    }
    fn capture(&self, request: &CaptureRequest) -> Result<Value>;
    /// The box each layer draws in at its time (composition pixels, as
    /// placed): `[left, top, right, bottom]`, or null when it draws nothing.
    fn layer_boxes(
        &self,
        _project: &str,
        _document: u64,
        _revision: u64,
        _comp: &str,
        _layers: &[(String, f64)],
    ) -> Result<Vec<Option<[f64; 4]>>> {
        Err(Error::unavailable("native layer bounds"))
    }
    fn extension_probe(
        &self, _project: &str, _document: u64, _revision: u64, _ids: &[String],
    ) -> Result<Value> {
        Err(Error::unavailable("native extension probe renderer"))
    }
    fn eval_registrations(&self, _project: &str, _document: u64, _revision: u64) -> Result<Value> {
        Err(Error::unavailable("native registration evidence"))
    }
    fn measure_frame_time(&self, _project: &str, _document: u64, _revision: u64, _args: &Value) -> Result<Value> {
        Err(Error::unavailable("paired native frame timing"))
    }
    fn render_effect_lab(
        &self,
        _: &crate::effect_lab::Request,
        _: &crate::effect_lab::Context,
        _: &(dyn Fn() -> bool + Sync),
    ) -> Result<crate::services::ToolOutput> {
        Err(Error::unavailable("native effect lab renderer"))
    }
    fn capture_snapshot(
        &self,
        request: &CaptureRequest,
        _snapshot: &crate::services::FrozenProject,
    ) -> Result<Value> {
        self.capture(request)
    }
    /// [`Self::capture_snapshot`] that stops drawing when `stop` says so
    /// (pm.watch: the script's Stop, its time running out, the run ending).
    fn capture_snapshot_until(
        &self,
        request: &CaptureRequest,
        snapshot: &crate::services::FrozenProject,
        _stop: &crate::media_tools::Stop,
    ) -> Result<Value> {
        self.capture_snapshot(request, snapshot)
    }
    fn scene3d_assets(
        &self,
        _snapshot: &crate::services::FrozenProject,
    ) -> Result<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        Ok(Arc::new(pm_scene3d::geometry::NoAssets))
    }
    fn resolve_media(
        &self,
        _: &crate::services::MediaRequest,
    ) -> Result<crate::media_tools::MediaSource> {
        Err(Error::unavailable(
            "engine original media resolver and evaluated source timing",
        ))
    }
    /// Writes a movie to `out` with only the subject of the source left, from
    /// `range.0` to `range.1` seconds of it, at the source's own times.
    /// `subject`: "person", "object" or "auto".
    fn cut_out(
        &self,
        _: &crate::services::MediaRequest,
        _out: &std::path::Path,
        _range: (f64, f64),
        _subject: &str,
        _progress: &dyn Fn(f64),
        _stop: &crate::media_tools::Stop,
    ) -> Result<crate::services::Cutout> {
        Err(Error::unavailable("engine subject cutout"))
    }
    fn probe(
        &self,
        _: &crate::services::MediaRequest,
        _: &crate::media_tools::MediaSource,
    ) -> Result<crate::media_tools::Probe> {
        Err(Error::unavailable("engine native media probe"))
    }
    fn sample(&self, _: &crate::media_tools::FrameRequest) -> Result<Vec<crate::services::Image>> {
        Err(Error::unavailable("engine native source-frame decoder"))
    }
    /// How much the picture changes between each pair of source moments
    /// (0 the same, 1 entirely different).
    fn compare_frames(&self, _: &crate::media_tools::CompareRequest) -> Result<Vec<f64>> {
        Err(Error::unavailable("engine native source-frame comparison"))
    }
    /// Each pair in full: the change, the picture's slide and each side's
    /// faces. Without a picture reader beyond `compare_frames`, the change
    /// alone.
    fn compare_pictures(&self, r: &crate::media_tools::CompareRequest) -> Result<Vec<crate::media_tools::PictureCompare>> {
        Ok(self
            .compare_frames(r)?
            .into_iter()
            .map(|change| crate::media_tools::PictureCompare { change, ..Default::default() })
            .collect())
    }
    fn scan(&self, _: &crate::media_tools::ScanRequest) -> Result<crate::media_tools::Scan> {
        Err(Error::unavailable("engine informative source-frame scan"))
    }
    /// Shots and transitions over a window of source footage, with the
    /// faces and text on each shot.
    fn structure(&self, _: &crate::media_tools::StructureRequest) -> Result<crate::media_tools::Structure> {
        Err(Error::unavailable("engine picture structure"))
    }
    /// Picture-in-picture insets the frames show throughout (a phone call's
    /// face, a screen recording's webcam): `[x0, y0, x1, y1]` as fractions
    /// of the source frame.
    fn insets(&self, _: &crate::media_tools::FrameRequest) -> Result<Vec<[f64; 4]>> {
        Err(Error::unavailable("engine inset detection"))
    }
    /// How light, dark and busy each region of each frame is (`luma`):
    /// `[lo, hi, mean, spread]` of the relative luminance, regions as
    /// fractions of the source frame.
    fn luma(
        &self,
        _: &crate::media_tools::FrameRequest,
        _: &[[f64; 4]],
    ) -> Result<Vec<Vec<[f64; 4]>>> {
        Err(Error::unavailable("engine brightness read"))
    }
    /// Faces in the frames (the union of where each sat): `[x0, y0, x1, y1]`
    /// as fractions of the source frame. None found when unavailable.
    fn faces(&self, _: &crate::media_tools::FrameRequest) -> Result<Vec<[f64; 4]>> {
        Ok(vec![])
    }
    /// Faces and drawn-in text per frame, and graphics that hold still
    /// across the frames. Without a picture reader: faces only, no text.
    fn layout(&self, r: &crate::media_tools::FrameRequest) -> Result<crate::media_tools::Layout> {
        let faces = self.faces(r)?;
        Ok(crate::media_tools::Layout {
            frames: r
                .frames
                .iter()
                .map(|_| crate::media_tools::FrameLayout {
                    faces: faces.clone(),
                    ..Default::default()
                })
                .collect(),
            graphics: vec![],
        })
    }
    fn sheet(&self, _: &crate::media_tools::SheetRequest) -> Result<crate::services::Image> {
        Err(Error::unavailable(
            "engine labelled contact-sheet assembler",
        ))
    }
    /// The sheets in order. One may come back with a finished prefix of its
    /// cells, and the sheets after it not at all: the time ran out there.
    fn composition_sheets(
        &self,
        sheets: &[crate::media_tools::SheetRequest],
    ) -> Result<Vec<crate::media_tools::SheetOutput>> {
        let whole = |request: &crate::media_tools::SheetRequest| {
            Ok(crate::media_tools::SheetOutput {
                image: self.sheet(request)?,
                completed: request.cells.len(),
                left_out: vec![],
            })
        };
        sheets.iter().map(whole).collect()
    }
    fn waveform(
        &self,
        _: &crate::media_tools::WaveformRequest,
    ) -> Result<crate::media_tools::Waveform> {
        Err(Error::unavailable(
            "engine measured waveform and loudness worker",
        ))
    }
    fn mix_loudness(
        &self,
        _: &crate::media_tools::MixLoudnessRequest,
    ) -> Result<crate::media_tools::MixLoudness> {
        Err(Error::unavailable(
            "engine rendered mix loudness worker",
        ))
    }
    /// Where one recording sounds against another (cross-correlation of
    /// their loudness contours).
    fn align(&self, _: &crate::media_tools::AlignRequest) -> Result<Value> {
        Err(Error::unavailable("engine sound alignment"))
    }
    /// Tempo, beats, bars and onsets of what a source plays.
    fn beats(&self, _: &crate::media_tools::BeatsRequest) -> Result<Value> {
        Err(Error::unavailable("engine beat reading"))
    }
    /// What a span sounds like, mono at the rate asked, with where it holds
    /// speech, music and silence and how loud it is (`pm.watch`).
    fn sound(&self, _: &crate::media_tools::SoundRequest) -> Result<crate::media_tools::Sound> {
        Err(Error::unavailable("engine span sound"))
    }
}
/// The running app's panels and workspace (open_panel, get_panel_state,
/// interact_panel, capture_panel, computer_use_panel, set_panel_layout and the
/// live half of get_workspace_state/get_panel_layout). Runs on the main thread;
/// the worker waits for its reply. `project` is the session's attached project.
pub type AgentGrants = Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>;
pub type AgentWorkspace = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;
/// The project a grant token's run was started from (none for an app thread).
pub type AgentProjects = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// Where the person was as they last told a grant token's run something.
pub type AgentAsked = Arc<dyn Fn(&str) -> Option<pm_agents::launch::Asked> + Send + Sync>;
pub trait SurfaceHook: Send + Sync {
    fn call(&self, tool: &str, project: Option<&str>, args: &Value) -> Result<Value>;
}
/// Either the headless binary's own kernel or the running app's actor.
enum Backend {
    Owned(Box<Kernel>),
    App(Arc<crate::app_host::Host>),
}
/// One project's published state, read the same way from either backend.
pub struct ProjectView {
    pub document: u64,
    pub revision: u64,
    pub snapshot: Snapshot,
    pub selection: Selection,
    pub workspace: pm_model::Value,
    pub path: Option<PathBuf>,
}
pub enum StateRead<'a> {
    Owned(&'a StateSnapshot),
    Shared(Arc<StateSnapshot>),
}
impl std::ops::Deref for StateRead<'_> {
    type Target = StateSnapshot;
    fn deref(&self) -> &StateSnapshot {
        match self {
            Self::Owned(state) => state,
            Self::Shared(state) => state,
        }
    }
}
/// The host bound to one caller's attached document until dropped, so a
/// queued request cannot land in a replacement document that reuses the
/// project id. Without a fence, requests go to the project's current document.
pub struct Fenced<'a>(std::sync::MutexGuard<'a, Automation>);
impl Automation {
    pub fn fenced(
        host: &std::sync::Mutex<Automation>,
        document: Option<u64>,
    ) -> Result<Fenced<'_>> {
        let mut guard = host
            .lock()
            .map_err(|_| Error::unavailable("headless host stopped"))?;
        guard.document_fence = document;
        Ok(Fenced(guard))
    }
}
impl std::ops::Deref for Fenced<'_> {
    type Target = Automation;
    fn deref(&self) -> &Automation {
        &self.0
    }
}
impl std::ops::DerefMut for Fenced<'_> {
    fn deref_mut(&mut self) -> &mut Automation {
        &mut self.0
    }
}
impl Drop for Fenced<'_> {
    fn drop(&mut self) {
        self.0.document_fence = None;
        self.0.composition = None;
    }
}
/// Single owner host. Call on a dedicated worker; do not put this behind a mutex
/// that a UI thread waits for. It never discovers a profile.
pub struct Automation {
    /// Each project's `pm.state` between an agent's sessions (see
    /// `McpSession::start`), by project and agent run.
    pub(crate) script_states: HashMap<String, std::collections::BTreeMap<String, Value>>,
    /// Each project's last oversized script result (`pm.result`) between an
    /// agent's sessions, by project and agent run: an agent reads its pages
    /// in the next turn, which is a new session.
    pub(crate) script_overflows: HashMap<String, String>,
    backend: Backend,
    /// See [`Fenced`].
    document_fence: Option<u64>,
    pub(crate) composition: Option<String>,
    composition_selections: HashMap<(u64, String), Vec<String>>,
    pub profile: PathBuf,
    pub exports: PathBuf,
    pub active: Option<String>,
    sessions: HashMap<String, SessionHandle>,
    pending_opens: crate::recovery::PendingOpens,
    subscribers: Vec<mpsc::Sender<AutomationEvent>>,
    presence: Vec<mpsc::SyncSender<crate::presence::Presence>>,
    pub engine: Option<Arc<dyn EngineHook>>,
    pub surfaces: Option<Arc<dyn SurfaceHook>>,
    pub services: Option<Arc<dyn crate::services::McpServices>>,
    /// Resolves a provider run's grant token (`--agent-run`) to its run id and
    /// MCP access. Only the app issues tokens.
    pub agent_grants: Option<AgentGrants>,
    pub agent_workspace: Option<AgentWorkspace>,
    pub agent_projects: Option<AgentProjects>,
    pub agent_asked: Option<AgentAsked>,
    pub media_registry: Option<Arc<dyn crate::media::MediaRegistry>>,
    pub media_importer: Option<Arc<dyn crate::services::MediaImporter>>,
    pub speech: Option<Arc<dyn crate::services::Speech>>,
    pub threads: Option<Arc<dyn crate::services::ThreadArchive>>,
    pub export_jobs: Arc<crate::export_jobs::ExportJobs>,
    /// Loaded 3D geometry from the native import/engine worker, for snapshot-bound placement and exploded views.
    pub scene3d_assets: Option<Arc<dyn pm_scene3d::geometry::AssetGeometry>>,
    pub export_child: Arc<dyn crate::services::ExportChild>,
    pub store_reads: Option<Arc<dyn crate::store::StoreRead>>,
    pub creative: Arc<dyn crate::creative::CreativeInspection>,
    /// Extension authoring: staging, publication, forks and rebases.
    pub extensions: Option<Arc<dyn crate::extensions::ExtensionHost>>,
    pub(crate) completions: HashMap<String, crate::completion::Receipt>,
    pub(crate) completion_owners: HashMap<String, String>,
    /// Shared read-only realized project JSON cache keyed by
    /// (project_id, document_id, revision, composition) so parallel media
    /// probes share one `Arc<Value>` instead of cloning the full project.
    frozen_cache: std::sync::Mutex<Option<((String, u64, u64, Option<String>), Arc<Value>)>>,
}
impl Automation {
    /// `profile` must be an explicit, isolated native destination, never the
    /// Electron profile. Kernel's locks and copy decisions remain authoritative.
    pub fn new(profile: PathBuf, exports: PathBuf) -> Result<Self> {
        if !profile.is_absolute() || !exports.is_absolute() {
            return Err(Error::invalid(
                "Use absolute native profile and export paths",
            ));
        }
        std::fs::create_dir_all(&profile)?;
        let mut kernel = Kernel::new(KernelConfig {
            journal_root: Some(profile.join("journals")),
            backup_root: Some(profile.join("backups")),
            ..Default::default()
        });
        match kernel
            .shell(ShellCall::AttachLibrary {
                profile: profile.clone(),
                format: pm_kernel::persistence::DiskFormat::V1_2,
                electron_profile: None,
            })
            .map_err(Error::kernel)?
        {
            ShellReply::Library(pm_kernel::locks::OpenDecision::Writable) => {}
            other => return Err(Error::kernel(other)),
        }
        Ok(Self::with_backend(
            Backend::Owned(Box::new(kernel)),
            profile,
            exports,
        ))
    }
    /// Attach to the running app's kernel actor and session slot.
    pub fn attached(host: Arc<crate::app_host::Host>, exports: PathBuf) -> Self {
        let profile = host.profile.clone();
        Self::with_backend(Backend::App(host), profile, exports)
    }
    fn with_backend(backend: Backend, profile: PathBuf, exports: PathBuf) -> Self {
        Self {
            backend,
            document_fence: None,
            composition: None,
            composition_selections: HashMap::new(),
            script_states: HashMap::new(),
            script_overflows: HashMap::new(),
            profile,
            exports,
            active: None,
            sessions: HashMap::new(),
            pending_opens: Default::default(),
            subscribers: Vec::new(),
            presence: Vec::new(),
            engine: None,
            surfaces: None,
            services: None,
            agent_grants: None,
            agent_workspace: None,
            agent_projects: None,
            agent_asked: None,
            media_registry: None,
            media_importer: None,
            speech: None,
            threads: None,
            export_jobs: Arc::new(crate::export_jobs::ExportJobs::default()),
            scene3d_assets: None,
            export_child: Arc::new(crate::services::NativeExportChild),
            store_reads: None,
            extensions: None,
            completions: Default::default(),
            completion_owners: Default::default(),
            creative: Arc::new(crate::creative::CreativeReader::default()),
            frozen_cache: std::sync::Mutex::new(None),
        }
    }
    pub(crate) fn cached_frozen(
        &self,
        key: &(String, u64, u64, Option<String>),
    ) -> Option<Arc<Value>> {
        self.frozen_cache
            .lock()
            .ok()?
            .as_ref()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
    }
    pub(crate) fn store_frozen(&self, key: (String, u64, u64, Option<String>), value: Arc<Value>) {
        if let Ok(mut slot) = self.frozen_cache.lock() {
            *slot = Some((key, value));
        }
    }
    /// The name of the step Undo takes back next.
    pub fn undo_label(&self, id: &str) -> Result<Option<String>> {
        match &self.backend {
            Backend::Owned(kernel) => Ok(kernel
                .project(id)
                .ok_or_else(|| Error::invalid("Project is not open"))?
                .store()
                .history()
                .peek_undo()
                .map(|record| record.label.clone())),
            Backend::App(host) => Ok(host
                .kernel
                .published(id)
                .ok_or_else(|| Error::invalid("Project is not open"))?
                .history
                .undo_label
                .clone()),
        }
    }
    /// The script API's live registry for `project` (the app's when none).
    pub fn script_registry(&self, project: Option<&str>) -> crate::script::Registry {
        crate::script::registry(&self.state(), project)
    }
    /// The headless binary's own kernel; none when attached to the app's actor.
    pub fn kernel(&self) -> Option<&Kernel> {
        match &self.backend {
            Backend::Owned(kernel) => Some(kernel),
            Backend::App(_) => None,
        }
    }
    #[cfg(test)]
    pub(crate) fn kernel_mut(&mut self) -> &mut Kernel {
        match &mut self.backend {
            Backend::Owned(kernel) => kernel,
            Backend::App(_) => panic!("Attached automation has no owned kernel"),
        }
    }
    fn app(&self) -> Option<&Arc<crate::app_host::Host>> {
        match &self.backend {
            Backend::Owned(_) => None,
            Backend::App(host) => Some(host),
        }
    }
    pub fn coedit_host(&self) -> Option<Arc<crate::app_host::Host>> {
        match &self.backend {
            Backend::App(host) => Some(host.clone()),
            _ => None,
        }
    }
    pub fn active_project(&self) -> Option<String> {
        match &self.backend {
            Backend::Owned(_) => self.active.clone(),
            Backend::App(host) => host.current().map(|session| session.project),
        }
    }
    pub fn state(&self) -> StateRead<'_> {
        match &self.backend {
            Backend::Owned(kernel) => StateRead::Owned(kernel.state()),
            Backend::App(host) => StateRead::Shared(host.kernel.state()),
        }
    }
    pub fn view(&self, id: &str) -> Result<ProjectView> {
        let mut view = self.original_view(id)?;
        if let Some(comp) = &self.composition {
            let non_open = view.snapshot.open_comp().as_ref() != Some(comp);
            view.snapshot = composition_snapshot(&view.snapshot, comp)?;
            if non_open {
                let layers = view.snapshot.layers(Some(comp));
                let selection = self
                    .composition_selections
                    .get(&(view.document, comp.clone()))
                    .into_iter()
                    .flatten()
                    .filter(|id| layers.iter().any(|layer| layer.id == **id))
                    .cloned()
                    .collect();
                view.selection = Selection::from_parts(selection, vec![], None);
            }
        }
        Ok(view)
    }
    pub(crate) fn video_request(
        &self,
        id: &str,
        args: &Value,
    ) -> Result<crate::services::VideoExportRequest> {
        let options = crate::services::VideoOptions::parse(args)?;
        let snapshot = self.freeze(id)?;
        if self.document_fence.is_some_and(|document| document != snapshot.document_id) {
            return Err(Error::conflict("The attached project changed before export started"));
        }
        let publication = if let Some(host) = self.app() {
            let mut published = host
                .kernel
                .published(id)
                .filter(|p| {
                    p.snapshot.doc_id == snapshot.document_id && p.revision() == snapshot.revision
                })
                .ok_or_else(|| Error::conflict("The composition changed before export started"))?;
            if let Some(comp) = self.composition.as_deref() {
                let targeted = composition_snapshot(&published.snapshot, comp)?;
                Arc::make_mut(&mut published).snapshot = targeted;
            }
            Some(published)
        } else {
            None
        };
        Ok(crate::services::VideoExportRequest {
            snapshot,
            publication,
            options,
            directory: self.exports.clone(),
            cancel: Arc::default(),
            by: "Agent".into(),
        })
    }
    pub(crate) fn original_view(&self, id: &str) -> Result<ProjectView> {
        match &self.backend {
            Backend::Owned(kernel) => {
                let project = kernel
                    .project(id)
                    .ok_or_else(|| Error::invalid("Project is not open"))?;
                let store = project.store();
                Ok(ProjectView {
                    document: store.doc_id(),
                    revision: store.revision(),
                    snapshot: store.snapshot(),
                    selection: store.selection().clone(),
                    workspace: project.workspace().clone(),
                    path: store.path().map(std::path::Path::to_path_buf),
                })
            }
            Backend::App(host) => {
                let p = host
                    .kernel
                    .published(id)
                    .ok_or_else(|| Error::invalid("Project is not open"))?;
                Ok(ProjectView {
                    document: p.snapshot.doc_id,
                    revision: p.revision(),
                    snapshot: p.snapshot.clone(),
                    selection: p.selection.clone(),
                    workspace: p.workspace.clone(),
                    path: p.path.clone(),
                })
            }
        }
    }
    pub(crate) fn scene_geometry(
        &self,
        id: &str,
    ) -> Result<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        if let Some(assets) = &self.scene3d_assets {
            return Ok(assets.clone());
        }
        match &self.engine {
            Some(engine) => engine.scene3d_assets(&self.freeze(id)?),
            None => Ok(Arc::new(pm_scene3d::geometry::NoAssets)),
        }
    }
    fn shell(&mut self, call: ShellCall) -> Result<ShellReply> {
        match &mut self.backend {
            Backend::Owned(kernel) => kernel.shell(call).map_err(Error::kernel),
            Backend::App(host) => host.shell(call),
        }
    }
    /// Bounded and nonblocking: a hidden/slow surface never stalls editing.
    pub fn subscribe_presence(&mut self) -> mpsc::Receiver<crate::presence::Presence> {
        let (tx, rx) = mpsc::sync_channel(6);
        self.presence.push(tx);
        rx
    }
    pub(crate) fn presence(
        &mut self,
        project: &str,
        run: &str,
        kind: crate::presence::Kind,
        layer: Option<String>,
    ) {
        self.presence_detail(project, run, kind, layer, None, Vec::new());
    }
    pub(crate) fn presence_detail(
        &mut self,
        project: &str,
        run: &str,
        kind: crate::presence::Kind,
        layer: Option<String>,
        property: Option<String>,
        times: Vec<f64>,
    ) {
        if self.composition.as_ref().is_some_and(|comp| {
            self.original_view(project)
                .is_ok_and(|view| view.snapshot.open_comp().as_ref() != Some(comp))
        }) {
            return;
        }
        if self.presence.is_empty() && matches!(&self.backend, Backend::Owned(_)) {
            return;
        }
        let event = crate::presence::Presence {
            project: project.into(),
            run: run.into(),
            step: self.revision(project).unwrap_or(0),
            kind,
            layer,
            property,
            times,
        };
        if let Backend::App(host) = &self.backend {
            host.publish_presence(event.clone());
        }
        self.presence.retain(|tx| {
            !matches!(
                tx.try_send(event.clone()),
                Err(mpsc::TrySendError::Disconnected(_))
            )
        });
    }
    pub fn subscribe(&mut self) -> mpsc::Receiver<AutomationEvent> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }
    fn emit(&mut self, id: &str, kind: &str) {
        let revision = self.revision(id).unwrap_or(0);
        let event = AutomationEvent {
            project_id: id.into(),
            revision,
            kind: kind.into(),
        };
        self.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
    pub fn revision(&self, id: &str) -> Result<u64> {
        Ok(self.view(id)?.revision)
    }
    /// The owned store, for headless harnesses. Production paths read `view`.
    pub fn store(&self, id: &str) -> Result<&pm_kernel::DocumentStore> {
        self.kernel()
            .ok_or_else(|| Error::unavailable("an owned kernel store"))?
            .project(id)
            .map(|p| p.store())
            .ok_or_else(|| Error::invalid("Project is not open"))
    }
    /// The authored model stays in JavaScript's UTF-16 domain. File ingress,
    /// portable export and snapshots must not round-trip it through serde JSON.
    pub fn read_document_model(&self, id: &str) -> Result<pm_model::Value> {
        let view = self.view(id)?;
        let mut project = pm_model::canonical::realize_project(working_document(&view.snapshot)?);
        if let Some(object) = project.as_object_mut() {
            object.insert("revision", pm_model::Value::Number(view.revision as f64));
        }
        Ok(project)
    }
    pub(crate) fn project_identity(&self, id: &str) -> Result<Value> {
        // Only the response metadata needs a Unicode projection. An unrelated
        // opaque authored field may contain any JavaScript UTF-16 code units.
        let view = self.view(id)?;
        let name = view
            .snapshot
            .root()
            .and_then(|root| root.get("name"))
            .and_then(|node| match node.kind() {
                pm_model::NodeKind::String(text) => text.as_str(),
                _ => None,
            });
        let mut identity = json!({"projectId": id, "name": name});
        if let Some(extensions) = self
            .app()
            .map(|host| host.project_extensions(view.document))
            && let Some(report) = extensions.report.as_object()
        {
            identity.as_object_mut().unwrap().extend(report.clone());
        }
        Ok(identity)
    }
    pub fn read_document(&self, id: &str) -> Result<Value> {
        document_json(&self.view(id)?.snapshot)
    }
    /// The effect definitions `add_effect` takes for `project` (built-ins and
    /// extensions; the newest registration of an id wins), in registry order.
    pub fn effects(&self, project: Option<&str>) -> Vec<Value> {
        // The same selection the script API's typed registry is made from.
        crate::script::visible(&self.state(), "effects", project)
            .into_iter()
            .map(|(_, definition, _)| definition)
            .collect()
    }
    /// The installed extensions: id, version and whether each is on.
    pub fn installed_extensions(&self) -> Vec<Value> {
        self.state()
            .extensions
            .values()
            .filter(|e| e.installed)
            .map(|e| json!({"id":e.id,"version":e.version,"enabled":e.enabled}))
            .collect()
    }
    /// The kernel half of `get_workspace_state`; the window adds viewport,
    /// open projects, extension health, errors and unsaved state.
    pub fn workspace_state(&self, project: Option<&str>) -> Result<Value> {
        let effects = self
            .effects(project)
            .into_iter()
            .map(|effect| json!({"id":effect["id"],"label":effect["label"],"group":effect["group"],
                "parameters":effect["params"].as_array().map(|params| params.iter().map(parameter_summary).collect::<Vec<_>>()).unwrap_or_default()}))
            .collect::<Vec<_>>();
        let extensions = self
            .installed_extensions()
            .into_iter()
            .map(|mut e| {
                e["health"] = Value::Null;
                e
            })
            .collect::<Vec<_>>();
        let (identity, selection) = match project {
            Some(id) => {
                let view = self.view(id)?;
                let document = json_value(&pm_model::canonical::realize_project(
                    view.snapshot
                        .document
                        .to_value()
                        .ok_or_else(|| Error::invalid("Missing document"))?,
                ));
                (
                    json!({"id":id,"name":document["name"],"revision":view.revision,
                        "layerCount":document["layers"].as_array().map_or(0, Vec::len),
                        "file":view.path.as_ref().map(|p| p.display().to_string()),"unsaved":null}),
                    self.selection(id)?,
                )
            }
            None => (Value::Null, Value::Null),
        };
        Ok(
            json!({"project":identity,"openProjects":[],"extensions":extensions,
            "registeredEffects":effects,"projectsScreenOpen":false,"selection":selection,
            "layout":self.panel_layout(project)?,"viewport":null,"errors":[]}),
        )
    }
    pub fn selection(&self, id: &str) -> Result<Value> {
        let s = self.view(id)?.selection;
        Ok(json!({"layers":s.layers(),"keys":s.keys(),"chan":s.channel()}))
    }
    pub fn playhead(&self, id: &str) -> f64 {
        self.state()
            .ui
            .get(id)
            .and_then(|ui| ui.transport.get("time"))
            .and_then(pm_model::Value::as_f64)
            .unwrap_or(0.0)
    }
    pub fn apply_commands(
        &mut self,
        id: &str,
        commands: Vec<Command>,
        label: &str,
        origin: Origin,
        expected_revision: u64,
        writer: u32,
    ) -> Result<Ack> {
        self.apply_commands_guarded(
            id,
            commands,
            label,
            origin,
            expected_revision,
            writer,
            false,
        )
    }
    pub(crate) fn apply_commands_guarded(
        &mut self,
        id: &str,
        commands: Vec<Command>,
        label: &str,
        origin: Origin,
        expected_revision: u64,
        writer: u32,
        outside: bool,
    ) -> Result<Ack> {
        if !matches!(origin, Origin::Mcp | Origin::Agent) {
            return Err(Error::invalid(
                "Automation edits require Mcp or Agent origin",
            ));
        }
        let body = self.scoped_body(id, WriteBody::Commands(commands), label, origin)?;
        let request = Request::new(
            Caller::realm(writer, 1, origin),
            Call::Transact {
                label: Some(label.into()),
                body,
                expected_revision: Some(expected_revision),
            },
        );
        self.call(
            id,
            if outside {
                request.outside_revision(expected_revision)
            } else {
                request
            },
        )
    }
    pub(crate) fn apply_body(
        &mut self,
        id: &str,
        body: WriteBody,
        label: &str,
        expected: u64,
        writer: u32,
        outside: bool,
    ) -> Result<Ack> {
        let body = self.scoped_body(id, body, label, Origin::Mcp)?;
        let request = Request::new(
            Caller::realm(writer, 1, Origin::Mcp),
            Call::Transact {
                label: Some(label.into()),
                body,
                expected_revision: Some(expected),
            },
        );
        self.call(
            id,
            if outside {
                request.outside_revision(expected)
            } else {
                request
            },
        )
    }

    fn scoped_body(
        &self,
        id: &str,
        body: WriteBody,
        label: &str,
        origin: Origin,
    ) -> Result<WriteBody> {
        // Plan on a private targeted tree. Only authored differences reach the
        // real actor, guarded by the same document and revision as any agent edit.
        let body = match (self.composition.as_ref(), body) {
            (Some(_), WriteBody::Commands(commands)) => {
                let snapshot = self.view(id)?.snapshot;
                let mut scratch = pm_kernel::DocumentStore::scratch(&snapshot);
                scratch.set_runtime_state(self.state().for_project(id), None);
                scratch
                    .transact(label, origin, &commands)
                    .map_err(Error::kernel)?;
                let planned = scratch.snapshot();
                let mut ops =
                    pm_model::ops::diff_node_ops(snapshot.root(), planned.root());
                // Opening the targeted composition changes nothing in its own
                // tree, but it does in the project.
                let opens = commands.iter().any(|c| {
                    matches!(
                        c,
                        pm_kernel::Command::Comp(pm_kernel::CompCommand::Open { .. })
                    )
                });
                if opens
                    && planned.open_comp() == snapshot.open_comp()
                    && let Some(comp) = planned.open_comp()
                {
                    ops.push(pm_model::Op::Leaf(pm_model::patch::Patch::set(
                        vec!["compId".into()],
                        pm_model::Value::from(comp.as_str()),
                    )));
                }
                WriteBody::Ops(ops)
            }
            (_, body) => body,
        };
        Ok(body)
    }
    fn call(&mut self, id: &str, mut request: Request) -> Result<Ack> {
        let ack = match &mut self.backend {
            Backend::Owned(kernel) => kernel
                .handle(id, request)
                .map_err(Error::kernel)?
                .reply
                .ok_or_else(|| Error::unavailable("external history continuation runtime"))?,
            Backend::App(host) => {
                let document = self
                    .document_fence
                    .or_else(|| host.kernel.published(id).map(|p| p.snapshot.doc_id))
                    .ok_or_else(|| {
                        Error::conflict("Project closed before the request was admitted")
                    })?;
                request = request.with_document(document);
                host.kernel
                    .call(id, request)
                    .wait()
                    .ok_or_else(crate::app_host::stopped)?
                    .map_err(Error::kernel)?
            }
        };
        if let Reply::Throw(e) = &ack.reply {
            return Err(Error::kernel(e));
        }
        // A notice can accompany an applied edit (notably NotDurable). Keep
        // its acknowledgement so the session still tracks and can undo it.
        if let Some(notice) = &ack.notice {
            eprintln!("MCP kernel notice: {notice:?}");
            self.emit(id, &format!("notice: {notice:?}"));
        }
        self.emit(id, "published");
        Ok(ack)
    }
    pub fn select_layers(
        &mut self,
        id: &str,
        ids: &[String],
        add: bool,
        writer: u32,
    ) -> Result<Value> {
        if let Some(comp) = &self.composition {
            let view = self.original_view(id)?;
            if view.snapshot.open_comp().as_ref() != Some(comp) {
                let selected = self
                    .composition_selections
                    .entry((view.document, comp.clone()))
                    .or_default();
                if !add {
                    selected.clear();
                }
                for id in ids {
                    if !selected.contains(id) {
                        selected.push(id.clone());
                    }
                }
                return self.selection(id);
            }
        }
        self.call(
            id,
            Request::new(
                Caller::realm(writer, 1, Origin::Mcp),
                pm_kernel::SelectionCall::Layers {
                    ids: ids.to_vec(),
                    add,
                },
            ),
        )?;
        self.selection(id)
    }
    pub fn agent_turn(&mut self, id: &str, writer: u32, active: bool) -> Result<()> {
        self.call(
            id,
            Request::new(
                Caller::realm(writer, 1, Origin::Mcp),
                pm_kernel::HistoryCall::AgentTurn { active },
            ),
        )?;
        Ok(())
    }
    /// [`Self::restore`] from a snapshot in its native form: no JSON
    /// projection, so authored strings (lone surrogates included) come back
    /// byte for byte. Current notes stay, as there.
    pub(crate) fn restore_snapshot(
        &mut self,
        id: &str,
        snapshot: &pm_kernel::Snapshot,
        expected: u64,
        writer: u32,
    ) -> Result<u64> {
        let mut project =
            pm_model::canonical::realize_project(crate::automation::working_document(snapshot)?);
        let view = self.view(id)?;
        let current = crate::automation::working_document(&view.snapshot)?;
        if let (pm_model::Value::Object(target), pm_model::Value::Object(current)) =
            (&mut project, &current)
        {
            for key in ["memory", "memoryEnabled"] {
                match current.get(key) {
                    Some(value) => {
                        target.insert(key, value.clone());
                    }
                    None => {
                        target.remove(key);
                    }
                }
            }
        }
        let ack = self
            .call(
                id,
                Request::new(
                    Caller::realm(writer, 1, Origin::Mcp),
                    Call::Restore {
                        project,
                        label: "Roll back agent changes".into(),
                        expected_revision: expected,
                        expected_document: view.document,
                    },
                ),
            )
            .map_err(|e| Error::conflict(e.message))?;
        Ok(ack.revision)
    }

    pub fn history_mark(&mut self, id: &str, writer: u32) -> Result<ActorHistoryMark> {
        match self
            .call(
                id,
                Request::new(
                    Caller::realm(writer, 1, Origin::Mcp),
                    pm_kernel::HistoryCall::Mark,
                ),
            )?
            .reply
        {
            Reply::Mark(mark) => Ok(mark),
            other => Err(Error::kernel(other)),
        }
    }
    pub fn squash(
        &mut self,
        id: &str,
        mark: &ActorHistoryMark,
        label: &str,
    ) -> Result<Option<u64>> {
        let revision = self.revision(id)?;
        let writer = mark.writer();
        match self
            .call(
                id,
                Request::new(
                    Caller::realm(writer.realm, writer.generation, Origin::Mcp),
                    pm_kernel::HistoryCall::Squash {
                        mark: mark.clone(),
                        label: label.into(),
                        expected_revision: revision,
                    },
                ),
            )?
            .reply
        {
            Reply::Entry(entry) => Ok(entry),
            other => Err(Error::kernel(other)),
        }
    }
    pub fn squash_segments(
        &mut self,
        id: &str,
        mark: &ActorHistoryMark,
        label: &str,
    ) -> Result<Option<u64>> {
        let revision = self.revision(id)?;
        let writer = mark.writer();
        match self
            .call(
                id,
                Request::new(
                    Caller::realm(writer.realm, writer.generation, Origin::Mcp),
                    pm_kernel::HistoryCall::SquashSegments {
                        mark: mark.clone(),
                        label: label.into(),
                        expected_revision: revision,
                    },
                ),
            )?
            .reply
        {
            Reply::Entry(entry) => Ok(entry),
            other => Err(Error::kernel(other)),
        }
    }
    pub fn restore(
        &mut self,
        id: &str,
        mut value: Value,
        expected: u64,
        writer: u32,
    ) -> Result<u64> {
        // Main treats notes and their agent-access setting as durable metadata,
        // not video content. Composition rollback must preserve current notes.
        let current = self.read_document(id)?;
        if let Some(target) = value.as_object_mut() {
            for key in ["memory", "memoryEnabled"] {
                if let Some(current) = current.get(key) {
                    target.insert(key.into(), current.clone());
                } else {
                    target.remove(key);
                }
            }
        }
        let document = self.view(id)?.document;
        let ack = self
            .call(
                id,
                Request::new(
                    Caller::realm(writer, 1, Origin::Mcp),
                    Call::Restore {
                        project: model(&value),
                        label: "Roll back agent changes".into(),
                        expected_revision: expected,
                        expected_document: document,
                    },
                ),
            )
            .map_err(|e| Error::conflict(e.message))?;
        Ok(ack.revision)
    }
    pub fn undo(&mut self, id: &str, origin: Origin, writer: u32) -> Result<Ack> {
        self.call(
            id,
            Request::new(
                Caller::realm(writer, 1, origin),
                pm_kernel::HistoryCall::Undo,
            ),
        )
    }
    /// Takes back what `mark`'s writer changed since it, around the edits
    /// others made meanwhile. Its answer is a [`Reply::Workspace`] when some of
    /// it is still there, under an edit someone made to the same thing.
    pub fn undo_since(&mut self, id: &str, mark: &ActorHistoryMark, label: &str) -> Result<Ack> {
        let writer = mark.writer();
        self.call(
            id,
            Request::new(
                Caller::realm(writer.realm, writer.generation, Origin::Mcp),
                pm_kernel::HistoryCall::UndoSince {
                    mark: mark.clone(),
                    label: label.into(),
                },
            ),
        )
    }
    pub fn capture_frames(&self, request: &CaptureRequest) -> Result<Value> {
        if self.revision(&request.project_id)? != request.revision {
            return Err(Error::conflict("Capture revision is stale"));
        }
        self.engine
            .as_ref()
            .ok_or_else(|| Error::unavailable("engine-service headless render"))?
            .capture(request)
    }
    /// The frozen layout digest reads saved data, never live surface controls.
    pub fn panel_layout(&self, project: Option<&str>) -> Result<Value> {
        let state = self.state();
        let saved = project
            .map(|id| self.view(id))
            .transpose()?
            .map(|view| json_value(&view.workspace));
        let named = state
            .settings
            .get("workspaces")
            .map(json_value)
            .unwrap_or(json!([]));
        let current = state.settings.get("workspace").map(json_value);
        let workspace = saved.as_ref().filter(|v| v.is_object()).or_else(|| {
            named
                .as_array()?
                .iter()
                .find(|v| Some(&v["id"]) == current.as_ref())
        });
        let registrations = state.registries.get("panels");
        // A contribution stack exposes only its winning provider, retaining
        // first-registration ordering just like object property replacement.
        let mut panels = Vec::<Value>::new();
        if let Some(registrations) = registrations {
            for entry in registrations
                .iter()
                .filter(|entry| project.map_or(entry.project.is_none(), |id| entry.visible_to(id)))
            {
                let definition = json_value(&entry.definition);
                let id = definition["id"].as_str().unwrap_or(&entry.id);
                if id.is_empty() {
                    continue;
                }
                let panel = json!({"id":id,"title":definition["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(id)});
                if let Some(previous) = panels.iter_mut().find(|v| v["id"] == id) {
                    *previous = panel;
                } else {
                    panels.push(panel);
                }
            }
        }
        let docks = workspace.and_then(|w| w["layout"]["docks"].as_array()).map(|docks| docks.iter().map(|dock| {
            let children = dock["panels"].as_array().map(|children| children.iter().map(|panel| {
                let id = panel["id"].as_str().unwrap_or("");
                let title = panel["title"].as_str().filter(|s| !s.is_empty())
                    .or_else(|| panels.iter().find(|v| v["id"] == id).and_then(|v| v["title"].as_str()))
                    .unwrap_or(id);
                json!({"id":id,"title":title,"collapsed":panel["collapsed"] == true,"flex":panel["flex"] == true,
                    "size":panel["size"].as_f64().map(|_| panel["size"].clone())})
            }).collect::<Vec<_>>()).unwrap_or_default();
            json!({"id":dock["id"].as_str().unwrap_or(""),"size":dock["size"].as_f64().map(|_| dock["size"].clone()),"panels":children})
        }).collect::<Vec<_>>()).unwrap_or_default();
        let mut identity = json!(null);
        if let Some(workspace) = workspace {
            identity = json!({});
            for key in ["id", "name"] {
                if let Some(value) = workspace.get(key) {
                    identity[key] = value.clone();
                }
            }
        }
        Ok(json!({"workspace":identity,"docks":docks,"registeredPanels":panels}))
    }
    pub fn list_projects(&mut self) -> Result<Value> {
        let rows = match self.shell(ShellCall::Recent)? {
            ShellReply::Recent(rows) => {
                rows.into_iter().map(|v| json_value(&v)).collect::<Vec<_>>()
            }
            other => return Err(Error::kernel(other)),
        };
        let mut result = json!({"currentProjectId":self.active_project(),"projects":rows});
        let pending = match self.app() {
            Some(host) => host.pending_recoveries(),
            None => self.pending_opens.list(),
        };
        if !pending.as_array().unwrap().is_empty() {
            result["pendingRecoveries"] = pending;
        }
        Ok(result)
    }
    pub fn create_project(&mut self, args: &Value) -> Result<Value> {
        let id = pm_kernel::new_id("P");
        let name = args["name"].as_str().unwrap_or("Untitled").trim();
        if name.is_empty() {
            return Err(Error::invalid("name is required"));
        }
        let w = args["width"].as_u64().unwrap_or(1920);
        let h = args["height"].as_u64().unwrap_or(1080);
        let fps = args["fps"].as_f64().unwrap_or(30.0);
        let dur = args["duration"].as_f64().unwrap_or(10.0);
        // Settings › Project › Color › Output: SDR unless asked.
        let output = match args.get("output") {
            None | Some(Value::Null) => pm_kernel::commands::comps::ProjectOutput::Sdr,
            Some(o) => o
                .as_str()
                .and_then(pm_kernel::commands::comps::ProjectOutput::parse)
                .ok_or_else(|| Error::invalid("output must be sdr, pq or hlg"))?,
        };
        let peak = args["masteringPeak"].as_f64().unwrap_or(1000.0);
        let mut value = json!({"id":id,"compId":pm_kernel::new_id("C"),"compName":"Main","comps":{},"name":name,"w":w,"h":h,"fps":fps,"dur":dur,"work":[0,dur],"bg":"#000000","layers":[],"assets":{},"params":{}});
        pm_kernel::model::set_new_project_output(&mut value, output, peak)
            .map_err(Error::invalid)?;
        if let Some(host) = self.app() {
            host.open(id.clone(), SessionSource::Created(model(&value)))?;
        } else {
            let reply = self.shell(ShellCall::Open {
                id: id.clone(),
                source: SessionSource::Created(model(&value)),
                electron_profile: None,
            })?;
            self.adopt(reply)?;
        }
        let mut result = json!({"projectId":id,"name":name,"width":w,"height":h,"fps":fps,"duration":dur,"output":output.id()});
        if output.hdr() {
            result["masteringPeak"] = json!(peak);
        }
        Ok(result)
    }
    fn adopt(&mut self, reply: ShellReply) -> Result<String> {
        match reply {
            ShellReply::Opened {
                session,
                decision: pm_kernel::locks::OpenDecision::Writable,
                recovery:
                    pm_kernel::session::RecoveryResult::None
                    | pm_kernel::session::RecoveryResult::Recovered { .. },
                ..
            } => {
                let id = session.project.clone();
                if let Some(previous) = self.active.clone().filter(|previous| previous != &id)
                    && let Some(handle) = self.sessions.get(&previous).cloned()
                {
                    self.shell(ShellCall::Close(handle))?;
                    self.sessions.remove(&previous);
                    self.emit(&previous, "closed");
                }
                self.sessions.insert(id.clone(), session);
                self.active = Some(id.clone());
                self.emit(&id, "opened");
                Ok(id)
            }
            other => Err(Error::kernel(other)),
        }
    }
    pub fn open_project(&mut self, id: &str) -> Result<Value> {
        self.open_project_choice(id, None)
    }
    pub fn open_project_choice(&mut self, id: &str, choice: Option<&Value>) -> Result<Value> {
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            || id.is_empty()
        {
            return Err(Error::invalid("Invalid projectId"));
        }
        if let Some(choice) = choice {
            // A decision names this host's pending offer. Without one (its
            // ticket expired, or a host that stopped made it) the project is
            // opened again and the decision answers the new offer, if any.
            let pending = match self.app() {
                Some(host) => host.pending_choice(id, choice),
                None => self.pending_opens.resolve(id, choice),
            };
            let choice = match pending {
                Some(choice) => choice,
                // Open here already: the ticket was spent; refuse it.
                None if self.session(id).is_ok() => choice.clone(),
                None => {
                    let opened = self.open_project_choice(id, None)?;
                    if opened["recoveryRequired"] != true {
                        return Ok(opened);
                    }
                    let mut choice = choice.clone();
                    choice["ticket"] = opened["ticket"].clone();
                    choice
                }
            };
            return match self.app() {
                Some(host) => host.decide_recovery(id, &choice),
                None => {
                    let (ticket, decision) = self.pending_opens.take(id, &choice)?;
                    let reply = self.shell(ShellCall::DecideRecovery { ticket, decision })?;
                    self.finish_open(id, reply)
                }
            };
        }
        if let Some(host) = self.app() {
            if host.current().is_none_or(|session| session.project != id) {
                return host.open(
                    id.into(),
                    SessionSource::Library {
                        profile: self.profile.clone(),
                        project: id.into(),
                    },
                );
            }
            return self.project_identity(id);
        }
        if !self.sessions.contains_key(id) {
            let reply = self.shell(ShellCall::PrepareOpen {
                id: id.into(),
                source: SessionSource::Library {
                    profile: self.profile.clone(),
                    project: id.into(),
                },
                electron_profile: None,
            })?;
            return self.finish_open(id, reply);
        }
        self.active = Some(id.into());
        self.project_identity(id)
    }
    fn finish_open(&mut self, id: &str, reply: ShellReply) -> Result<Value> {
        if let ShellReply::RecoveryRequired { ticket, recovery } = reply {
            let work = pm_kernel::journal::pending_work(&self.profile.join("journals").join(id));
            return Ok(self.pending_opens.required(id, ticket, recovery, work));
        }
        let report = if let ShellReply::Opened { info, .. } = &reply {
            crate::project_extensions::open_report(&info.extension_bundle, &self.profile).0
        } else {
            json!({})
        };
        let project = self.adopt(reply)?;
        let mut identity = self.project_identity(&project)?;
        identity
            .as_object_mut()
            .unwrap()
            .extend(report.as_object().unwrap().clone());
        Ok(identity)
    }
    /// Explicit host ingress for a caller-selected working file. This uses the
    /// same kernel session/locks, recovery decisions and resident media table
    /// as the app; it does not import metadata in place of original bytes.
    /// The frozen open_project MCP schema remains a library-ID operation.
    pub fn open_file(&mut self, id: &str, path: PathBuf) -> Result<Value> {
        if !path.is_absolute() {
            return Err(Error::invalid("Use an absolute project working-file path"));
        }
        if let Some(host) = self.app() {
            return host.open(id.into(), SessionSource::File(path));
        }
        let reply = self.shell(ShellCall::PrepareOpen {
            id: id.into(),
            source: SessionSource::File(path),
            electron_profile: None,
        })?;
        self.finish_open(id, reply)
    }
    /// Only the process owning a headless host calls this after all clients
    /// disconnect. Library autosaves are closed; unsaved working files remain
    /// recoverable and are never silently overwritten on EOF.
    pub fn close_headless(&mut self) -> Result<()> {
        if let Some(host) = self.app() {
            return host.close_headless();
        }
        let sessions = self.sessions.values().cloned().collect::<Vec<_>>();
        for session in sessions {
            let store = self.store(&session.project)?;
            // Only a working file of its own is left to recovery; a library
            // project carrying its source's path closes into the library.
            let own_file = self
                .own_file(&session.project, store.path().map(Into::into))
                .is_some();
            let call = if own_file && store.is_dirty() {
                ShellCall::DeferClose(session.clone())
            } else {
                ShellCall::Close(session.clone())
            };
            match self.shell(call)? {
                ShellReply::Closed {
                    recovery_copy: None,
                } => {}
                other => return Err(Error::kernel(other)),
            }
            self.sessions.remove(&session.project);
        }
        self.active = None;
        self.shell(ShellCall::ReleaseLibrary)?;
        Ok(())
    }
    fn session(&self, id: &str) -> Result<SessionHandle> {
        match self.app() {
            // Whichever window shows it: an agent keeps working on its project
            // when another window becomes key.
            Some(host) => host.session_of(id),
            None => self.sessions.get(id).cloned(),
        }
        .ok_or_else(|| Error::invalid("No shell session"))
    }
    pub fn save_library(&mut self, id: &str) -> Result<()> {
        let handle = self.session(id)?;
        if let Some(host) = self.app() {
            return host.save(handle, None).map(|_| ());
        }
        match self.shell(ShellCall::Save(handle))? {
            ShellReply::Saved {
                recovery_copy: None,
                ..
            } => Ok(()),
            other => Err(Error::kernel(other)),
        }
    }
    /// Keeps a session's `pm.state` for the next session of its project and
    /// run; an empty one is dropped. At most 64 are kept (each up to 64 KB).
    pub(crate) fn keep_script_state(
        &mut self,
        key: String,
        state: std::collections::BTreeMap<String, Value>,
    ) {
        // Also in the profile: each turn of an external client is a new
        // connection, often to another host process (w227: Sol's reel ids
        // were gone the next turn). Kept there for an hour of idle.
        let file = self.script_side_file("state", &key);
        if state.is_empty() {
            self.script_states.remove(&key);
            let _ = std::fs::remove_file(&file);
            return;
        }
        if self.script_states.get(&key) != Some(&state)
            && let Some(dir) = file.parent()
            && std::fs::create_dir_all(dir).is_ok()
            && let Ok(text) = serde_json::to_string(&state)
        {
            let _ = std::fs::write(&file, text);
        }
        if self.script_states.len() >= 64 && !self.script_states.contains_key(&key) {
            self.script_states.clear();
        }
        self.script_states.insert(key, state);
    }
    /// A project and run's `pm.state`: this host's, else one a host kept in
    /// the profile within the last hour.
    pub(crate) fn script_state(&self, key: &str) -> Option<std::collections::BTreeMap<String, Value>> {
        const IDLE: std::time::Duration = std::time::Duration::from_secs(3600);
        if let Some(state) = self.script_states.get(key) {
            return Some(state.clone());
        }
        let file = self.script_side_file("state", key);
        let fresh = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < IDLE));
        if !fresh {
            let _ = std::fs::remove_file(&file);
            return None;
        }
        serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()
    }
    /// Keeps a session's last oversized result for the next session of its
    /// project and run (at most 16 are kept).
    pub(crate) fn keep_script_overflow(&mut self, key: String, whole: Option<String>) {
        let Some(whole) = whole else { return };
        if self.script_overflows.get(&key) == Some(&whole) {
            return;
        }
        // Also on disk, in the profile: a host that stops between two turns
        // (and the one that takes over for the next) still has it (w227).
        let file = self.script_side_file("results", &key);
        if let Some(dir) = file.parent()
            && std::fs::create_dir_all(dir).is_ok()
        {
            let _ = std::fs::write(&file, &whole);
        }
        if self.script_overflows.len() >= 16 && !self.script_overflows.contains_key(&key) {
            self.script_overflows.clear();
        }
        self.script_overflows.insert(key, whole);
    }
    /// The kept oversized result of a project and run: this host's, else
    /// the one a host before it kept in the profile.
    pub(crate) fn script_overflow(&self, key: &str) -> Option<String> {
        self.script_overflows
            .get(key)
            .cloned()
            .or_else(|| std::fs::read_to_string(self.script_side_file("results", key)).ok())
    }
    /// A `pm.state` value too big to keep inline: kept whole in the
    /// profile beside the state, which holds a reference to it (w242: a
    /// 162 KB understand read failed the set and rolled the script back).
    pub(crate) fn keep_state_value(&self, key: &str, name: &str, text: &str) -> Option<String> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (key, name, text).hash(&mut h);
        let id = format!("{:016x}", h.finish());
        let file = self.script_side_file("state-values", &id);
        std::fs::create_dir_all(file.parent()?).ok()?;
        std::fs::write(&file, text).ok()?;
        Some(id)
    }
    pub(crate) fn state_value(&self, id: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.script_side_file("state-values", id)).ok()?;
        serde_json::from_str(&text).ok()
    }
    /// Keeps a script's returned value as one of the run's last results
    /// (`pm.result.get(id)`), and returns its id: the run's results count
    /// up from 1. At most `RESULTS_KEPT` are kept, within `RESULTS_BYTES`.
    pub(crate) fn keep_script_result(&mut self, key: &str, value: &str) -> u64 {
        const RESULTS_KEPT: usize = 12;
        const RESULTS_BYTES: usize = 16 * 1024 * 1024;
        let file = self.script_side_file("results-kept", key);
        let mut kept: Vec<(u64, String)> = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let id = kept.last().map_or(1, |(n, _)| n + 1);
        kept.push((id, value.to_owned()));
        while kept.len() > RESULTS_KEPT
            || (kept.len() > 1 && kept.iter().map(|(_, v)| v.len()).sum::<usize>() > RESULTS_BYTES)
        {
            kept.remove(0);
        }
        if let Some(dir) = file.parent()
            && std::fs::create_dir_all(dir).is_ok()
            && let Ok(text) = serde_json::to_string(&kept)
        {
            let _ = std::fs::write(&file, text);
        }
        id
    }
    /// The run's kept results, oldest first, by id.
    pub(crate) fn script_results(&self, key: &str) -> Vec<(u64, String)> {
        std::fs::read_to_string(self.script_side_file("results-kept", key))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }
    fn script_side_file(&self, kind: &str, key: &str) -> PathBuf {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        self.profile
            .join("mcp")
            .join(kind)
            .join(format!("{:016x}.json", h.finish()))
    }
    pub fn save_project(&mut self, id: &str) -> Result<Value> {
        // Pinned main c7f46a056 mcp-project-tools.ts checks filePath before
        // exporting: an associated working file saves like Cmd-S, retaining
        // external links even when their originals are currently offline.
        let view = self.view(id)?;
        if let Some(path) = self.own_file(id, view.path.clone()) {
            match self.app() {
                Some(host) => host.save_document(self.session(id)?, view.document)?,
                None => self.save_library(id)?,
            }
            self.emit(id, "saved");
            return Ok(json!({"path":path,"projectId":id}));
        }
        // A library project that carries its source's path (recovered or
        // brought in) has no working file to save in place: it saves into
        // the library (as Cmd-S does, so its next open needs no recovery)
        // and hands off as an exported file.
        if view.path.is_some() {
            let library = self.save_library(id).is_ok();
            if library {
                self.emit(id, "saved");
            }
            let mut out = self.export_project(id)?;
            out["savedInLibrary"] = json!(library);
            return Ok(out);
        }
        self.export_project(id)
    }

    /// The file a project saves to in place, as Cmd-S decides: a file
    /// session's own. A library project can carry a path (a recovered or
    /// brought-in one keeps its source's) and still saves into the library,
    /// so an agent's save of it writes a project file (w221; the same
    /// mistake as manage_project's save, w188).
    fn own_file(&self, id: &str, path: Option<PathBuf>) -> Option<PathBuf> {
        use pm_kernel::session::SessionDestination;
        let destination = match &self.backend {
            Backend::Owned(kernel) => kernel.session_metadata(id).map(|m| m.destination),
            Backend::App(host) => host
                .kernel
                .published(id)
                .and_then(|p| p.session.as_ref().map(|s| s.destination.clone())),
        };
        match destination {
            Some(SessionDestination::File(_)) | None => path,
            Some(SessionDestination::Library(_)) => None,
        }
    }

    pub fn export_project(&mut self, id: &str) -> Result<Value> {
        self.export_project_named(id, None)
    }
    /// The export, its file named `name` when given (else the project's).
    pub fn export_project_named(&mut self, id: &str, name: Option<&str>) -> Result<Value> {
        let view = self.original_view(id)?;
        std::fs::create_dir_all(&self.exports)?;
        let identity = self.project_identity(id)?;
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .or(identity["name"].as_str())
            .unwrap_or("Project")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .take(100)
            .collect::<String>();
        // A library project exports without adopting the new file as the live
        // session's destination or marking edits clean.
        let path = self
            .exports
            .join(format!("{}-{}.pmv", name, pm_kernel::new_id("export")));
        let session = self.session(id)?;
        let plan = match &self.backend {
            Backend::Owned(kernel) => {
                kernel.prepare_session_export(session, view.document, path.clone())
            }
            Backend::App(host) => host
                .kernel
                .prepare_export(session, view.document, path.clone())
                .wait()
                .ok_or_else(crate::app_host::stopped)?,
        }
        .map_err(Error::kernel)?;
        let scope = self
            .app()
            .map(|host| host.project_extensions(plan.doc_id))
            .unwrap_or_default();
        let result = write_project_file(
            plan,
            id,
            &path,
            view.path.as_deref(),
            &self.state(),
            &self.profile,
            &scope,
        )?;
        self.emit(id, "saved");
        Ok(result)
    }
    pub fn library_action(&mut self, call: ShellCall) -> Result<ShellReply> {
        self.shell(call)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_extensions_mcp_portable_export_lists_extensions_and_open_never_installs() {
        use crate::project_extensions::{Bundle, STORE_MARKER, Status};
        use std::{fs, path::PathBuf};
        let model_value = |v: Value| pm_model::json::parse(&v.to_string());
        let root = std::env::temp_dir().join(pm_kernel::new_id("pmv-bundle-test"));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let source = root.join("source");
        let recipient = root.join("recipient");
        let exports = root.join("exports");
        for id in ["toy", "unused", "store-demo"] {
            let path = source.join("extensions").join(id);
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("manifest.json"),
                json!({"id":id,"version":"1.0.0","name":id}).to_string(),
            )
            .unwrap();
            fs::write(path.join("index.ts"), "export default function () {}").unwrap();
            if id == "store-demo" {
                fs::write(
                    path.join(STORE_MARKER),
                    r#"{"repoId":"synthetic-store-id","redistributable":false}"#,
                )
                .unwrap();
            }
        }
        let mut writer = crate::Automation::new(source.clone(), exports.clone()).unwrap();
        let reply = writer
            .library_action(pm_kernel::session::ShellCall::PrepareOpen {
                id: "demo".into(),
                source: pm_kernel::session::SessionSource::New(
                    model_value(json!({
                        "name":"Synthetic", "id":"demo", "compId":"root",
                        "w":32,"h":32,"dur":1,"fps":30,"layers":[
                            {"id":"solid","type":"solid","fx":[
                                {"id":"one","type":"toy.tint","on":true,"p":{}},
                                {"id":"two","type":"store-demo.tint","on":true,"p":{}},
                                {"id":"three","type":"blur","on":true,"p":{}}
                            ]}
                        ]
                    }))
                    .unwrap(),
                ),
                electron_profile: None,
            })
            .unwrap();
        writer.adopt(reply).unwrap();
        let exported = writer.export_project("demo").unwrap();
        let path = PathBuf::from(exported["path"].as_str().unwrap());
        let project = pm_kernel::project_io::open_project(&path, Default::default()).unwrap();
        let bundle = Bundle::read(&project.file.envelope.extra).unwrap();
        assert_eq!(bundle.entries.len(), 2);
        assert_eq!(bundle.entries[0].status, Status::StoreOnly);
        assert_eq!(
            bundle.entries[0].store_id.as_deref(),
            Some("synthetic-store-id")
        );
        assert!(bundle.files("store-demo").is_none());
        assert!(bundle.files("toy").unwrap().contains_key("index.ts"));
        assert!(bundle.trusted("toy", &source), "one's own project asks");

        let mut reader = crate::Automation::new(recipient.clone(), exports).unwrap();
        let opened = reader.open_file("received", path).unwrap();
        assert_eq!(opened["extensionConsentRequired"], true);
        assert_eq!(opened["missingExtensions"].as_array().unwrap().len(), 2);
        assert!(!recipient.join("extensions").exists());
        // No tool answers for the person: not opening it, not exporting it.
        let again = reader.export_project("received").unwrap();
        let again = pm_kernel::project_io::open_project(
            &PathBuf::from(again["path"].as_str().unwrap()),
            Default::default(),
        )
        .unwrap();
        let again = Bundle::read(&again.file.envelope.extra).unwrap();
        assert!(again.files("toy").is_none());
        assert!(!bundle.trusted("toy", &recipient));
        let document = reader.read_document("received").unwrap();
        assert_eq!(document["layers"][0]["fx"][0]["type"], "toy.tint");
    }

    /// A linked folder's files are only named by path: the exported project
    /// must hold their bytes, or not be written at all.
    #[test]
    fn an_export_embeds_media_read_in_place_or_names_what_is_offline() {
        let root = tempfile::tempdir().unwrap();
        let (profile, exports) = (root.path().join("profile"), root.path().join("exports"));
        let footage = root.path().join("Footage");
        std::fs::create_dir(&footage).unwrap();
        let (used, unused) = (footage.join("used.mp4"), footage.join("unused.mp4"));
        std::fs::write(&used, b"first linked original").unwrap();
        std::fs::write(&unused, b"second linked original").unwrap();
        let triangle = footage.join("triangle.obj");
        std::fs::write(&triangle, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let asset = |id: &str, path: &std::path::Path, kind: &str| {
            json!({"id":id,"name":path.file_name().unwrap().to_str(),"kind":kind,
                "mimeType":"video/mp4","sourcePath":path,"folder":"f"})
        };
        let project = json!({
            "name":"Linked","id":"demo","compId":"root","w":32,"h":32,"dur":1,"fps":30,
            "assets":{
                "used":asset("used", &used, "video"),
                "unused":asset("unused", &unused, "video"),
                "triangle":asset("triangle", &triangle, "model"),
                "mislabelled":asset("mislabelled", &triangle, "video"),
                "generated":{"id":"generated","name":"Generated","kind":"image"}},
            "assetFolders":{"f":{"id":"f","name":"Footage","parent":null,"link":{"path":footage}}},
            "layers":[{"id":"clip","type":"video","assetId":"used"}]
        });
        let mut host = Automation::new(profile, exports.clone()).unwrap();
        let reply = host
            .library_action(pm_kernel::session::ShellCall::PrepareOpen {
                id: "demo".into(),
                source: pm_kernel::session::SessionSource::New(
                    pm_model::json::parse(&project.to_string()).unwrap(),
                ),
                electron_profile: None,
            })
            .unwrap();
        host.adopt(reply).unwrap();
        for saved in [
            host.export_project("demo").unwrap(),
            host.save_project("demo").unwrap(),
        ] {
            let path = PathBuf::from(saved["path"].as_str().unwrap());
            let opened = pm_kernel::project_io::open_project(&path, Default::default()).unwrap();
            let bytes = |id: &str| {
                let out = root.path().join(pm_kernel::new_id("out"));
                opened.file.media.get(id).unwrap().copy_to(&out).unwrap();
                std::fs::read(out).unwrap()
            };
            assert_eq!(opened.file.media.len(), 4);
            assert_eq!(bytes("used"), b"first linked original");
            assert_eq!(bytes("unused"), b"second linked original");
            assert!(!bytes("triangle").is_empty());
            assert_eq!(bytes("mislabelled"), bytes("triangle"), "the file decides");
        }
        // The project itself still reads its files in place.
        let Backend::Owned(kernel) = &host.backend else {
            unreachable!()
        };
        assert!(kernel.project("demo").unwrap().store().media().is_empty());
        // Gone: refused by name, and no partial file is left behind.
        std::fs::rename(&used, root.path().join("moved.mp4")).unwrap();
        let written = || std::fs::read_dir(&exports).unwrap().count();
        let before = written();
        let error = host.save_project("demo").unwrap_err();
        assert_eq!(error.code, "media_offline");
        assert!(error.message.contains("“used.mp4”"), "{error}");
        assert!(!error.message.contains("unused.mp4"), "{error}");
        assert_eq!(written(), before);
    }

    /// A received project can name any path on this Mac as a clip's original.
    #[test]
    fn an_export_never_packs_a_file_that_is_not_media() {
        let root = tempfile::tempdir().unwrap();
        let exports = root.path().join("exports");
        let received = root.path().join("received");
        std::fs::create_dir(&received).unwrap();
        for name in ["id_ed25519", ".env", "settings.json"] {
            std::fs::write(root.path().join(name), b"synthetic secret").unwrap();
        }
        let mut host =
            Automation::new(root.path().join("profile"), exports.clone()).unwrap();
        let absolute = root.path().join("id_ed25519");
        // A link beside the project, as an unpacked archive can hold.
        std::os::unix::fs::symlink(&absolute, received.join("linked.mp4")).unwrap();
        for (i, path) in [
            absolute.to_str().unwrap(),
            "../.env",
            "../settings.json",
            "linked.mp4",
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("received-{i}");
            let file = received.join(format!("{id}.pmv"));
            let project = json!({"name":"Received","id":id,"compId":"root","w":32,"h":32,
                "dur":1,"fps":30,"layers":[],"assets":{"a":{"id":"a","name":"Holiday.mp4",
                "kind":"video","mimeType":"video/mp4","sourcePath":path}}});
            std::fs::write(&file, project.to_string()).unwrap();
            host.open_file(&id, file).unwrap();
            let error = host.export_project(&id).unwrap_err();
            assert!(error.message.contains("isn’t a media file"), "{path}: {error}");
            assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 0, "{path}");
        }
    }

    #[test]
    fn open_foreign_entry_prevents_snapshot_restore_and_squash() {
        let root = std::env::temp_dir().join(pm_kernel::new_id("pm-mcp-open-entry"));
        {
            let mut host = Automation::new(root.clone(), root.join("exports")).unwrap();
            let id = host
                .create_project(&json!({"name":"Synthetic open entry"}))
                .unwrap()["projectId"]
                .as_str()
                .unwrap()
                .to_owned();
            let snapshot = host.read_document(&id).unwrap();
            let revision = host.revision(&id).unwrap();
            let mark = host.history_mark(&id, 23).unwrap();
            let Backend::Owned(kernel) = &mut host.backend else {
                unreachable!()
            };
            kernel
                .handle(
                    &id,
                    Request::new(
                        Caller::realm(22, 1, Origin::Interface),
                        pm_kernel::HistoryCall::Begin {
                            label: "Foreign edit".into(),
                        },
                    ),
                )
                .unwrap();
            assert_eq!(
                host.restore(&id, snapshot.clone(), revision, 23)
                    .unwrap_err()
                    .code,
                "revision_conflict"
            );
            assert_eq!(host.squash(&id, &mark, "Agent run").unwrap(), None);
            assert_eq!(host.read_document(&id).unwrap(), snapshot);
            assert!(
                host.kernel()
                    .unwrap()
                    .project(&id)
                    .unwrap()
                    .open_entry()
                    .is_some()
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Adapter to the app's existing actor. Reads are immutable; edits are awaited.
/// Selection, history and restore use the same actor messages as standalone tools.
#[derive(Clone)]
pub struct ActorAutomation {
    pub kernel: KernelHandle,
    pub engine: Option<Arc<dyn EngineHook>>,
    pub surfaces: Option<Arc<dyn SurfaceHook>>,
    pub services: Option<Arc<dyn crate::services::McpServices>>,
    pub media_registry: Option<Arc<dyn crate::media::MediaRegistry>>,
    pub export_child: Arc<dyn crate::services::ExportChild>,
}
impl ActorAutomation {
    pub fn new(kernel: KernelHandle) -> Self {
        Self {
            kernel,
            engine: None,
            surfaces: None,
            services: None,
            media_registry: None,
            export_child: Arc::new(crate::services::NativeExportChild),
        }
    }
    pub fn for_actor(&self, caller: Caller) -> pm_kernel::ActorHandle {
        self.kernel.for_actor(caller)
    }
    async fn actor_call(&self, id: &str, caller: Caller, call: impl Into<Call>) -> Result<Ack> {
        let ack = self
            .for_actor(caller)
            .call(id, call)
            .await
            .ok_or_else(|| Error::unavailable("kernel actor stopped"))?
            .map_err(Error::kernel)?;
        if let Reply::Throw(e) = &ack.reply {
            return Err(Error::kernel(e));
        }
        Ok(ack)
    }
    pub async fn select_layers(
        &self,
        id: &str,
        caller: Caller,
        ids: Vec<String>,
        add: bool,
    ) -> Result<Ack> {
        self.actor_call(id, caller, pm_kernel::SelectionCall::Layers { ids, add })
            .await
    }
    pub async fn history_mark(&self, id: &str, caller: Caller) -> Result<ActorHistoryMark> {
        match self
            .actor_call(id, caller, pm_kernel::HistoryCall::Mark)
            .await?
            .reply
        {
            Reply::Mark(mark) => Ok(mark),
            other => Err(Error::kernel(other)),
        }
    }
    pub async fn squash(
        &self,
        id: &str,
        caller: Caller,
        mark: ActorHistoryMark,
        expected_revision: u64,
        label: String,
    ) -> Result<Ack> {
        self.actor_call(
            id,
            caller,
            pm_kernel::HistoryCall::Squash {
                mark,
                label,
                expected_revision,
            },
        )
        .await
    }
    pub async fn restore(
        &self,
        id: &str,
        caller: Caller,
        value: Value,
        expected_revision: u64,
        expected_document: u64,
    ) -> Result<Ack> {
        self.actor_call(
            id,
            caller,
            Call::Restore {
                project: model(&value),
                label: "Roll back agent changes".into(),
                expected_revision,
                expected_document,
            },
        )
        .await
    }
    /// The caller runs SessionSave::run on its worker and returns the completion.
    pub async fn prepare_save(
        &self,
        session: SessionHandle,
        path: Option<PathBuf>,
    ) -> Result<pm_kernel::session::SessionSave> {
        self.kernel
            .prepare_save(session, path)
            .await
            .ok_or_else(|| Error::unavailable("kernel actor stopped"))?
            .map_err(Error::kernel)
    }
    pub async fn finish_save(
        &self,
        completion: pm_kernel::session::SessionSaveCompletion,
    ) -> Result<ShellReply> {
        self.kernel
            .finish_save(completion)
            .await
            .ok_or_else(|| Error::unavailable("kernel actor stopped"))?
            .map_err(Error::kernel)
    }
    pub fn inspect_project(&self, id: &str) -> Result<Arc<Published>> {
        self.kernel
            .published(id)
            .ok_or_else(|| Error::invalid("Project is not open"))
    }
    pub fn read_document(&self, id: &str) -> Result<Value> {
        let p = self.inspect_project(id)?;
        let mut value = json_value(&pm_model::canonical::realize_project(
            p.snapshot
                .document
                .to_value()
                .ok_or_else(|| Error::invalid("Missing document"))?,
        ));
        value["revision"] = json!(p.revision());
        Ok(value)
    }
    pub fn capture_frames(&self, request: &CaptureRequest) -> Result<Value> {
        if self.inspect_project(&request.project_id)?.revision() != request.revision {
            return Err(Error::conflict("Capture revision is stale"));
        }
        self.engine
            .as_ref()
            .ok_or_else(|| Error::unavailable("engine-service headless render"))?
            .capture(request)
    }
    pub fn subscribe(&self) -> mpsc::Receiver<KernelEvent> {
        self.kernel.subscribe()
    }
    /// Use the application's generation-bound session, without opening another
    /// store or discovering a profile. The caller must handle recovery copies.
    pub async fn save(&self, session: SessionHandle) -> Result<ShellReply> {
        self.shell(ShellCall::Save(session)).await
    }
    pub async fn save_as(&self, session: SessionHandle, path: PathBuf) -> Result<ShellReply> {
        self.shell(ShellCall::SaveAs {
            session,
            path,
            replace: false,
        })
        .await
    }
    async fn shell(&self, call: ShellCall) -> Result<ShellReply> {
        self.kernel
            .shell(call)
            .await
            .ok_or_else(|| Error::unavailable("kernel actor stopped"))?
            .map_err(Error::kernel)
    }
    pub async fn apply_commands(
        &self,
        id: &str,
        commands: Vec<Command>,
        label: String,
        origin: Origin,
        expected_revision: u64,
        writer: u32,
    ) -> Result<Ack> {
        if !matches!(origin, Origin::Mcp | Origin::Agent) {
            return Err(Error::invalid(
                "Automation edits require Mcp or Agent origin",
            ));
        }
        let ack = self
            .kernel
            .call(
                id,
                Request::new(
                    Caller::realm(writer, 1, origin),
                    Call::Transact {
                        label: Some(label),
                        body: WriteBody::Commands(commands),
                        expected_revision: Some(expected_revision),
                    },
                ),
            )
            .await
            .ok_or_else(|| Error::unavailable("kernel actor stopped"))?
            .map_err(Error::kernel)?;
        if let Reply::Throw(ref e) = ack.reply {
            return Err(Error::kernel(e));
        }
        Ok(ack)
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod layout_tests;

/// Embeds the originals the project reads in place and only names by path (a
/// linked folder's files): the store keeps no media entry for them, so the
/// export would leave them out. `source` is the project's own file, which a
/// relative path is read from. One that can't be read refuses the export
/// before anything is written. Resolves as the app's media catalog does.
///
/// The paths are the document's word, and it can come from someone else: only
/// a file Import Media would take is packed, so a project that names a private
/// key or a settings file can't carry it out in its own export.
fn embed_linked_originals(
    plan: &mut pm_kernel::SavePlan,
    source: Option<&std::path::Path>,
) -> Result<()> {
    use pm_kernel::{
        media_versions,
        project_io::{MediaEntry, MediaSource},
    };
    use pm_model::NodeKind;
    let mut found = vec![];
    let mut missing = vec![];
    let mut refused = None;
    if let Some(root) = plan.root()
        && let Some(NodeKind::Object(assets)) = root.get("assets").map(pm_model::Node::kind)
    {
        let owners = root
            .get(media_versions::FIELD)
            .and_then(|versions| versions.get("owners"));
        for (id, asset) in assets.iter() {
            let key = id.to_string_lossy();
            // An asset that owns its bytes is never read from its old path.
            if plan.embeds(&key)
                || asset.get("originalVersion").is_some()
                || owners.and_then(|o| o.get(&key)).is_some()
            {
                continue;
            }
            let text = |field: &str| match asset.get(field).map(pm_model::Node::kind) {
                Some(NodeKind::String(text)) => text.as_str().filter(|text| !text.is_empty()),
                _ => None,
            };
            let Some(path) = text("sourcePath").or_else(|| text("path")) else {
                continue;
            };
            let path = match source.and_then(std::path::Path::parent) {
                Some(folder) => folder.join(path),
                None => std::path::PathBuf::from(path),
            };
            // What a link leads to decides, not the link's own name; a file
            // that is gone keeps its path and is offline below.
            let file = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let Some((kind, _)) = pm_builtins::media_import::classify(&file) else {
                refused.get_or_insert((text("name").unwrap_or(&key).to_owned(), file));
                continue;
            };
            let bytes = if kind == "model" {
                // Its textures and buffers go with it, in one packed file.
                local_length(&path)
                    .and_then(|_| pm_scene3d::import::path::prepare(&path).ok())
                    .map(|model| MediaSource::Memory(model.bytes.into()))
            } else {
                local_length(&file).map(|length| MediaSource::File {
                    path: file,
                    length,
                    sha256: None,
                })
            };
            match bytes {
                Some(source) => found.push(MediaEntry {
                    id: id.clone(),
                    media_type: text("mimeType")
                        .or_else(|| text("mime"))
                        .unwrap_or("application/octet-stream")
                        .into(),
                    revision: MediaEntry::fresh_revision(),
                    source,
                }),
                None => missing.push(text("name").unwrap_or(&key).to_owned()),
            }
        }
    }
    if let Some((name, path)) = refused {
        return Err(Error::invalid(format!(
            "No project file was written: “{name}” names {} as its original, which isn’t a media \
             file. Remove it from the project or relink it, then try again.",
            path.display()
        )));
    }
    if !missing.is_empty() {
        const NAMED: usize = 5;
        let more = missing.len().saturating_sub(NAMED);
        let mut names = missing
            .iter()
            .take(NAMED)
            .map(|name| format!("“{name}”"))
            .collect::<Vec<_>>()
            .join(", ");
        if more > 0 {
            names.push_str(&format!(" and {more} more"));
        }
        return Err(Error {
            code: "media_offline".into(),
            message: format!(
                "No project file was written: the original media of {names} can’t be read. Relink \
                 it, or reconnect the drive it is on, then try again."
            ),
            backing: None,
        });
    }
    for entry in found {
        plan.embed_original(entry);
    }
    Ok(())
}

/// The length of a file whose bytes are on this Mac: a cloud placeholder would
/// be downloaded by reading it.
fn local_length(path: &std::path::Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        if meta.st_flags() & SF_DATALESS != 0 {
            return None;
        }
    }
    Some(meta.len())
}

/// Writes a prepared export with the extensions its project needs, and says
/// what the file is. `source` is the project's own file, if it has one.
pub(crate) fn write_project_file(
    mut plan: pm_kernel::SavePlan,
    id: &str,
    path: &std::path::Path,
    source: Option<&std::path::Path>,
    state: &StateSnapshot,
    profile: &std::path::Path,
    scope: &crate::app_host::ProjectExtensions,
) -> Result<Value> {
    let bundle = plan
        .root()
        .map(|root| {
            crate::project_extensions::collect_from_library(root, &state.for_project(id), profile, scope)
        })
        .unwrap_or_default();
    bundle.add_to(&mut plan).map_err(Error::invalid)?;
    embed_linked_originals(&mut plan, source)?;
    let receipt = plan.run().map_err(Error::kernel)?;
    if !receipt.unavailable_links.is_empty() {
        return Err(Error::unavailable(
            "original media unavailable for complete portable project export",
        ));
    }
    bundle.trust_all(profile);
    let mut result = json!({"path":path,"projectId":id});
    if !bundle.entries.is_empty() {
        result["requiredExtensions"] = json!(bundle.entries);
    }
    Ok(result)
}

/// One effect parameter as an agent needs it before setting it: its key, its
/// scale and its default (`amount 0–100 =45`, `contrast int -100–100 =0`,
/// `channel 0 RGB|1 Red|2 Green =0`). Without the scale an agent guessed
/// 0.35 for a 0–100 vignette and saw nothing change.
pub(crate) fn parameter_summary(p: &Value) -> Value {
    let Some(key) = p["k"].as_str() else {
        return p["k"].clone();
    };
    let number = |v: &Value| match v.as_f64() {
        Some(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", n as i64),
        Some(n) => format!("{n}"),
        None => v.to_string(),
    };
    let mut text = key.to_string();
    if let Some(options) = p["options"].as_array() {
        let listed = options
            .iter()
            .take(8)
            .map(|o| match o["label"].as_str() {
                Some(label) if o["v"].as_str() != Some(label) => {
                    format!("{} {label}", number(&o["v"]))
                }
                _ => number(&o["v"]),
            })
            .collect::<Vec<_>>()
            .join("|");
        let more = if options.len() > 8 { "|…" } else { "" };
        text += &format!(" {listed}{more}");
    } else {
        if p["step"].as_f64() == Some(1.0) {
            text += " int";
        } else if let Some(kind) = p["type"].as_str().filter(|t| *t != "number") {
            text += &format!(" {kind}");
        }
        match (
            p.get("min").filter(|v| v.is_number()),
            p.get("max").filter(|v| v.is_number()),
        ) {
            (Some(a), Some(b)) => text += &format!(" {}–{}", number(a), number(b)),
            (Some(a), None) => text += &format!(" ≥{}", number(a)),
            (None, Some(b)) => text += &format!(" ≤{}", number(b)),
            _ => {}
        }
    }
    match p.get("def") {
        Some(d) if d.is_number() || d.is_boolean() || d.as_str().is_some_and(|s| s.len() <= 24) => {
            text += &format!(
                " ={}",
                if d.is_string() {
                    d.as_str().unwrap().to_owned()
                } else {
                    number(d)
                }
            );
        }
        _ => {}
    }
    if let Some(unit) = p["unit"].as_str().filter(|u| !u.is_empty()) {
        text += &format!(" {unit}");
    }
    Value::String(text)
}
