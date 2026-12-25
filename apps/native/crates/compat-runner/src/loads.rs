//! What one project loads and where each extension's state is kept, apart
//! from how it runs. The Library's extensions keep theirs under their bare
//! id, as every version of the app does. One loaded from elsewhere (a team's
//! shelf, the project's own copies, the project's file) may share its id
//! with an unrelated one in the Library, so it has names of its own.
use crate::{
    adapter::STATE,
    discovery::{self, Discovered},
    host::ProjectScope,
};
use pm_ext_history::{
    origin::Origin,
    registry::{Outside, Place, Registry},
};
use pm_kernel::state::{ExtensionEntry, StateOp, StateSnapshot};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// This run of the app: what was stopped in another run is on again.
static RUN: LazyLock<String> = LazyLock::new(|| pm_kernel::new_id("run"));

/// Whose on or off an extension has here.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kept<'a> {
    /// The Library's, the same in every window.
    Library,
    /// The Library's, which this shared project needs: off in the Library,
    /// it still runs here until it is turned off here.
    Needed,
    /// Its own, under this name.
    Apart(&'a str),
    /// None: it is on while the project is open.
    Not,
}

/// Read again with every scan, as a pull changes it while the project is open.
#[derive(Clone, Debug, Default)]
pub(crate) struct Loads {
    /// Empty where nothing below is, so nothing here goes by it.
    project: String,
    /// Extensions from outside the Library, by id.
    outside: BTreeMap<String, Outside>,
    /// The Library's extensions a shared project uses.
    needed: BTreeSet<String>,
    /// Where each one's files came from, taken before any are read.
    origins: BTreeMap<String, Origin>,
    /// Those the project's file brought, true where the Library has another
    /// of that id.
    brought: BTreeMap<String, bool>,
}
impl Loads {
    /// What `project` loads now, later places winning: the Library's, what
    /// its file brought (`scope`), its team's, its own copies.
    pub fn scan(
        library: &[PathBuf],
        project: &str,
        scope: &ProjectScope,
    ) -> (Self, Vec<Discovered>) {
        let has = |id: &str| {
            (library.iter()).any(|root| root.join(id).join("manifest.json").is_file())
        };
        let mut loads = Self {
            brought: scope.installed.iter().map(|id| (id.clone(), has(id))).collect(),
            ..Self::default()
        };
        let mut roots = scope.roots(library);
        // Unreadable: what this project loads from elsewhere isn't known, so
        // it opens with the Library's alone (`Origin` stops those of it that
        // came from others).
        let profile = library.last().and_then(|root| root.parent());
        let known = profile.and_then(|profile| Registry::read(profile).ok());
        let registry = known.clone().unwrap_or_default();
        for found in registry.outside(project) {
            roots.extend(found.folder.parent().map(Path::to_owned));
            loads.outside.insert(found.id.clone(), found);
        }
        loads.needed = registry.needs(project);
        loads.brought.retain(|id, _| !loads.outside.contains_key(id));
        if !(loads.outside.is_empty() && loads.needed.is_empty() && loads.brought.is_empty()) {
            loads.project = project.into();
        }
        let mut found = discovery::scan(&roots);
        let away = registry.away(project);
        found.retain(|f| {
            loads.outside.contains_key(&f.id) || !(scope.excluded.contains(&f.id) || away.contains(&f.id))
        });
        for f in &mut found {
            loads.origins.insert(f.id.clone(), Origin::known(&f.directory, known.as_ref()));
            if loads.sandboxed(&f.id) {
                sandbox(f);
            }
        }
        (loads, found)
    }
    pub fn origin(&self, found: &Discovered) -> Origin {
        self.origins.get(&found.id).cloned().unwrap_or_else(|| Origin::of(&found.directory))
    }
    /// Its files turned out to be a version nobody accepted, put back by
    /// someone here.
    pub fn sandbox(&mut self, found: &mut Discovered) {
        if let Some(outside) = self.outside.get_mut(&found.id) {
            outside.sandboxed = true;
            sandbox(found);
        }
    }
    /// It runs in the Store's sandbox with nothing granted: its files may
    /// hold a guest's change no member has accepted.
    pub fn sandboxed(&self, id: &str) -> bool {
        self.outside.get(id).is_some_and(|o| o.sandboxed)
    }
    /// It isn't the Library's: the app-wide list never holds it.
    pub fn outside(&self, id: &str) -> bool {
        self.outside.contains_key(id) || self.brought.contains_key(id)
    }
    /// It came inside the project's file, or runs as such.
    pub fn brought(&self, id: &str) -> bool {
        self.brought.contains_key(id) || self.sandboxed(id)
    }
    /// What its row says of where it is from.
    pub fn describe(&self, id: &str, record: &mut Value) {
        if let Some(name) = self.storage().get(id) {
            record["storage"] = json!(name);
        }
        if self.needed.contains(id) {
            record["needed"] = json!(true);
        }
        let Some(outside) = self.outside.get(id) else {
            return;
        };
        record["cloudId"] = json!(outside.cloud_id);
        record["sandboxed"] = json!(outside.sandboxed);
        record["place"] = match &outside.place {
            Place::Team { workspace } => json!({"team": workspace}),
            _ => json!("project"),
        };
    }
    /// What the values each saves are kept under, for those where that
    /// isn't the bare id.
    pub fn storage(&self) -> BTreeMap<String, String> {
        let project = (self.project.chars())
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' })
            .collect::<String>();
        let here = |id: &String| (id.clone(), format!("{id}_ext_in_{project}"));
        (self.outside.values())
            .filter(|o| o.sandboxed || o.state != o.id)
            .map(|o| if o.sandboxed { here(&o.id) } else { (o.id.clone(), o.state.clone()) })
            .chain(self.brought.iter().filter(|(_, shares)| **shares).map(|(id, _)| here(id)))
            .collect()
    }
    /// What the values a person entered for its `vars` are kept under;
    /// `None`: it gets none.
    pub fn vars<'a>(&'a self, id: &'a str) -> Option<&'a str> {
        match self.kept(id) {
            Kept::Library | Kept::Needed => Some(id),
            Kept::Apart(name) => Some(name),
            Kept::Not => None,
        }
    }

