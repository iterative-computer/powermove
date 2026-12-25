//! Which versions of extensions the open project loads. It says so itself, in
//! a member that is this Mac's alone ([`LOADS`]): the name of a list kept
//! here. So they change in the same step as the rest of the project, and Undo
//! takes them back with it. The folders they are in follow
//! (`pm_cloud_client::shared`).
use crate::{BranchId, ObjectId, ProjectHistory, Result, pull::id, storage, write_whole};
use pm_ext_history::Lock;
use pm_kernel::Snapshot;
use pm_model::{NodeKind, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The project's member that names the list.
pub const LOADS: &str = "loads";

/// What a project on `branch` says; "": nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Says {
    pub branch: BranchId,
    pub list: String,
}
impl Says {
    pub fn by(branch: BranchId, project: &Value) -> Self {
        let list = project.get(LOADS).and_then(Value::as_str).unwrap_or_default();
        Self { branch, list: list.to_owned() }
    }
    /// Has `project`, on that branch, say `list`.
    pub fn say(&self, project: &mut Value, list: &str) -> Self {
        if let Some(members) = project.as_object_mut() {
            members.insert(LOADS, list.into());
        }
        Self { branch: self.branch.clone(), list: list.to_owned() }
    }
}
/// The list an open project says.
pub fn said_in(project: &Snapshot) -> Option<&str> {
    let NodeKind::String(list) = project.root()?.get(LOADS)?.kind() else {
        return None;
    };
    list.as_str()
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct List {
    /// The newest version there was when the project had it last.
    #[serde(with = "id")]
    pub at: ObjectId,
    /// The `extensions.lock`.
    pub lock: serde_json::Value,
    /// What the versions say that take it, if there is something to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Loads {
    lists: BTreeMap<BranchId, BTreeMap<String, List>>,
    /// The one the folders were last put for. `None`: there was only one.
    pub loaded: Option<Says>,
    /// Those they were on the way to when it was cut short: some may have
    /// got there.
    pub going: Vec<Says>,
}
impl Loads {
    pub fn list(&self, says: &Says) -> Option<&List> {
        self.lists.get(&says.branch)?.get(&says.list)
    }
    pub fn keep(&mut self, says: &Says, list: List) {
        self.lists.entry(says.branch.clone()).or_default().insert(says.list.clone(), list);
    }
    /// The same for what is open, before the project says something else.
    pub fn leave(&mut self, says: &Says, list: List) {
        self.keep(says, list);
        self.loaded.get_or_insert_with(|| says.clone());
    }
}

impl ProjectHistory {
    pub fn loads(&self) -> Result<Loads> {
        match std::fs::read(self.dir().join("loads.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(storage),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Loads::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn change_loads(&self, change: impl FnOnce(&mut Loads)) -> Result<()> {
        let _held = self.lock()?;
        let before = self.loads()?;
        let mut loads = before.clone();
        change(&mut loads);
        if loads == before {
            return Ok(());
        }
        write_whole(&self.dir().join("loads.json"), &serde_json::to_vec_pretty(&loads).map_err(storage)?)
    }
    /// Held while the folders follow: one at a time.
    pub fn loading(&self) -> Result<Lock> {
        Ok(Lock::take(&self.dir().join("loading"))?)
    }
}
