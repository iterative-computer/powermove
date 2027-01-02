//! The app side of agent extension authoring (`pm_mcp::extensions`): where
//! extensions live, the shipped built-in sources, and the isolated check that
//! compiles and activates staged code before it is promoted. Runs on MCP
//! workers, never on the main thread.
use pm_builtins::{BUILTIN_PANELS, Builtins, is_protected_surface};
use pm_compat_runner::{CompatRunner, ext_write, host::confined_definitions, manifest};
use pm_ext_history::origin::{Origin, Runs};
use pm_mcp::{effect::compile_program, extensions::ExtensionHost};
use pm_protocol::definitions::{DefinitionKind, DefinitionSnapshot};
use pm_runtime_v8::{Evaluation, Ticket};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// What an agent reads before writing an extension (`api/` in its workspace).
const PACK: &[(&str, &str)] = &[
    (
        "EXTENSIONS.md",
        include_str!("../../../js/v4/api-pack/EXTENSIONS.md"),
    ),
    ("PANEL-API.md", pm_mcp::script::PANEL_API),
    ("HANDOFF.md", HANDOFF_GUIDE),
    (
        "v4/builtin.ts",
        include_str!("../../../js/v4/src/builtin.ts"),
    ),
    (
        "v4/effect-definition.ts",
        include_str!("../../../js/v4/src/effect-definition.ts"),
    ),
    (
        "v3/samples/corner-pin-snap/manifest.json",
        include_str!("../../../js/compat/api-pack/samples/corner-pin-snap/manifest.json"),
    ),
    (
        "v3/samples/corner-pin-snap/index.ts",
        include_str!("../../../js/compat/api-pack/samples/corner-pin-snap/index.ts"),
    ),
    (
        "v3/samples/corner-pin-snap/README.md",
        include_str!("../../../js/compat/api-pack/samples/corner-pin-snap/README.md"),
    ),
    ("v4/ui.ts", include_str!("../../../js/v4/src/ui.ts")),
    ("v4/hooks.ts", include_str!("../../../js/v4/src/hooks.ts")),
    ("v4/live.tsx", include_str!("../../../js/v4/src/live.tsx")),
    (
        "v4/protocol.ts",
        include_str!("../../../js/v4/src/protocol.ts"),
    ),
    (
        "v4/host-api.ts",
        include_str!("../../../js/v4/src/host-api.ts"),
    ),
    (
        "v4/schemas.ts",
        include_str!("../../../js/v4/src/schemas.ts"),
    ),
    (
        "samples/hello-panel/manifest.json",
        include_str!("../../../js/v4/api-pack/samples/hello-panel/manifest.json"),
    ),
    (
        "samples/hello-panel/index.tsx",
        include_str!("../../../js/v4/api-pack/samples/hello-panel/index.tsx"),
    ),
    // The shipped app's pack for apiVersion 1-3: those extensions
    // load here too, and it is the API for commands, keys, menus and effects.
    (
        "v3/EXTENSIONS.md",
        include_str!("../../../js/compat/api-pack/EXTENSIONS.md"),
    ),
    ("v3/HANDOFF.md", HANDOFF_GUIDE),
    (
        "v3/api.ts",
        include_str!("../../../js/compat/api-pack/api.ts"),
    ),
    (
        "v3/extensions.ts",
        include_str!("../../../../../packages/registry/src/manifest.ts"),
    ),
    (
        "v3/project.ts",
        include_str!("../../../js/compat/api-pack/project.ts"),
    ),
    (
        "v3/commands.ts",
        include_str!("../../../js/compat/api-pack/commands.ts"),
    ),
    (
        "v3/samples/gradient-tint/manifest.json",
        include_str!("../../../js/compat/api-pack/samples/gradient-tint/manifest.json"),
    ),
    (
        "v3/samples/gradient-tint/index.ts",
        include_str!("../../../js/compat/api-pack/samples/gradient-tint/index.ts"),
    ),
    (
        "v3/samples/gradient-tint/README.md",
        include_str!("../../../js/compat/api-pack/samples/gradient-tint/README.md"),
    ),
    (
        "v3/samples/kit-panel.svelte",
        include_str!("../../../js/compat/api-pack/samples/kit-panel.svelte"),
    ),
    (
        "v3/samples/media-browser/manifest.json",
        include_str!("../../../js/compat/api-pack/samples/media-browser/manifest.json"),
    ),
    (
        "v3/samples/media-browser/index.ts",
        include_str!("../../../js/compat/api-pack/samples/media-browser/index.ts"),
    ),
    (
        "v3/samples/media-browser/MediaBrowserPanel.svelte",
        include_str!("../../../js/compat/api-pack/samples/media-browser/MediaBrowserPanel.svelte"),
    ),
    (
        "v3/samples/media-browser/README.md",
        include_str!("../../../js/compat/api-pack/samples/media-browser/README.md"),
    ),
];
const HANDOFF_GUIDE: &str = include_str!("../../../js/compat/api-pack/HANDOFF.md");
const ACTIVATION: Duration = Duration::from_secs(10);
/// How long a start in the sandbox may take, its helper's included.
const CONFINED: Duration = Duration::from_secs(20);