    fn kept(&self, id: &str) -> Kept<'_> {
        if self.brought(id) {
            return Kept::Not;
        }
        match self.outside.get(id) {
            Some(o) if o.state != o.id => Kept::Apart(&o.state),
            _ if self.needed.contains(id) => Kept::Needed,
            _ => Kept::Library,
        }
    }
    /// The name of a needed extension's own on or off here.
    fn here(&self, id: &str) -> String {
        format!("{id}_{}", self.project)
    }
    /// Whether it is on here.
    pub fn enabled(&self, state: &StateSnapshot, id: &str) -> bool {
        let entry = state.extensions.get(id);
        let stopped = entry.is_some_and(ExtensionEntry::stopped_this_run);
        match self.kept(id) {
            Kept::Not => true,
            Kept::Library => !stopped && entry.is_none_or(|entry| entry.enabled),
            Kept::Needed => !stopped && !apart(state, &self.here(id)).0,
            Kept::Apart(name) => apart(state, name) == (false, false),
        }
    }
    /// The person turned it on or off here; on also ends a stop.
    pub fn switch(&self, state: &StateSnapshot, id: &str, enabled: bool) -> Vec<StateOp> {
        let entry = state.extensions.get(id);
        match self.kept(id) {
            Kept::Not => vec![],
            Kept::Library => entry
                .filter(|entry| entry.enabled != enabled || (enabled && entry.stopped_this_run()))
                .map(|entry| StateOp::Extension(entry.switched(enabled)))
                .into_iter()
                .collect(),
            Kept::Needed => {
                let resumed = entry.filter(|e| enabled && e.stopped_this_run()).map(|entry| {
                    StateOp::Extension(ExtensionEntry {
                        enabled: entry.enabled,
                        ..entry.switched(true)
                    })
                });
                set_apart(state, &self.here(id), !enabled, false)
                    .into_iter()
                    .chain(resumed)
                    .collect()
            }
            Kept::Apart(name) => set_apart(state, name, !enabled, false).into_iter().collect(),
        }
    }
    /// It misbehaved: off in every window until the app is opened again.
    pub fn stop(&self, state: &StateSnapshot, id: &str) -> Option<StateOp> {
        match self.kept(id) {
            Kept::Not => None,
            Kept::Apart(name) => set_apart(state, name, apart(state, name).0, true),
            Kept::Library | Kept::Needed => {
                let entry = state.extensions.get(id).filter(|e| !e.stopped_this_run())?;
                let mut entry = entry.clone();
                if let Some(source) = entry.source.as_object_mut() {
                    let mut record = source
                        .get("hostRecord")
                        .and_then(pm_model::Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    record.insert("stopped", pm_model::Value::Bool(true));
                    source.insert("hostRecord", pm_model::Value::Object(record));
                }
                Some(StateOp::Extension(entry))
            }
        }
    }
}

/// Whatever its files say of where they came from, they run as the Store's
/// do, though a local one's ids stay as written.
fn sandbox(found: &mut Discovered) {
    found.store = Some(json!({"local": found.store.is_none()}));
}
/// `(turned off, stopped in this run)` of the extension kept as `name`.
fn apart(state: &StateSnapshot, name: &str) -> (bool, bool) {
    let entry = state.settings.get(STATE).and_then(|all| all.get(name));
    let field = |key: &str| entry.and_then(|entry| entry.get(key));
    let off = field("off").and_then(pm_model::Value::as_bool) == Some(true);
    let stopped = field("stopped").and_then(pm_model::Value::as_str) == Some(&RUN);
    (off, stopped)
}
fn set_apart(state: &StateSnapshot, name: &str, off: bool, stopped: bool) -> Option<StateOp> {
    if apart(state, name) == (off, stopped) {
        return None;
    }
    let mut all = state
        .settings
        .get(STATE)
        .and_then(pm_model::Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut entry = json!({});
    if off {
        entry["off"] = json!(true);
    }
    if stopped {
        entry["stopped"] = json!(*RUN);
    }
    if off || stopped {
        all.insert(name, pm_model::json::parse(&entry.to_string()).ok()?);
    } else {
        all.remove(name);
    }
    Some(StateOp::Setting {
        key: STATE.into(),
        value: Some(pm_model::Value::Object(all)),
    })
}

/// The same while nothing a scan answers changes.
pub(crate) fn stamp((loads, found): &(Loads, Vec<Discovered>)) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    format!("{loads:?}").hash(&mut hash);
    discovery::stamp_of(found).hash(&mut hash);
    hash.finish()
}

#[cfg(test)]
mod tests;
