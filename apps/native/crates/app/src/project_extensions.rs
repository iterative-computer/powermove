//! Consent and installation for the inert packages in a portable project.
//!
//! What a project carries runs with full access unless it is from the Store,
//! so it runs only once the person trusted exactly these files on this Mac,
//! or this Mac put them in the project. The sheet is the only place that
//! asks. No tool can open or answer it.
use gpui::{
    AppContext, AsyncApp, Bounds, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use pm_compat_runner::host::ProjectScope;
use pm_mcp::project_extensions::{Bundle, Entry, Status, available_locally, installed};
use pm_project_history::ProjectHistory;
use pm_shell::welcome::{Button, Frame, Row, Severity};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

const COMPUTER: &str = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
const ORIGIN: &str = ".powermove-project-origin.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    Project,
    Library,
    Without,
}

pub struct Open {
    bundle: Bundle,
    /// Needed here and trusted before: used without asking.
    trusted: Vec<Entry>,
    /// Needed here and new to this Mac: the sheet asks.
    required: Vec<Entry>,
    excluded: std::collections::BTreeSet<String>,
    warnings: Vec<String>,
}

impl Open {
    pub fn prepare(extra: &pm_model::Map, profile: &Path) -> Self {
        let library = installed(&crate::extensions::roots(profile));
        let mut warnings = vec![];
        let mut bundle = Bundle::read(extra).unwrap_or_else(|error| {
            warnings.push(format!(
                "The bundled extension manifest couldn’t be read. {error}"
            ));
            Bundle::default()
        });
        // Older exports could report the app's own 3D layers as a missing extension.
        bundle.entries.retain(|entry| {
            !(entry.id == "powermove"
                && entry.status == Status::Unavailable
                && !entry.items.is_empty()
                && entry
                    .items
                    .iter()
                    .all(|item| item.definition.starts_with("powermove.")))
        });
        let excluded = bundle.exclusions(&library);
        let (mut trusted, mut required) = (vec![], vec![]);
        for entry in &bundle.entries {
            let installed = available_locally(entry, &library);
            match entry.status {
                Status::Invalid => warnings.push(format!(
                    "{} couldn’t be used because its integrity hash or package did not match.",
                    entry.name
                )),
                Status::StoreOnly if !installed => warnings.push(format!(
                    "{} is needed to render. Install it from the Store ({}).",
                    entry.name,
                    entry.store_id.as_deref().unwrap_or(&entry.id)
                )),
                Status::Unavailable | Status::Excluded if !installed => warnings.push(format!(
                    "{} is needed to render and is unavailable.",
                    entry.name
                )),
                _ => {}
            }
            if bundle.needs_install(entry, &library) {
                let valid = bundle
                    .files(&entry.id)
                    .and_then(|files| files.get("manifest.json"))
                    .and_then(|raw| serde_json::from_slice(raw).ok())
                    .and_then(|raw| pm_compat_runner::manifest::parse(&raw).ok())
                    .is_some();
                if valid && bundle.trusted(&entry.id, profile) {
                    trusted.push(entry.clone());
                } else if valid {
                    required.push(entry.clone());
                } else {
                    warnings.push(format!("{} has an invalid extension manifest.", entry.name));
                }
            }
        }
        Self {
            bundle,
            trusted,
            required,
            excluded,
            warnings,
        }
    }

    pub fn frame(&self) -> Option<Frame> {
        let count = self.required.len();
        if count == 0 && self.warnings.is_empty() {
            return None;
        }
        let rows = self
            .required
            .iter()
            .map(|entry| Row {
                symbol: "puzzlepiece.extension",
                severity: Severity::Note,
                text: format!("{} {}", entry.name, entry.version),
                detail: Some(format!(
                    "{} · {}{}",
                    // What the files say is no proof that Powermove made it.
                    if matches!(entry.author.as_str(), "" | "powermove" | "user") {
                        "Unknown author"
                    } else {
                        &entry.author
                    },
                    if entry.source == "store" {
                        "Store"
                    } else {
                        "Local extension"
                    },
                    if entry.unaccepted {
                        " · Has a guest’s changes nobody approved"
                    } else {
                        ""
                    }
                )),
            })
            .chain(self.warnings.iter().map(|warning| Row {
                symbol: "exclamationmark.triangle.fill",
                severity: Severity::Warning,
                text: warning.clone(),
                detail: None,
            }))
            .collect();
        let full_access = self.required.iter().any(|entry| entry.source != "store");
        let (title, line, buttons) = if count > 0 {
            (
                if count == 1 {
                    "This project uses 1 extension to render correctly.".into()
                } else {
                    format!("This project uses {count} extensions to render correctly.")
                },
                if full_access {
                    format!("Extensions in a project can read your files and run programs on this {COMPUTER}. Trust them only if you know who sent it.")
                } else {
                    "You can keep editing if you open without them.".into()
                },
                vec![
                    Button::new("library", "Install to Library").leading(),
                    Button::new("project", "Trust and Open"),
                    Button::new("without", "Open Without"),
                ],
            )
        } else {
            (
                "Some project extensions are unavailable".into(),
                "You can open the project and keep editing.".into(),
                vec![Button::new("without", "Open Without")],
            )
        };
        Some(Frame {
            surface: "project-extensions".into(),
            title,
            sheet_title: true,
            line,
            rows,
            buttons,
            default: Some("without".into()),
            ..Frame::default()
        })
    }