pub struct AppExtensions {
    profile: PathBuf,
    roots: Vec<PathBuf>,
}
impl AppExtensions {
    pub fn new(profile: PathBuf) -> Self {
        Self {
            roots: crate::extensions::roots(&profile),
            profile,
        }
    }
}
impl ExtensionHost for AppExtensions {
    fn roots(&self) -> Vec<PathBuf> {
        self.roots.clone()
    }
    fn project_roots(&self, project: &str) -> Vec<PathBuf> {
        pm_ext_history::registry::project_roots(&self.profile, project)
    }
    fn confined(&self, project: &str, id: &str) -> bool {
        pm_ext_history::registry::confined(&self.profile, project, id)
    }
    fn history(&self) -> PathBuf {
        self.profile.join("agent-change-history")
    }
    fn versions(&self) -> pm_ext_history::History {
        pm_ext_history::History::new(&self.profile)
    }
    fn hold(&self) -> pm_mcp::Result<pm_ext_history::Lock> {
        ext_write::hold(&self.versions()).map_err(|error| pm_mcp::Error::invalid(error.0))
    }
    fn replace(
        &self,
        held: &pm_ext_history::Lock,
        change: pm_mcp::extensions::Change<'_>,
    ) -> pm_mcp::Result<()> {
        let root = self.roots.last().expect("a writable extension folder");
        ext_write::publish(&self.versions(), held, root, change)
    }
    fn builtins(&self) -> Option<PathBuf> {
        pm_builtins::builtin_sources(&self.profile.join("builtin-extensions")).ok()
    }
    fn can_fork_builtin(&self, id: &str) -> bool {
        !is_protected_surface(id)
    }
    fn manifest(&self, raw: &Value) -> Result<Value, String> {
        parse_manifest(raw)
    }
    fn check(&self, draft: &Origin, manifest: &Value) -> Result<(), String> {
        check(draft, manifest)
    }
    fn reload(&self, _: &[String]) {
        pm_compat_runner::host::rescan_all();
    }
    fn health(&self) -> pm_mcp::Result<Vec<Value>> {
        pm_compat_runner::host::extension_health(&self.roots, ACTIVATION)
            .map_err(|error| pm_mcp::Error::invalid(error.to_string()))
    }
    fn api_pack(&self) -> Vec<(String, String)> {
        PACK.iter()
            .map(|(n, t)| {
                let text = if n.ends_with(".md") { pm_environment::words::local(t) } else { (*t).into() };
                ((*n).into(), text.into_owned())
            })
            .chain([("builtin-effects.json".into(), builtin_effects())])
            .collect()
    }
}

/// The effects as the renderer has them: main's, with the revisions and the
/// effects added here.
fn builtin_effects() -> String {
    let effects = &pm_fx_defs::catalog::main_effects().effects;
    serde_json::to_string_pretty(&serde_json::json!({ "effects": effects })).expect("effect definitions")
}

