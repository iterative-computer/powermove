//! Store extensions in the app: each runs in its own confined helper, never in
//! the trusted realm. Installs the shipped app made carry no signed envelope, so
//! they enter through a recorded adoption of the bytes already on this Mac.
use crate::{
    KernelStoreAdapter, KernelStoreDispatch, StoreAuthority, StoreCompatRunner, StoreRuntimeHost,
    compile::ModuleGraph,
    discovery::Discovered,
    store_method_policy,
    store_runtime::{StoreViews, sandboxed_method_policy},
};
use pm_compat_host::{AdmittedDomBatch, RemoteDomPanel};
use pm_kernel::tx::Writer;
use pm_remote_dom::{TrySink, protocol::Session};
use pm_runtime_v8::{Error, Result};
use pm_store_host::{
    adapter::StoreSession,
    artifact::{PublisherIdentity, ReleaseStatement, SignedRelease},
    identity::{DataStoreIdentity, ExtensionId},
    install::{DataStoreStatus, ExtensionState, InstalledRelease, StoreKernel},
    permission::{Decision, Manifest, MethodPolicy, Permission, PermissionDecision},
    v4::{self, Requirement},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

pub const STORE_MARKER: &str = ".powermove-store.json";
pub(crate) const LEGACY_PUBLISHER: &str = "powermove-store-v1";
/// The one panel of a Store extension's dedicated WebKit document.
pub const VIEW_PANEL: u64 = 1;
pub const VIEW_GENERATION: u32 = 1;

pub fn marker(directory: &Path) -> Option<Value> {
    let path = directory.join(STORE_MARKER);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(json!({})),
    )
}