    pub fn install(
        self,
        choice: Choice,
        profile: &Path,
        name: &str,
    ) -> (ProjectScope, Vec<String>) {
        let mut scope = ProjectScope {
            excluded: self.excluded,
            ..Default::default()
        };
        let mut failures = vec![];
        let mut library_changed = false;
        let asked = match choice {
            Choice::Without => vec![],
            _ => self.required,
        };
        let accepted = asked.into_iter().map(|entry| (entry, true));
        for (entry, asked) in self.trusted.into_iter().map(|entry| (entry, false)).chain(accepted) {
            let result = (|| -> std::io::Result<()> {
                let files = self.bundle.files(&entry.id).expect("verified package");
                let in_library = asked
                    && choice == Choice::Library
                    && install_library(profile, name, &entry.id, files)?;
                if in_library {
                    library_changed = true;
                } else {
                    if asked && choice == Choice::Library {
                        failures.push(format!(
                            "Your Library has a different {}. It stays, and this project uses its own.",
                            entry.name
                        ));
                    }
                    let root = if let Some(root) = &scope.root {
                        root.clone()
                    } else {
                        let root = Arc::new(
                            tempfile::Builder::new()
                                .prefix("pm-project-extensions-")
                                .tempdir()?,
                        );
                        scope.root = Some(root.clone());
                        root
                    };
                    let dest = root.path().join(&entry.id);
                    let unpacked = fs::create_dir(&dest)
                        .and_then(|()| unpack(&dest, files))
                        .and_then(|()| origin(&dest, name));
                    if let Err(error) = unpacked {
                        let _ = fs::remove_dir_all(dest);
                        return Err(error);
                    }
                    scope.installed.insert(entry.id.clone());
                }
                scope.excluded.remove(&entry.id);
                if asked {
                    // Not kept: the project works now and asks next time.
                    let _ = self.bundle.trust(&entry.id, profile);
                }
                Ok(())
            })();
            if let Err(error) = result {
                failures.push(format!("{} couldn’t be installed. {error}", entry.name));
            }
        }
        if library_changed {
            pm_compat_runner::host::rescan_all();
        }
        (scope, failures)
    }
}

fn unpack(
    directory: &Path,
    files: &std::collections::BTreeMap<String, Vec<u8>>,
) -> std::io::Result<()> {
    for (path, data) in files {
        let dest = directory.join(path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        // Hash verification validates the portable path spelling. create_new
        // also rejects collisions on case-insensitive filesystems.
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)?
            .write_all(data)?;
    }
    Ok(())
}

/// Whether it is in the Library now. An extension that is there already
/// under this id is another one, and stays as it is.
fn install_library(
    profile: &Path,
    project: &str,
    id: &str,
    files: &std::collections::BTreeMap<String, Vec<u8>>,
) -> std::io::Result<bool> {
    let taken = |root: PathBuf| root.join(id).symlink_metadata().is_ok();
    if crate::extensions::roots(profile).into_iter().any(taken) {
        return Ok(false);
    }
    pm_compat_runner::ext_write::add(profile, id, &|staged| {
        unpack(staged, files)?;
        origin(staged, project)
    })
}

fn origin(directory: &Path, project: &str) -> std::io::Result<()> {
    let marker = serde_json::json!({"project":project}).to_string();
    fs::write(directory.join(ORIGIN), marker)
}