fn settle(ticket: Ticket<Evaluation>) -> Result<(), String> {
    crate::ticket::answer(ticket, Instant::now() + ACTIVATION)
        .ok_or_else(|| format!("activation did not finish within {}s", ACTIVATION.as_secs()))?
        .map(drop)
        .map_err(|e| e.to_string())
}
fn validate_replaces(manifest: &Value) -> Result<(), String> {
    if manifest["replaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(is_protected_surface)
    {
        return Err("Settings cannot be replaced by extensions".into());
    }
    Ok(())
}

fn parse_manifest(raw: &Value) -> Result<Value, String> {
    validate_replaces(raw)?;
    manifest::parse(raw)
}

/// The built-in a fork draws in place of, if any.
pub fn replaced_panel(manifest: &Value) -> Option<&'static str> {
    validate_replaces(manifest).ok()?;
    let replaces = manifest["replaces"].as_array()?;
    BUILTIN_PANELS
        .iter()
        .map(|p| p.id.as_str())
        .find(|panel| replaces.iter().any(|r| r == panel))
}
/// `check` for an extension that came from elsewhere (the original app): its
/// raw manifest is parsed first, and a v1–3 extension's `dependsOn` are
/// installed into the same throwaway runtime before it, from the first of
/// `roots` that has them, as the library loads them. Built-ins the app ships
/// (`viewer`, `effects-basic`) are left to the loader. Without this, a guide
/// that needs another extension reads `requires …` though both are present.
pub fn check_with_dependencies(dir: &Path, raw: &Value, roots: &[PathBuf]) -> Result<(), String> {
    let manifest = parse_manifest(raw)?;
    let api = manifest["apiVersion"].as_u64().unwrap_or(1);
    let depends = |m: &Value| -> Vec<String> {
        m["dependsOn"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d.as_str().map(str::to_owned))
            .collect()
    };
    if api >= 4 || depends(&manifest).is_empty() {
        return check_activation(&Origin::of(dir), &manifest);
    }
    let runner = CompatRunner::new(&pm_compat_runner::initial()).map_err(|e| e.to_string())?;
    let compile = |dir: &Path, m: &Value| {
        runner
            .compile(
                &Origin::of(dir),
                m["entry"].as_str().unwrap_or("index.ts"),
                m["apiVersion"].as_u64().unwrap_or(1),
            )
            .map_err(|e| match e {
                pm_runtime_v8::Error::Host(message) => message,
                other => other.to_string(),
            })
    };
    // Depth first, each once: dependencies install before what needs them.
    let mut order: Vec<(PathBuf, Value)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut stack: Vec<(String, bool)> = depends(&manifest)
        .into_iter()
        .rev()
        .map(|d| (d, false))
        .collect();
    while let Some((id, expanded)) = stack.pop() {
        let Some(found) = roots
            .iter()
            .map(|root| root.join(&id))
            .find(|d| d.join("manifest.json").is_file())
        else {
            continue;
        };
        let raw: Value = std::fs::read(found.join("manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| format!("its dependency {id} has an unreadable manifest"))?;
        let parsed = manifest::parse(&raw).map_err(|e| format!("its dependency {id}: {e}"))?;
        if expanded {
            order.push((found, parsed));
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        stack.push((id, true));
        stack.extend(depends(&parsed).into_iter().rev().map(|d| (d, false)));
    }
    for (found, parsed) in &order {
        let id = parsed["id"].as_str().unwrap_or_default().to_owned();
        let graph = compile(found, parsed).map_err(|e| format!("its dependency {id}: {e}"))?;
        // A Store release runs in a sandbox of its own, and gives nothing in
        // one it isn't in.
        if graph.runs() != Runs::Freely {
            continue;
        }
        let installed = runner
            .install(parsed, &graph)
            .map_err(|e| format!("its dependency {id}: {e}"))?;
        if installed["ok"].as_bool() != Some(true) {
            return Err(format!(
                "its dependency {id} couldn’t load: {}",
                installed["error"]["message"]
                    .as_str()
                    .unwrap_or("activation failed")
            ));
        }
    }
    let graph = compile(dir, &manifest)?;
    if graph.runs() != Runs::Freely {
        return check_activation(&Origin::of(dir), &manifest);
    }
    let installed = runner
        .install(&manifest, &graph)
        .map_err(|e| e.to_string())?;
    require_install_success(&installed)
}

fn check_effect(snapshot: DefinitionSnapshot) -> Result<(), String> {
    let shader = snapshot
        .glsl
        .ok_or_else(|| format!("effect {} has no shader", snapshot.id.as_str()))?;
    compile_program(
        snapshot.id.as_str(),
        snapshot.flags.passes,
        &shader.source,
        shader.body_line_offset,
    )
}

fn require_install_success(installed: &Value) -> Result<(), String> {
    match installed["ok"].as_bool() {
        Some(true) => Ok(()),
        _ => Err(installed["error"]["message"]
            .as_str()
            .unwrap_or("activation failed")
            .to_owned()),
    }
}

/// Read the real renderer snapshots for this extension, including registrations
/// that would become visible if a later provider were disposed.
fn compat_effects(runner: &CompatRunner, owner: &Value) -> Result<Vec<DefinitionSnapshot>, String> {
    let snapshots = runner
        .json(&format!(
            r#"
        PowermoveCompat.definitionSnapshots({{
            effects: {{ entries: () => __compat.realm.kernel.effects.ownerEntries({}) }},
            transitions: {{ entries: () => [] }},
            layerTypes: {{ entries: () => [] }},
        }}, (id, error) => {{ throw new Error(id + ": " + error.message); }})
    "#,
            owner
        ))
        .map_err(|e| e.to_string())?;
    serde_json::from_value(snapshots).map_err(|e| e.to_string())
}
/// Compile with the app's compiler, then activate in throwaway runtimes on a
/// synthetic project: v1–3 in a trusted realm, v4 in its own panel isolate,
/// and what may not run freely in the sandbox it runs in.
pub fn check(draft: &Origin, manifest: &Value) -> Result<(), String> {
    for snapshot in effect_definitions(draft, manifest)? {
        check_effect(snapshot)?;
    }
    Ok(())
}

pub(crate) fn effect_definitions(
    draft: &Origin,
    manifest: &Value,
) -> Result<Vec<DefinitionSnapshot>, String> {
    activate(draft, manifest, true)
}

fn check_activation(draft: &Origin, manifest: &Value) -> Result<(), String> {
    activate(draft, manifest, false).map(drop)
}

fn activate(
    draft: &Origin,
    manifest: &Value,
    collect_effects: bool,
) -> Result<Vec<DefinitionSnapshot>, String> {
    validate_replaces(manifest)?;
    let api = manifest["apiVersion"].as_u64().unwrap_or(1);
    let entry = manifest["entry"].as_str().unwrap_or("index.ts");
    let runner = CompatRunner::new(&pm_compat_runner::initial()).map_err(|e| e.to_string())?;
    let graph = runner.compile(draft, entry, api).map_err(|e| match e {
        pm_runtime_v8::Error::Host(message) => message,
        other => other.to_string(),
    })?;
    if graph.runs() != Runs::Freely {
        drop(runner);
        let asks = manifest["permissions"].as_array().into_iter().flatten();
        if asks.into_iter().any(|p| p == "full-access") {
            // It runs once a person allows it, which is nobody's here to do.
            return Ok(Vec::new());
        }
        let id = manifest["id"].as_str().unwrap_or_default();
        let mut found = started_confined(id, draft.files(), graph.runs())?;
        found.retain(|definition| definition.kind == DefinitionKind::Effect);
        return Ok(found);
    }
    if api < 4 {
        let installed = runner
            .install(manifest, &graph)
            .map_err(|e| e.to_string())?;
        require_install_success(&installed)?;
        return if collect_effects {
            compat_effects(&runner, &manifest["id"])
        } else {
            Ok(Vec::new())
        };
    }
    drop(runner);
    let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
    let result = (|| {
        let document = pm_model::json::parse(&pm_compat_runner::initial()["document"].to_string())
            .map_err(|_| "synthetic project".to_owned())?;
        actor
            .handle()
            .open("extension-check", pm_kernel::OpenSource::Untitled(document))
            .wait()
            .ok_or("kernel stopped")?
            .map_err(|e| e.to_string())?;
        let panels =
            Builtins::new(actor.handle(), "extension-check", || {}).map_err(|e| e.to_string())?;
        let id = manifest["id"].as_str().unwrap_or_default();
        let ticket = match replaced_panel(manifest) {
            Some(panel) => panels.replace(panel, id, &graph.to_json()),
            None => panels.mount_extension(id, &graph.to_json(), None),
        };
        let settled = ticket.map_err(|e| e.to_string()).and_then(settle);
        let errors = panels.take_errors();
        let state = actor.handle().state();
        panels.close();
        settled?;
        if let Some(error) = errors.first() {
            return Err(error.clone());
        }
        if !collect_effects {
            return Ok(Vec::new());
        }
        registered(&state)
    })();
    actor.shutdown();
    result
}
/// What the extension in `folder` registers when it runs as `runs` in the
/// sandbox, apart from anything that is open.
pub(crate) fn started_confined(id: &str, folder: &Path, runs: Runs) -> Result<Vec<DefinitionSnapshot>, String> {
    confined_definitions(id, folder, runs, CONFINED, &|kernel, host, record| {
        crate::publish::mount_trial(kernel, host, record, CONFINED)
    })
}
/// What v4 surfaces registered for the renderer.
pub(crate) fn registered(
    state: &pm_kernel::state::StateSnapshot,
) -> Result<Vec<DefinitionSnapshot>, String> {
    let mut snapshots = Vec::new();
    for registry in ["effects", "transitions", "layers"] {
        for entry in state.registries.get(registry).into_iter().flatten() {
            if let Some(snapshot) = entry.definition.get("nativeSnapshot") {
                let parsed: DefinitionSnapshot =
                    serde_json::from_str(&pm_model::json::to_canonical_string(snapshot))
                        .map_err(|e| e.to_string())?;
                snapshots.push(parsed);
            }
        }
    }
    Ok(snapshots)
}

#[cfg(test)]
#[path = "extension_authoring_tests.rs"]
mod tests;

#[cfg(test)]
#[test]
fn settings_cannot_be_declared_as_a_replacement() {
    let mut raw = serde_json::json!({
        "id": "custom-fork",
        "name": "Custom Fork",
        "version": "1.0.0",
        "apiVersion": 4,
        "entry": "index.ts",
        "replaces": ["viewer"],
    });
    assert_eq!(replaced_panel(&parse_manifest(&raw).unwrap()), Some("viewer"));
    raw["replaces"] = serde_json::json!(["viewer", "SeTtInGs"]);
    assert_eq!(
        parse_manifest(&raw).unwrap_err(),
        "Settings cannot be replaced by extensions"
    );
    assert_eq!(replaced_panel(&raw), None);
}