/// The shipped app installed this release before native signing existed. Record
/// exactly that: a legacy provenance whose declared permissions it already held.
fn adopt(
    kernel: &dyn StoreAuthority,
    namespace: &str,
    found: &Discovered,
    graph: &ModuleGraph,
    marker: &Value,
) -> Result<()> {
    adopt_folder(kernel, namespace, found, &graph.hash, marker)
}
/// [`adopt`] for a folder whose code isn't built yet (`bundle` empty: the
/// next start records it). Also gives a marker folder whose kernel entry
/// has no Store record (its host record came first) the record it lacks.
pub(crate) fn adopt_folder(
    kernel: &dyn StoreAuthority,
    namespace: &str,
    found: &Discovered,
    bundle: &str,
    marker: &Value,
) -> Result<()> {
    let id = ExtensionId::new(found.id.clone()).map_err(|_| Error::Invalid("Store id"))?;
    let mut store = KernelStoreAdapter::claiming(kernel);
    let current = store.load(&id).map_err(|e| Error::Host(format!("{e:?}")))?;
    let raw = found
        .manifest
        .as_ref()
        .map_err(|_| Error::Invalid("Store manifest"))?;
    let manifest: Manifest =
        serde_json::from_value(raw.clone()).map_err(|_| Error::Invalid("Store manifest"))?;
    // Only a legacy adoption follows the disk: the shipped app may have updated
    // these bytes. A signed native install keeps exactly what it verified.
    if let Some(active) = current.as_ref().and_then(|state| state.active.as_ref()) {
        if active.publisher != LEGACY_PUBLISHER {
            // The code that runs is the release admitted with these grants.
            if marker["releaseId"] != active.release_id.as_str() {
                return Err(Error::Host(
                    "This extension's files aren't the release that was installed, so it wasn't started. Reinstall it from the Store.".into(),
                ));
            }
            if bundle.is_empty() {
                return Ok(());
            }
            let state = current.as_ref().ok_or(Error::Invalid("Store release"))?;
            return bind(&mut store, &id, state, manifest, bundle);
        }
        if active.bundle == bundle && active.manifest == manifest {
            return Ok(());
        }
    }
    let release_id = marker["releaseId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .unwrap_or(bundle)
        .to_owned();
    // What may hold a guest's change is refused everything it asks for, so
    // it runs without and nobody is asked.
    let decision = if kernel.sandboxed() {
        Decision::Deny
    } else {
        Decision::Allow
    };
    let undecided = decision == Decision::Allow
        && crate::discovery::project_origin(&found.directory).is_some();
    let permissions: BTreeMap<_, _> = manifest
        .permissions
        .iter()
        .filter(|p| **p != Permission::FullAccess && !undecided)
        .map(|permission| {
            (
                *permission,
                PermissionDecision {
                    publisher: LEGACY_PUBLISHER.into(),
                    decision,
                    release: None,
                },
            )
        })
        .collect();
    let release = InstalledRelease {
        publisher: LEGACY_PUBLISHER.into(),
        publisher_identity: PublisherIdentity::default(),
        release_id: release_id.clone(),
        bundle: bundle.to_owned(),
        running: None,
        proof: SignedRelease {
            statement: ReleaseStatement {
                format: 0,
                key_id: String::new(),
                publisher: LEGACY_PUBLISHER.into(),
                extension: id.clone(),
                release_id,
                archive_sha256: bundle.to_owned(),
                files: BTreeMap::new(),
            },
            signature: vec![],
        },
        manifest,
    };
    // Decisions already made stand; only what is new takes the legacy grant.
    let mut permissions = permissions;
    if let Some(state) = &current {
        permissions.extend(state.permissions.clone());
    }
    let expected = current.as_ref().map(|state| state.revision);
    let previous_archives = current
        .as_ref()
        .map(|state| state.archives.clone())
        .unwrap_or_default();
    let state = ExtensionState {
        revision: expected.unwrap_or(0) + 1,
        data_store: match current {
            Some(state) => state.data_store,
            None => DataStoreIdentity::new(namespace, id.clone())
                .map_err(|_| Error::Invalid("Store data identity"))?,
        },
        data_status: DataStoreStatus::Active,
        active: Some(release),
        archives: previous_archives,
        permissions,
    };
    store
        .compare_exchange(&id, expected, &state)
        .map_err(|e| Error::Host(format!("{e:?}")))
}

/// Records which files run in the place of `state`'s release: none other
/// when the folder's manifest is the release's, else that manifest and the
/// graph built from them ([`pm_store_host::install::Running`]), so what
/// they declare is all they're granted. Access they'd add that the person
/// hasn't allowed stops them; full access other files ask for is asked
/// again (it was allowed for the release).
fn bind(
    store: &mut KernelStoreAdapter,
    id: &ExtensionId,
    state: &ExtensionState,
    manifest: Manifest,
    graph: &str,
) -> Result<()> {
    use pm_store_host::install::Running;
    let active = state.active.as_ref().ok_or(Error::Invalid("Store release"))?;
    let release: Manifest = serde_json::from_value(crate::store_runtime::running_manifest(
        &active.manifest,
        &manifest.name,
    )?)
    .map_err(|_| Error::Invalid("Store release"))?;
    let running = (manifest != release).then(|| Running {
        manifest,
        graph: graph.to_owned(),
    });
    // The same files as recorded, or other code with the same declarations:
    // nothing to ask, and full access stays with what it was allowed for.
    let unchanged = match (&running, &active.running) {
        (None, None) => true,
        (Some(now), Some(was)) => now.manifest == was.manifest,
        _ => false,
    };
    if unchanged {
        return Ok(());
    }
    let mut next = state.clone();
    let bound = next.active.as_mut().ok_or(Error::Invalid("Store release"))?;
    bound.running = running;
    let generation = bound.generation();
    let added: Vec<&str> = pm_store_host::permission::asks(
        Some(state),
        &bound.publisher,
        &generation,
        bound.effective(),
    )
    .into_iter()
    .filter(|p| *p != Permission::FullAccess)
    .map(crate::store_install::access)
    .collect();
    if !added.is_empty() {
        return Err(Error::Host(format!(
            "This version of the extension asks to {}, which you haven't allowed, so it wasn't started. Restore another version in History, or reinstall it from the Store.",
            added.join(" and ")
        )));
    }
    next.revision += 1;
    store
        .compare_exchange(id, Some(state.revision), &next)
        .map_err(|e| Error::Host(format!("{e:?}")))
}

/// A v4 Store extension's grants. Its JavaScript runs in a confined helper
/// (`pm_builtins::Builtins::confine_store`), and each call it makes reaches the
/// app only through [`StoreGate::admit`].
pub struct StoreGate {
    authority: Arc<dyn StoreAuthority>,
    session: StoreSession,
    policy: MethodPolicy,
}
impl StoreGate {
    pub fn new(
        authority: Arc<dyn StoreAuthority>,
        namespace: &str,
        found: &Discovered,
        graph: &ModuleGraph,
    ) -> Result<Self> {
        adopt(
            &*authority,
            namespace,
            found,
            graph,
            found.store.as_ref().unwrap_or(&Value::Null),
        )?;
        let id = ExtensionId::new(found.id.clone()).map_err(|_| Error::Invalid("Store id"))?;
        let session = StoreSession::admit(&KernelStoreAdapter::new(&*authority), &id)
            .map_err(|e| Error::Host(format!("{e:?}")))?;
        let policy = v4::method_policy().map_err(|e| Error::Host(format!("{e:?}")))?;
        Ok(Self {
            authority,
            session,
            policy,
        })
    }
    /// Whether the extension may make the engine call `op` now
    /// (`platform.enqueue/ext.net.fetch`, as `pm_builtins` names it): it is
    /// still installed, on and the install it was admitted as, the op is on
    /// the confined allowlist, and it holds the grant the op needs. Ops that
    /// need full access are refused: those run only in extensions the person
    /// trusts, outside confinement.
    pub fn admit(&self, op: &str) -> Result<()> {
        let id = self.session.data_store.extension.as_str();
        let refused = |needs| refusal(&*self.authority, id, needs);
        if !self
            .authority
            .state()
            .extensions
            .get(id)
            .is_some_and(|entry| entry.installed && entry.enabled)
        {
            return Err(refused(Refused::Off));
        }
        // Files a guest may have changed read nothing of this Mac's: its
        // settings, or the project with where its files are.
        if self.authority.sandboxed()
            && ["host.publications", "host.enqueue/"].iter().any(|own| op.starts_with(own))
        {
            return Err(refused(Refused::FullAccess));
        }
        let requirement = match v4::requirement(op) {
            Some(Requirement::Permission(permission)) => Refused::Needs(permission),
            Some(Requirement::None) => Refused::Changed,
            Some(Requirement::FullAccess) | None => return Err(refused(Refused::FullAccess)),
        };
        self.session
            .authorize(&KernelStoreAdapter::new(&*self.authority), &self.policy, op)
            .map_err(|_| refused(requirement))
    }
}

/// Why a Store extension's call didn't run.
#[derive(Clone, Copy)]
pub(crate) enum Refused {
    /// Only an extension run with full access may make it.
    FullAccess,
    /// It needs a permission the person hasn't allowed.
    Needs(Permission),
    Off,
    /// It was updated or removed since it started.
    Changed,
    /// `assets.import` of a file the person didn't pick for it.
    Unpicked,
}
/// The reason an extension's refused call gives it, in one sentence it can
/// show as it is: its own name, never an engine operation or an error chain.
pub(crate) fn refusal(kernel: &dyn StoreAuthority, id: &str, why: Refused) -> Error {
    let name = ExtensionId::new(id.to_owned())
        .ok()
        .and_then(|id| KernelStoreAdapter::new(kernel).load(&id).ok().flatten())
        .and_then(|state| state.active)
        .map(|active| active.effective().name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "This extension".to_owned());
    Error::Host(match why {
        Refused::FullAccess => format!("{name} needs full access to do this."),
        Refused::Needs(permission) => format!(
            "{name} needs permission to {} to do this.",
            crate::store_install::access(permission)
        ),
        Refused::Off => format!("{name} is turned off."),
        Refused::Changed => format!("{name} was updated or removed, so this didn’t run."),
        Refused::Unpicked => format!("{name} can import only a file you picked for it."),
    })
}

pub struct StoreExtension {
    pub id: String,
    pub session: StoreSession,
    host: Arc<StoreRuntimeHost>,
    runner: StoreCompatRunner,
    router: RemoteDomPanel,
    /// When the person last clicked or pressed a key in one of its panels.
    acted: Option<Instant>,
}
impl StoreExtension {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        kernel: Arc<dyn StoreAuthority>,
        project: &str,
        namespace: &str,
        found: &Discovered,
        graph: &ModuleGraph,
        owner: Writer,
        views: Arc<dyn StoreViews>,
        vars: Value,
    ) -> Result<Self> {
        let marker = found.store.as_ref().unwrap_or(&Value::Null);
        adopt(&*kernel, namespace, found, graph, marker)?;
        let id = ExtensionId::new(found.id.clone()).map_err(|_| Error::Invalid("Store id"))?;
        let session = StoreSession::admit(&KernelStoreAdapter::new(&*kernel), &id)
            .map_err(|e| Error::Host(format!("{e:?}")))?;
        // It runs with the manifest admitted for the files that run.
        let admitted = KernelStoreAdapter::new(&*kernel)
            .load(&id)
            .map_err(|e| Error::Host(format!("{e:?}")))?
            .and_then(|state| state.active)
            .ok_or(Error::Invalid("Store release"))?;
        let name = found
            .manifest
            .as_ref()
            .ok()
            .and_then(|manifest| manifest["name"].as_str())
            .unwrap_or_default();
        let manifest = &crate::store_runtime::running_manifest(admitted.effective(), name)?;
        let mut dispatch = KernelStoreDispatch::new(owner, session.clone())?.for_project(project);
        if kernel.sandboxed() && marker["local"] == true {
            dispatch = dispatch.with_ids_as_written();
        }
        let dispatch = Arc::new(dispatch);
        let policy = if kernel.sandboxed() {
            sandboxed_method_policy()
        } else {
            store_method_policy()
        };
        let host = Arc::new(
            StoreRuntimeHost::new(
                kernel,
                project.to_owned(),
                session.clone(),
                policy.map_err(|e| Error::Host(format!("{e:?}")))?,
                dispatch,
            )
            .with_views(views),
        );
        let router = RemoteDomPanel::new(
            VIEW_PANEL,
            Session {
                panel: "store".into(),
                generation: VIEW_GENERATION,
            },
        )
        .map_err(|e| Error::Host(format!("{e:?}")))?;
        let init = json!({"id":found.id,"apiVersion":manifest["apiVersion"],"manifest":manifest,
            "vars":vars,"theme":{"scheme":"light","tokens":{}},"bundleUrl":found.id,
            "state":{"time":0,"playing":false,"revision":0,"generation":1,
                "selection":{"layers":[],"keys":[],"chan":null}}});
        let helper = pm_runtime_v8::store_helper_executable();
        // A build without the bundled helper (a bare `cargo build`) would
        // otherwise surface only "No such file or directory".
        if !helper.is_file() {
            return Err(Error::Host(format!(
                "Store extension helper not found at {} (set PM_STORE_HELPER_BIN or build pm-store-helper)",
                helper.display()
            )));
        }
        let runner = StoreCompatRunner::new(&helper, host.clone(), crate::STORE_BUNDLE, &init)?;
        let reply = runner.json(&format!(
            "__storeCheck.activateGraph({})",
            json!(graph.to_json().to_string())
        ))?;
        if reply["ok"] != true {
            let error = reply["error"]["message"]
                .as_str()
                .unwrap_or("Activation failed");
            return Err(Error::JavaScript(error.to_owned()));
        }
        Ok(Self {
            id: found.id.clone(),
            session,
            host,
            runner,
            router,
            acted: None,
        })
    }
    /// The person clicked or pressed a key in one of its panels within the
    /// last 5 s, as WebKit saw it (`isTrusted`): what `ui.copy` needs, as the
    /// shipped app's transient user activation was. Nothing the extension
    /// sends can set it.
    pub(crate) fn note_action(&mut self) {
        self.acted = Some(Instant::now());
    }
    pub fn acted(&self) -> bool {
        self.acted
            .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }
    /// Whether its grants still allow brokered call `request` (`store.rpc`'s
    /// input) now that the window runs it.
    pub fn admits(&self, request: &Value) -> Result<()> {
        self.host.admits(request)
    }
    /// Engine snapshots of what this extension registered; `origin: store`.
    pub fn definitions(&self, registered: &Value) -> Vec<Value> {
        self.runner
            .json(&format!("StoreCompat.definitions({registered})"))
            .ok()
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default()
    }
    /// The project moved: reads refresh and listeners run inside the helper.
    pub fn tick(&self, revision: u64) {
        let _ = self.runner.eval(&format!(
            "void __storeCheck.control.tick({},[[\"project:changed\",{{kind:\"values\"}}]])",
            json!({"revision":revision,"generation":revision})
        ));
    }
    /// Panels are registered under the extension's namespace; its code knows the
    /// id it wrote.
    pub fn open_panel(&self, panel: &str) {
        let short = panel
            .strip_prefix(&format!("{}.", self.id))
            .unwrap_or(panel);
        let _ = self.runner.eval(&format!(
            "void __storeCheck.openPanel({},{})",
            json!(panel),
            json!(short)
        ));
    }
    pub fn close_panel(&self, panel: &str) {
        let _ = self
            .runner
            .eval(&format!("void __storeCheck.closePanel({})", json!(panel)));
    }
    /// `None` is a tab behind another: it stays open and neither paints nor hits.
    pub fn place_panel(&self, panel: &str, rect: Option<[f32; 4]>) {
        let _ = self.runner.eval(&format!(
            "void __storeCheck.placePanel({},{})",
            json!(panel),
            json!(rect)
        ));
    }
    pub fn enqueue(
        &mut self,
        batch: Value,
        sink: &mut impl TrySink<AdmittedDomBatch>,
    ) -> pm_compat_host::Result<()> {
        self.router.enqueue(batch, sink)
    }
    /// Page feedback into this helper's closures, through the same router checks.
    pub fn page(&mut self, message: Value) {
        for message in self.router.received(message).unwrap_or_default() {
            if message["kind"] == "event"
                && message["data"]["isTrusted"] == true
                && ["click", "keydown", "pointerup", "mouseup"]
                    .contains(&message["event"].as_str().unwrap_or_default())
            {
                self.note_action();
            }
            let _ = self.runner.eval(&format!(
                "__storeCheck.dom.receive({message});__storeCheck.dom.flush()"
            ));
        }
    }
    /// The page queue has room again for what the helper's document held back.
    pub fn flush(&self) {
        let _ = self.runner.eval("void __storeCheck.dom.flush()");
    }
    pub fn run(&self, handle: u64, args: &Value) {
        let _ = self
            .runner
            .eval(&format!("__storeCheck.run({handle},{args})"));
    }
    /// The realm answered brokered call `call` (`{ok, value}` or `{ok,
    /// error}`): its promise in the helper settles.
    pub fn settle(&self, call: u64, outcome: &Value) {
        // Files the person picked for it: only these may it import.
        if let Some(files) = outcome["value"]["picked"].as_array() {
            self.host
                .grant_files(files.iter().filter_map(|f| f["token"].as_str()));
        }
        let _ = self
            .runner
            .eval(&format!("__storeCheck.settle({call},{outcome})"));
    }
}
impl Drop for StoreExtension {
    fn drop(&mut self) {
        let _ = self.runner.dispose();
    }
}