#[cfg(target_os = "macos")]
pub fn sheet(
    frame: Frame,
    tokens: pm_design::Tokens,
    parent: gpui::AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Option<async_channel::Receiver<Choice>> {
    if crate::gpui_system::child_window::would_hold() {
        return None;
    }
    let (tx, rx) = async_channel::bounded(1);
    let options = WindowOptions {
        parent: Some(parent),
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(tokens.metrics.sheet_width_wide), px(360.)),
        ))),
        titlebar: None,
        is_resizable: false,
        is_minimizable: false,
        is_movable: false,
        ..WindowOptions::new().kind(WindowKind::Dialog)
    };
    cx.open_window(options, move |window, cx| {
        let cancel = tx.clone();
        window.on_window_should_close(cx, move |_, _| {
            let _ = cancel.try_send(Choice::Without);
            true
        });
        let handle = window.window_handle();
        let action: pm_shell::welcome_view::OnAction = Rc::new(move |id, cx| {
            let choice = match id {
                "project" => Choice::Project,
                "library" => Choice::Library,
                _ => Choice::Without,
            };
            if tx.try_send(choice).is_ok() {
                // The button dispatch already has this window on GPUI's update stack.
                cx.defer(move |cx| {
                    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
                });
            }
        });
        let view = cx.new(|cx| pm_shell::welcome_view::WelcomeView::new(tokens, frame, action, cx));
        view.update(cx, |view, cx| view.hold_focus(window, cx));
        view
    })
    .ok()?;
    Some(rx)
}
/// The same question, as Powermove asks its others here. Return and Escape
/// open without them.
#[cfg(not(target_os = "macos"))]
pub fn sheet(
    frame: Frame,
    _: pm_design::Tokens,
    parent: gpui::AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Option<async_channel::Receiver<Choice>> {
    use crate::alert::{Alert, Button};
    let mut words = frame.line;
    for row in frame.rows {
        words += "\n\n";
        words += &row.text;
        if let Some(detail) = row.detail {
            words += "\n";
            words += &detail;
        }
    }
    // An alert's first button is the last one of the sheet.
    let buttons = frame.buttons.iter().rev().map(|button| match button.id.as_str() {
        "project" => Button::new(button.label.clone(), Choice::Project),
        "library" => Button::new(button.label.clone(), Choice::Library),
        _ => Button::new(button.label.clone(), Choice::Without).default().cancel(),
    });
    let asked = Alert::new(frame.title, words, buttons.collect()).sheet(&parent.into());
    let (tx, rx) = async_channel::bounded(1);
    cx.spawn(async move |_| {
        let choice = asked.recv().await.ok().flatten();
        let _ = tx.try_send(choice.unwrap_or(Choice::Without));
    })
    .detach();
    Some(rx)
}

/// Captures the provider attribution from this window. Only the disk read
/// runs on a worker, so the list is tied to the same project as the sheet.
#[derive(Clone, Default)]
pub struct Inventory {
    owners: std::collections::BTreeMap<(String, String), String>,
    unavailable: std::collections::BTreeSet<String>,
    project: String,
    profile: PathBuf,
    scope: ProjectScope,
}
impl Inventory {
    pub fn new(controller: &crate::session::Controller, snapshot: &pm_kernel::Snapshot) -> Self {
        let state = controller.kernel.state();
        let (mut owners, mut unavailable) = pm_mcp::project_extensions::catalog(&state);
        if let Some(host) = &controller.extensions.host {
            let published = host.publication();
            for (id, _, _) in &published.unavailable {
                unavailable.insert(id.clone());
            }
            if let Some(value) = &published.contributions {
                for (group, kind) in [
                    ("effects", "effect"),
                    ("transitions", "transition"),
                    ("layers", "layer"),
                ] {
                    for item in value[group].as_array().into_iter().flatten() {
                        if let (Some(id), Some(owner)) =
                            (item["id"].as_str(), item["owner"].as_str())
                        {
                            owners.insert((kind.into(), id.into()), owner.into());
                            unavailable.remove(owner);
                        }
                    }
                }
            }
        }
        if let Some(runtime) = &controller.builtins.runtime {
            for (owner, definition) in runtime.extension_effects() {
                owners.insert(
                    ("effect".into(), definition.id.as_str().into()),
                    owner.clone(),
                );
                unavailable.remove(&owner);
            }
        }
        let scope = controller
            .project_extension_scope
            .as_ref()
            .filter(|(document, _)| *document == snapshot.doc_id)
            .map(|(_, scope)| scope.clone())
            .unwrap_or_else(|| ProjectScope {
                excluded: controller.mcp.extension_exclusions(snapshot.doc_id),
                ..Default::default()
            });
        unavailable.extend(scope.excluded.iter().cloned());
        let project = controller.session.as_ref().map(|session| {
            // Its file's id, as the registry has it (`Host::file_project`).
            (controller.kernel.published(&session.project))
                .and_then(|published| published.file_project.clone())
                .unwrap_or_else(|| session.project.clone())
        });
        let project = project.unwrap_or_default();
        Self {
            owners,
            unavailable,
            project,
            profile: controller.profile.clone(),
            scope,
        }
    }
    /// Where the project's extensions load from now: it may have been given
    /// copies of its own, or a team's, since this was made.
    fn roots(&self) -> Vec<PathBuf> {
        let mut roots = self.scope.roots(&crate::extensions::roots(&self.profile));
        roots.extend(pm_ext_history::registry::project_roots(&self.profile, &self.project));
        roots
    }
    /// The project's `extensions.lock` ([`pm_mcp::extension_lock`]), given
    /// the one of its newest commit. Blocking.
    pub fn lock(
        &self,
        snapshot: &pm_kernel::Snapshot,
        before: &serde_json::Value,
    ) -> pm_ext_history::Result<pm_mcp::extension_lock::ExtensionLock> {
        let held = pm_ext_history::History::new(&self.profile).lock()?;
        self.lock_under(&held, snapshot.root(), before)
    }
    fn lock_under(
        &self,
        held: &pm_ext_history::Lock,
        root: Option<&pm_model::Node>,
        before: &serde_json::Value,
    ) -> pm_ext_history::Result<pm_mcp::extension_lock::ExtensionLock> {
        let items = root.map(pm_mcp::project_extensions::references);
        let used = pm_mcp::extension_lock::Used {
            items: items.unwrap_or_default(),
            installed: &installed(&self.roots()),
            owners: &self.owners,
            builtins: builtin_definitions(),
        };
        pm_mcp::extension_lock::lock_under(held, &self.profile, &self.project, used, before)
    }

    pub fn collect(&self, snapshot: &pm_kernel::Snapshot, include: bool) -> Bundle {
        let Some(root) = snapshot.root() else {
            return Bundle::default();
        };
        let roots = self.roots();
        let mut extensions = installed(&roots);
        for found in pm_compat_runner::discovery::scan(&roots) {
            if let Some(extension) = extensions.get_mut(&found.id) {
                extension.manifest = found.manifest.ok();
            }
        }
        Bundle::collect(
            pm_mcp::project_extensions::references(root),
            &extensions,
            &self.owners,
            builtin_definitions(),
            &self.unavailable,
            include,
        )
    }
}

/// The inventory of each open document, as its window last had it: a save asks
/// from its own thread, and an agent's has no window at hand.
static OPEN: Mutex<BTreeMap<u64, Inventory>> = Mutex::new(BTreeMap::new());

fn open_inventories() -> MutexGuard<'static, BTreeMap<u64, Inventory>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}
impl crate::session::Controller {
    /// Has the saves of the open project know what it loads now.
    pub(crate) fn note_inventory(&self) {
        let published = self.session.as_ref().and_then(|s| self.kernel.published(&s.project));
        if let Some(published) = published {
            let inventory = Inventory::new(self, &published.snapshot);
            open_inventories().insert(published.snapshot.doc_id, inventory);
        }
    }
}
pub(crate) fn forget_inventory(doc_id: u64) {
    open_inventories().remove(&doc_id);
}

/// How long a save waits for whoever changes extensions right now.
const WAIT: Duration = Duration::from_secs(1);

/// The `extensions.lock` of the open document `doc_id`, for the version its
/// save becomes. `None` when nobody can say now: the version then names those
/// the one before did. Blocking.
pub(crate) fn saved(
    profile: &Path,
    project: &str,
    doc_id: u64,
    document: &pm_model::Document,
) -> Option<pm_model::Value> {
    let mut inventory = open_inventories().get(&doc_id)?.clone();
    inventory.project = project.to_owned();
    let lock = (|| -> Result<_, String> {
        let history = ProjectHistory::open(profile, project).map_err(|e| e.to_string())?;
        let head = history.head().map_err(|e| e.to_string())?;
        let before = head.map(|head| history.file(head, "extensions.lock")).transpose();
        let before = before.map_err(|e| e.to_string())?.flatten();
        let before = before.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let extensions = pm_ext_history::History::new(profile);
        let held = extensions.lock_within(WAIT).map_err(|e| e.0)?;
        let held = held.ok_or("extensions are being changed")?;
        let lock = inventory.lock_under(&held, document.root(), &before).map_err(|e| e.0)?;
        let lock = serde_json::to_vec(&lock.json).map_err(|e| e.to_string())?;
        pm_model::json::parse_bytes(&lock).map_err(|e| e.to_string())
    })();
    lock.inspect_err(|why| eprintln!("[project history] its extensions are not known: {why}")).ok()
}

fn builtin_definitions() -> &'static std::collections::BTreeSet<(String, String)> {
    use pm_protocol::definitions::DefinitionKind;
    static SET: std::sync::LazyLock<std::collections::BTreeSet<(String, String)>> =
        std::sync::LazyLock::new(|| {
            pm_render::effects::versions::builtin_snapshot()
                .definitions
                .into_iter()
                .map(|item| {
                    let kind = match item.kind {
                        DefinitionKind::Effect => "effect",
                        DefinitionKind::Transition => "transition",
                        DefinitionKind::Layer => "layer",
                    };
                    (kind.into(), item.id.as_str().into())
                })
                .chain(
                    pm_protocol::definitions::BUILTIN_3D_IDS
                        .into_iter()
                        .map(|id| ("layer".into(), id.into())),
                )
                .collect()
        });
    &SET
}

#[cfg(test)]
mod tests;
