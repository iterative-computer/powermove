//! Which extension each folder holds, apart from what the folder is called.
//! Two people's extensions can share a name, so what identifies one is its
//! cloud id: `ext_<uuid>`, made on this Mac the first time a project records
//! using it, or `store:<repoId>` for a Store install.
//!
//! An extension's folder is in one of three places:
//! - the Library (`extensions-shared`, `extensions`), which every window loads.
//!   Its ids belong to the signed-in account: each account's Library has ids
//!   of its own;
//! - a team's shelf, `team-extensions/<cloudId>/<id>`, loaded only by the
//!   projects that use it;
//! - a project's own copies, `project-extensions/<projectId>/<cloudId>/<id>`,
//!   loaded only by that project.
//!
//! `<profile>/extension-registry.json` keeps this, written whole under the
//! history lock. A profile without one is what every profile was before:
//! only a Library.
use crate::{Error, Files, History, Lock, Result, extension_id, fail, folders, read_folder, store_marker};
use gix::{
    ObjectId,
    bstr::BString,
    object::Kind,
    objs::tree::{Entry, EntryKind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    path::{Path, PathBuf},
};

/// The registry's file in the profile.
pub const FILE: &str = "extension-registry.json";
/// The profile folder of teams' extensions.
pub const TEAM: &str = "team-extensions";
/// The profile folder of projects' own copies.
pub const PROJECT: &str = "project-extensions";
/// The Library's folders, later ones winning.
pub const LIBRARY: [&str; 2] = ["extensions-shared", "extensions"];
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    version: u32,
    /// The account signed in last (empty: none ever was). Signed out, this
    /// Mac goes on as that account.
    #[serde(default)]
    account: String,
    /// Each account's Library: folder (from the profile) to cloud id.
    #[serde(default)]
    library: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    team: BTreeMap<String, Team>,
    #[serde(default)]
    projects: BTreeMap<String, Project>,
    /// The teams' extensions each account keeps together with its own: a
    /// team's cloud id to the account's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    together: BTreeMap<String, BTreeMap<String, String>>,
    /// Versions (trees) that must not load, by cloud id.
    #[serde(default)]
    blocked: BTreeMap<String, BTreeSet<String>>,
    /// Versions an owner let go of, though one before them is or was blocked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    cleared: BTreeMap<String, BTreeSet<String>>,
    /// What a newer app wrote here.
    #[serde(flatten)]
    rest: Map<String, Value>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Team {
    id: String,
    workspace: String,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
/// What is known of one project's extensions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Project {
    /// The workspace it is shared in.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    /// Set once it is shared: cloud id to extension id of all it uses.
    uses: Option<BTreeMap<String, String>>,
    copies: BTreeMap<String, Copy>,
    /// Extensions that came inside its file and aren't in the Library, by id.
    brought: BTreeMap<String, String>,
    /// Each used extension's tree here when the project was last committed
    /// or pulled: its lock entry changes only when this did.
    trees: BTreeMap<String, String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
/// A project's own copy of one extension.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Copy {
    pub id: String,
    /// The version of the line it was held from. `None`: not held (a guest's
    /// project keeps every extension here).
    pub held: Option<String>,
    /// The server said its files hold nothing a member hasn't accepted (or
    /// only this account's own changes): it runs as its author's Mac runs
    /// it. Otherwise it runs in the Store's sandbox.
    pub trusted: bool,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            account: String::new(),
            library: BTreeMap::new(),
            team: BTreeMap::new(),
            projects: BTreeMap::new(),
            together: BTreeMap::new(),
            blocked: BTreeMap::new(),
            cleared: BTreeMap::new(),
            rest: Map::new(),
        }
    }
}

/// What the cloud says of one extension's versions (trees).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Blocks {
    /// Those that must not load.
    pub versions: BTreeSet<String>,
    /// Those an owner let go of, though one before them is or was blocked.
    pub cleared: BTreeSet<String>,
}

/// Where a folder is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Library,
    Team { workspace: String },
    Project { project: String },
}
/// What the registry says of one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub cloud_id: String,
    /// The history its versions are kept in ([`crate::key`]).
    pub key: String,
    pub place: Place,
}
/// An extension a project loads from outside the Library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub id: String,
    pub cloud_id: String,
    pub folder: PathBuf,
    /// What its on or off and saved values are kept under ([`Registry::state`]).
    pub state: String,
    pub place: Place,
    /// It runs in the Store's sandbox ([`Copy::trusted`]).
    pub sandboxed: bool,
}

/// The registry as read; [`Registry::change`] is the one way to write it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registry {
    profile: PathBuf,
    saved: Saved,
}
impl Registry {
    /// The profile's registry. An unreadable one is an error, never an empty
    /// one: ids lost would be made again and never match the cloud's.
    pub fn read(profile: &Path) -> Result<Self> {
        let saved = match fs::read(profile.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(fail)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            profile: profile.to_owned(),
            saved,
        })
    }
    /// Reads, changes and writes the registry (only when something changed),
    /// whole: a crash leaves the one before or this one.
    pub fn change<T>(
        profile: &Path,
        _held: &Lock,
        change: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let mut registry = Self::read(profile)?;
        if registry.saved.version > VERSION {
            return Err(Error(
                "Update Powermove to share this project’s extensions.".into(),
            ));
        }
        let before = registry.saved.clone();
        let answer = change(&mut registry)?;
        if registry.saved != before {
            // Named so a scan of the profile never takes it for the registry.
            let writing = profile.join(format!(".{FILE}.writing"));
            let mut file = fs::File::create(&writing)?;
            serde_json::to_writer_pretty(&mut file, &registry.saved).map_err(fail)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&writing, profile.join(FILE))?;
            fs::File::open(profile)?.sync_all()?;
        }
        Ok(answer)
    }

    /// The account whose Library this Mac's is.
    pub fn account(&self) -> &str {
        &self.saved.account
    }
    /// `account` signed in. The first ever takes on the ids made before
    /// anyone had; another account's Library starts with none.
    pub fn sign_in(&mut self, account: &str) {
        if self.saved.account.is_empty()
            && let Some(made) = self.saved.library.remove("")
        {
            self.saved.library.entry(account.into()).or_insert(made);
        }
        self.saved.account = account.into();
    }
    fn library(&self) -> Option<&BTreeMap<String, String>> {
        self.saved.library.get(&self.saved.account)
    }
    fn name(&self, folder: &Path) -> Option<String> {
        Some(folder.strip_prefix(&self.profile).ok()?.to_str()?.into())
    }

    /// What `folder` holds, if it has a cloud id.
    pub fn find(&self, folder: &Path) -> Option<Found> {
        let id = folder.file_name()?.to_str()?;
        let (cloud_id, place) = match outside(folder) {
            Some((None, cloud_id)) => {
                let workspace = self.saved.team.get(cloud_id)?.workspace.clone();
                (cloud_id.to_owned(), Place::Team { workspace })
            }
            Some((Some(project), cloud_id)) => {
                let project = project.to_owned();
                (cloud_id.to_owned(), Place::Project { project })
            }
            None => {
                let cloud_id = match store_marker(folder) {
                    Some(marker) => store_id(&marker)?,
                    None => self.library()?.get(&self.name(folder)?)?.clone(),
                };
                (cloud_id, Place::Library)
            }
        };
        Some(Found {
            cloud_id,
            key: crate::key(folder, id),
            place,
        })
    }
    /// The cloud id of the Library extension in `folder`, made now if it has
    /// none. `None` for a Store install that doesn't say its listing.
    pub fn record(&mut self, folder: &Path) -> Result<Option<String>> {
        if let Some(found) = self.find(folder) {
            return Ok(Some(found.cloud_id));
        }
        if store_marker(folder).is_some() || outside(folder).is_some() {
            return Ok(None);
        }
        let name = self
            .name(folder)
            .ok_or_else(|| fail("an extension outside the profile"))?;
        let made = new_id()?;
        let account = self.saved.account.clone();
        let library = self.saved.library.entry(account).or_default();
        library.insert(name, made.clone());
        Ok(Some(made))
    }
    /// The cloud id of extension `id` that came inside `project`'s file and
    /// is unpacked only while it is open.
    pub fn record_brought(&mut self, project: &str, id: &str) -> Result<String> {
        let brought = &mut self.project_mut(project)?.brought;
        if let Some(made) = brought.get(id) {
            return Ok(made.clone());
        }
        let made = new_id()?;
        brought.insert(id.into(), made.clone());
        Ok(made)
    }
    /// A local extension's folder was renamed: every account's id goes along.
    pub fn renamed(&mut self, from: &Path, to: &Path) {
        let (Some(from), Some(to)) = (self.name(from), self.name(to)) else {
            return;
        };
        for library in self.saved.library.values_mut() {
            if let Some(cloud_id) = library.remove(&from) {
                library.insert(to.clone(), cloud_id);
            }
        }
    }
    /// The account's own extension `own` and the team's `team` are one from
    /// now on, in the Library's folder, which follows both lines.
    pub fn keep_together(&mut self, team: &str, own: &str) {
        let together = self.saved.together.entry(self.saved.account.clone()).or_default();
        together.insert(team.into(), own.into());
    }
    pub fn keep_separate(&mut self, team: &str) {
        if let Some(together) = self.saved.together.get_mut(&self.saved.account) {
            together.remove(team);
        }
    }
    /// Every team's extension this account keeps together with its own, by
    /// the team's id.
    pub fn all_together(&self) -> impl Iterator<Item = (&str, &str)> {
        let all = self.saved.together.get(&self.saved.account).into_iter().flatten();
        all.map(|(team, own)| (team.as_str(), own.as_str()))
    }
    /// Those of `workspace`.
    pub fn together<'a>(&'a self, workspace: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.all_together().filter(move |(team, _)| {
            self.saved.team.get(*team).is_some_and(|team| team.workspace == workspace)
        })
    }
    /// The workspace `project` is shared in.
    pub fn set_workspace(&mut self, project: &str, workspace: &str) -> Result<()> {
        self.project_mut(project)?.workspace = Some(workspace.into());
        Ok(())
    }
    /// What `project` calls the Library's extension `cloud_id`: its team's
    /// id where the two are kept together.
    pub fn called_in(&self, project: &str, cloud_id: String) -> String {
        let workspace = self.saved.projects.get(project).and_then(|p| p.workspace.as_deref());
        let mut kept = workspace.into_iter().flat_map(|workspace| self.together(workspace));
        match kept.find(|(_, own)| *own == cloud_id) {
            Some((team, _)) => team.into(),
            None => cloud_id,
        }
    }
    /// The Library folder that is `cloud_id` for this account, a team's kept
    /// together with one there included.
    pub fn library_folder(&self, cloud_id: &str) -> Option<PathBuf> {
        let together = self.saved.together.get(&self.saved.account);
        let cloud_id = together.and_then(|all| all.get(cloud_id)).map_or(cloud_id, String::as_str);
        if cloud_id.starts_with(STORE) {
            return folders(&self.library_roots()).into_values().find(|folder| {
                store_marker(folder).and_then(|m| store_id(&m)).as_deref() == Some(cloud_id)
            });
        }
        let (name, _) = self.library()?.iter().find(|(_, made)| *made == cloud_id)?;
        let folder = self.profile.join(name);
        // A Store install in its place is another extension.
        (folder.is_dir() && store_marker(&folder).is_none()).then_some(folder)
    }
    pub fn library_roots(&self) -> Vec<PathBuf> {
        LIBRARY.map(|root| self.profile.join(root)).to_vec()
    }
    /// What `cloud_id`'s on or off, saved values and `vars` are kept under.
    /// The Library's is the bare id, as every version of the app keeps it;
    /// any other is one no extension folder can be named.
    pub fn state(&self, cloud_id: &str, id: &str) -> String {
        if self.library_folder(cloud_id).is_some() {
            id.to_owned()
        } else {
            format!("{id}_{cloud_id}")
        }
    }

    /// The shelf folder of `workspace`'s extension, for whoever fills it.
    pub fn put_team(&mut self, cloud_id: &str, id: &str, workspace: &str) -> Result<PathBuf> {
        let folder = self.profile.join(TEAM).join(safe(cloud_id, id)?).join(id);
        let team = self
            .saved
            .team
            .entry(cloud_id.into())
            .or_insert_with(|| Team {
                id: id.into(),
                workspace: workspace.into(),
                rest: Map::new(),
            });
        (team.id, team.workspace) = (id.into(), workspace.into());
        Ok(folder)
    }
    /// The id an extension's folder has, whoever's it is, by its cloud id.
    pub fn id_of(&self, cloud_id: &str) -> Option<String> {
        let own = || {
            let folder = self.library_folder(cloud_id)?;
            Some(folder.file_name()?.to_str()?.to_owned())
        };
        let used = || self.saved.projects.values().flat_map(|p| p.uses.iter().flatten()).find(|(id, _)| *id == cloud_id);
        let team = self.team(cloud_id).map(|(id, _)| id.to_owned());
        team.or_else(own).or_else(|| used().map(|(_, id)| id.clone()))
    }
    /// What a team's extension is called, and the team's workspace.
    pub fn team(&self, cloud_id: &str) -> Option<(&str, &str)> {
        let team = self.saved.team.get(cloud_id)?;
        Some((&team.id, &team.workspace))
    }
    /// The folder of `project`'s own copy, for whoever fills it. Call this
    /// **before** new files go in: whatever was trusted there no longer is
    /// until [`Registry::trust_copy`] names the files that arrived.
    pub fn put_copy(
        &mut self,
        project: &str,
        cloud_id: &str,
        id: &str,
        held: Option<&str>,
    ) -> Result<PathBuf> {
        let folder = self.copies(project)?.join(safe(cloud_id, id)?).join(id);
        let copy = self
            .project_mut(project)?
            .copies
            .entry(cloud_id.into())
            .or_default();
        copy.id = id.into();
        copy.held = held.map(str::to_owned);
        copy.trusted = false;
        Ok(folder)
    }
    /// The server says version `tree` of `project`'s copy holds no change a
    /// member hasn't accepted, or only this account's own. Taken only while
    /// the folder holds exactly those files; edits made here afterwards keep
    /// it. True when it was.
    pub fn trust_copy(&mut self, project: &str, cloud_id: &str, tree: ObjectId) -> Result<bool> {
        let copies = self.copies(project)?;
        let Some(copy) = self.project_mut(project)?.copies.get_mut(cloud_id) else {
            return Ok(false);
        };
        let folder = copies.join(cloud_id).join(&copy.id);
        copy.trusted = tree_of(&read_folder(&folder)?)? == tree;
        Ok(copy.trusted)
    }
    /// `project` stops loading its own copy; the folder is the caller's to
    /// remove.
    pub fn end_copy(&mut self, project: &str, cloud_id: &str) {
        if let Some(project) = self.saved.projects.get_mut(project) {
            project.copies.remove(cloud_id);
        }
    }
    /// `copy` was made from `project`'s file: it loads what that one does,
    /// with a copy of each it has as its own. One that loads something from
    /// outside the Library already stays as it is.
    pub fn project_copied(&mut self, project: &str, copy: &str) -> Result<()> {
        let known = self.saved.projects.get(project).cloned().unwrap_or_default();
        let now = self.saved.projects.get(copy).cloned().unwrap_or_default();
        // What came inside the file did so for both.
        for (id, cloud_id) in &known.brought {
            let brought = &mut self.project_mut(copy)?.brought;
            brought.entry(id.clone()).or_insert_with(|| cloud_id.clone());
        }
        if known.uses.is_none() && known.copies.is_empty()
            || now.uses.is_some()
            || !now.copies.is_empty()
        {
            return Ok(());
        }
        let (from, to) = (self.copies(project)?, self.copies(copy)?);
        for (cloud_id, own) in &known.copies {
            let folder = Path::new(cloud_id).join(&own.id);
            if !from.join(&folder).is_dir() {
                continue;
            }
            for name in read_folder(&from.join(&folder))?.keys() {
                let file = to.join(&folder).join(name);
                fs::create_dir_all(file.parent().unwrap_or(&to))?;
                fs::copy(from.join(&folder).join(name), file)?;
            }
        }
        let made = self.project_mut(copy)?;
        made.uses = known.uses;
        made.copies = known.copies;
        Ok(())
    }
    pub fn copy(&self, project: &str, cloud_id: &str) -> Option<&Copy> {
        self.saved.projects.get(project)?.copies.get(cloud_id)
    }
    /// `project` is shared and uses these (cloud id to extension id).
    pub fn set_uses(&mut self, project: &str, uses: BTreeMap<String, String>) -> Result<()> {
        self.project_mut(project)?.uses = Some(uses);
        Ok(())
    }
    /// What a shared project uses; `None` for one that isn't shared.
    pub fn uses(&self, project: &str) -> Option<&BTreeMap<String, String>> {
        self.saved.projects.get(project)?.uses.as_ref()
    }
    /// The ids of the Library's own extensions a shared project uses.
    pub fn needs(&self, project: &str) -> BTreeSet<String> {
        let copies = self.saved.projects.get(project).map(|p| &p.copies);
        self.uses(project)
            .into_iter()
            .flatten()
            .filter(|(cloud_id, _)| copies.is_none_or(|copies| !copies.contains_key(*cloud_id)))
            .filter_map(|(cloud_id, _)| {
                let folder = self.library_folder(cloud_id)?;
                Some(folder.file_name()?.to_str()?.to_owned())
            })
            .collect()
    }
    /// The extensions `project` loads from outside the Library, later ones
    /// winning: its own copies win over a team's of the same id.
    pub fn outside(&self, project: &str) -> Vec<Outside> {
        let Some(known) = self.saved.projects.get(project) else {
            return vec![];
        };
        let team = known.uses.iter().flatten().filter_map(|(cloud_id, _)| {
            let team = self.saved.team.get(cloud_id)?;
            if known.copies.contains_key(cloud_id) || self.library_folder(cloud_id).is_some() {
                return None;
            }
            let folder = self.profile.join(TEAM).join(cloud_id).join(&team.id);
            let place = Place::Team {
                workspace: team.workspace.clone(),
            };
            Some((cloud_id, &team.id, folder, place, false))
        });
        let copies = known.copies.iter().filter_map(|(cloud_id, copy)| {
            let folder = self.copies(project).ok()?.join(cloud_id).join(&copy.id);
            let place = Place::Project {
                project: project.into(),
            };
            Some((cloud_id, &copy.id, folder, place, !copy.trusted))
        });
        team.chain(copies)
            .filter(|(_, _, folder, ..)| folder.is_dir())
            .map(|(cloud_id, id, folder, place, sandboxed)| Outside {
                id: id.clone(),
                cloud_id: cloud_id.clone(),
                state: self.state(cloud_id, id),
                folder,
                place,
                sandboxed,
            })
            .collect()
    }

    /// `cloud ids` the server just told all blocked versions of, each with
    /// them; what is known of others stays. True when that is news.
    pub fn note_blocked(&mut self, blocked: BTreeMap<String, Blocks>) -> bool {
        let before = (self.saved.blocked.clone(), self.saved.cleared.clone());
        for (cloud_id, now) in blocked {
            for (said, trees) in [
                (&mut self.saved.blocked, now.versions),
                (&mut self.saved.cleared, now.cleared),
            ] {
                match trees.is_empty() {
                    true => said.remove(&cloud_id),
                    false => said.insert(cloud_id.clone(), trees),
                };
            }
        }
        (&self.saved.blocked, &self.saved.cleared) != (&before.0, &before.1)
    }
    /// The Library folder `folder` is `cloud_id` from now on: the person
    /// said the two are one extension.
    pub fn adopt(&mut self, folder: &Path, cloud_id: &str) -> Result<()> {
        let name = self.name(folder).ok_or_else(|| fail("an extension outside the profile"))?;
        let id = folder.file_name().and_then(|id| id.to_str()).unwrap_or_default();
        safe(cloud_id, id)?;
        let account = self.saved.account.clone();
        let library = self.saved.library.entry(account.clone()).or_default();
        // A team's that is kept together with it still is.
        if let Some(before) = library.insert(name, cloud_id.into())
            && let Some(together) = self.saved.together.get_mut(&account)
        {
            for own in together.values_mut().filter(|own| **own == before) {
                *own = cloud_id.into();
            }
        }
        Ok(())
    }
    /// Whether the files in `folder` are a version that must not load, or
    /// were changed here since they were one. A folder that can't be read to
    /// tell is refused with it.
    pub fn is_blocked(&self, folder: &Path) -> bool {
        let Some(found) = self.find(folder) else {
            return false;
        };
        let teams = self.saved.together.get(&self.saved.account).into_iter().flatten();
        let teams = teams.filter(|(_, own)| **own == found.cloud_id).map(|(team, _)| team);
        let blocked: Vec<_> = (std::iter::once(&found.cloud_id).chain(teams))
            .filter_map(|id| Some((self.saved.blocked.get(id)?, self.saved.cleared.get(id))))
            .collect();
        if blocked.is_empty() {
            return false;
        }
        let Ok(tree) = read_folder(folder).and_then(|files| tree_of(&files)) else {
            return true;
        };
        let history = History::new(&self.profile);
        // One team's owner doesn't clear what another's blocked.
        blocked.into_iter().any(|(blocked, cleared)| {
            let blocked = |tree: &ObjectId| blocked.contains(&tree.to_string());
            let cleared = |tree: &ObjectId| {
                cleared.is_some_and(|trees| trees.contains(&tree.to_string()))
            };
            blocked(&tree)
                || !cleared(&tree)
                    && history.made_from(&found.key, tree, &blocked, &cleared).unwrap_or(true)
        })
    }

    /// Each used extension's tree when `project` was last committed or
    /// pulled here.
    pub fn trees(&self, project: &str) -> Option<&BTreeMap<String, String>> {
        Some(&self.saved.projects.get(project)?.trees)
    }
    /// `project` was committed or pulled with its extensions at `trees`.
    pub fn set_trees(&mut self, project: &str, trees: BTreeMap<String, String>) -> Result<()> {
        self.project_mut(project)?.trees = trees;
        Ok(())
    }

    fn copies(&self, project: &str) -> Result<PathBuf> {
        Ok(self.profile.join(PROJECT).join(safe_project(project)?))
    }
    fn project_mut(&mut self, project: &str) -> Result<&mut Project> {
        safe_project(project)?;
        Ok(self.saved.projects.entry(project.into()).or_default())
    }
}

/// The prefix of a Store listing's cloud id.
pub const STORE: &str = "store:";
fn store_id(marker: &Value) -> Option<String> {
    let repo = marker["repoId"].as_str().filter(|repo| !repo.is_empty())?;
    Some(format!("{STORE}{repo}"))
}
/// The key of a folder outside the Library, whatever its files say.
pub(crate) fn outside_key(folder: &Path, id: &str) -> Option<String> {
    Some(match outside(folder)? {
        (None, cloud_id) => format!("{cloud_id}~{id}"),
        (Some(project), cloud_id) => format!("{project}.{cloud_id}~{id}"),
    })
}
/// `(project, cloud id)` of a folder that is outside the Library, by where
/// it is.
fn outside(folder: &Path) -> Option<(Option<&str>, &str)> {
    let name = |path: &'_ Path| -> Option<String> { Some(path.file_name()?.to_str()?.into()) };
    let shelf = folder.parent()?;
    let cloud_id = shelf.file_name()?.to_str().filter(|c| cloud_id_ok(c))?;
    let above = shelf.parent()?;
    if name(above)? == TEAM {
        return Some((None, cloud_id));
    }
    let project = above.file_name()?.to_str()?;
    (name(above.parent()?)? == PROJECT).then_some((Some(project), cloud_id))
}
/// `ext_<uuid>`: letters, digits and dashes only, so it is one path part.
fn cloud_id_ok(id: &str) -> bool {
    id.strip_prefix("ext_").is_some_and(|uuid| {
        uuid.len() == 36 && uuid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    })
}
/// Ids come from other people's projects and become folder names.
fn safe<'a>(cloud_id: &'a str, id: &str) -> Result<&'a str> {
    if cloud_id_ok(cloud_id) && extension_id(id) {
        Ok(cloud_id)
    } else {
        Err(fail("an extension id that can't be a folder"))
    }
}
fn safe_project(project: &str) -> Result<&str> {
    let ok = (1..=120).contains(&project.len())
        && project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(project)
    } else {
        Err(fail("a project id that can't be a folder"))
    }
}
pub fn new_id() -> Result<String> {
    use std::io::Read as _;
    let mut b = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "ext_{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// The tree `files` make, as [`crate::History::store`] names it, without a
/// history to keep them in.
pub fn tree_of(files: &Files) -> Result<ObjectId> {
    let hash = |kind, data: &[u8]| {
        gix::objs::compute_hash(gix::hash::Kind::Sha1, kind, data).map_err(fail)
    };
    let mut tree = gix::objs::Tree::empty();
    let mut dirs = BTreeMap::<&str, Files>::new();
    for (path, file) in files {
        if let Some((dir, rest)) = path.split_once('/') {
            dirs.entry(dir)
                .or_default()
                .insert(rest.into(), file.clone());
            continue;
        }
        let kind = if file.executable {
            EntryKind::BlobExecutable
        } else {
            EntryKind::Blob
        };
        tree.entries.push(Entry {
            mode: kind.into(),
            filename: BString::from(path.as_str()),
            oid: hash(Kind::Blob, &file.data)?,
        });
    }
    for (name, files) in &dirs {
        tree.entries.push(Entry {
            mode: EntryKind::Tree.into(),
            filename: BString::from(*name),
            oid: tree_of(files)?,
        });
    }
    tree.entries.sort();
    let mut bytes = Vec::new();
    gix::objs::WriteTo::write_to(&tree, &mut bytes)?;
    hash(Kind::Tree, &bytes)
}

/// The roots `project` loads from after the Library's, later ones winning,
/// each holding one extension ([`Registry::outside`]).
pub fn project_roots(profile: &Path, project: &str) -> Vec<PathBuf> {
    Registry::read(profile)
        .map(|registry| registry.outside(project))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|found| Some(found.folder.parent()?.to_owned()))
        .collect()
}

/// Whether `project` loads extension `id` from a copy that nobody here has
/// said yes to.
pub fn confined(profile: &Path, project: &str, id: &str) -> bool {
    Registry::read(profile)
        .is_ok_and(|registry| registry.outside(project).iter().any(|x| x.id == id && x.sandboxed))
}

/// Every extension folder outside the Library, with its id: teams' shelves
/// and projects' own copies.
pub fn outside_folders(profile: &Path) -> Vec<(String, PathBuf)> {
    let inside = |root: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(root).into_iter().flatten().flatten();
        let mut found: Vec<_> = entries
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        found.sort();
        found
    };
    let mut shelves = inside(&profile.join(TEAM));
    for project in inside(&profile.join(PROJECT)) {
        shelves.extend(inside(&project));
    }
    shelves
        .into_iter()
        .filter(|shelf| {
            shelf
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(cloud_id_ok)
        })
        .flat_map(|shelf| folders(&[shelf]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Author, LineChange};

    fn blocks(versions: &[&str], cleared: &[&str]) -> Blocks {
        let all = |trees: &[&str]| trees.iter().map(|&tree| tree.to_owned()).collect();
        Blocks { versions: all(versions), cleared: all(cleared) }
    }

    fn write(folder: &Path, body: &str) {
        fs::create_dir_all(folder.join("lib")).unwrap();
        fs::write(folder.join("manifest.json"), "{}").unwrap();
        fs::write(folder.join("lib/a.ts"), body).unwrap();
        fs::write(folder.join("lib.ts"), body).unwrap();
    }
    fn change<T>(profile: &Path, f: impl FnOnce(&mut Registry) -> Result<T>) -> T {
        let held = History::new(profile).lock().unwrap();
        Registry::change(profile, &held, f).unwrap()
    }

    #[test]
    fn a_copy_of_a_project_loads_what_that_one_does() {
        const GLOW: &str = "ext_00000000-0000-4000-8000-000000000001";
        const RIG: &str = "ext_00000000-0000-4000-8000-000000000002";
        const WORKSPACE: &str = "00000000-0000-4000-8000-000000000003";
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = change(profile, |r| r.put_copy("p1", GLOW, "glow", None));
        write(&glow, "held");
        let rig = change(profile, |r| r.put_team(RIG, "rig", WORKSPACE));
        write(&rig, "team's");
        change(profile, |r| {
            r.trust_copy("p1", GLOW, tree_of(&read_folder(&glow)?)?)?;
            r.set_uses("p1", [(RIG.into(), "rig".into())].into())
        });
        change(profile, |r| r.project_copied("p1", "p2"));
        let loads = |project: &str| Registry::read(profile).unwrap().outside(project);
        let (one, two) = (loads("p1"), loads("p2"));
        assert_eq!((one.len(), two.len()), (2, 2));
        assert_eq!(two[0], one[0], "the team's is the one folder");
        assert_ne!(two[1].folder, one[1].folder);
        assert!(!two[1].sandboxed);
        // What either does to its own from now on is its alone.
        fs::write(two[1].folder.join("lib.ts"), "p2's").unwrap();
        change(profile, |r| r.project_copied("p1", "p2"));
        assert_eq!(fs::read(two[1].folder.join("lib.ts")).unwrap(), b"p2's");
        assert_eq!(fs::read(glow.join("lib.ts")).unwrap(), b"held");
        // An ordinary project needs nothing said of its copies.
        change(profile, |r| r.project_copied("p3", "p4"));
        assert!(loads("p4").is_empty());
    }
    #[test]
    fn a_library_extension_keeps_the_id_its_first_project_gave_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = profile.join("extensions/glow");
        write(&glow, "one");
        assert_eq!(Registry::read(profile).unwrap().find(&glow), None);
        assert!(!profile.join(FILE).exists());
        let id = change(profile, |r| r.record(&glow)).unwrap();
        assert_eq!(change(profile, |r| r.record(&glow)).unwrap(), id);
        let found = Registry::read(profile).unwrap().find(&glow).unwrap();
        assert_eq!(
            (found.cloud_id.as_str(), found.key.as_str()),
            (id.as_str(), "local~glow")
        );
        // Renamed, folder and id: still the same extension.
        let halo = profile.join("extensions/halo");
        fs::rename(&glow, &halo).unwrap();
        change(profile, |r| Ok(r.renamed(&glow, &halo)));
        let registry = Registry::read(profile).unwrap();
        assert_eq!(registry.find(&halo).unwrap().cloud_id, id);
        assert_eq!(registry.library_folder(&id), Some(halo));
        assert_eq!(registry.state(&id, "halo"), "halo");
    }

    #[test]
    fn a_teams_extension_kept_together_with_ones_own_is_its_folder() {
        const TEAMS: &str = "ext_00000000-0000-4000-8000-000000000001";
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = profile.join("extensions/glow");
        write(&glow, "one");
        change(profile, |r| Ok(r.sign_in("sam")));
        let own = change(profile, |r| r.record(&glow)).unwrap();
        change(profile, |r| {
            let shelf = r.put_team(TEAMS, "glow", "studio")?;
            write(&shelf, "one");
            for (project, workspace) in [("show", "studio"), ("home", "sam")] {
                r.set_uses(project, [(TEAMS.into(), "glow".into())].into())?;
                r.set_workspace(project, workspace)?;
            }
            Ok(())
        });
        assert_eq!(Registry::read(profile).unwrap().outside("show").len(), 1);
        change(profile, |r| Ok(r.keep_together(TEAMS, &own)));
        let registry = Registry::read(profile).unwrap();
        assert_eq!(registry.library_folder(TEAMS), Some(glow.clone()));
        assert_eq!(registry.outside("show"), []);
        assert_eq!(registry.called_in("show", own.clone()), TEAMS);
        assert_eq!(registry.called_in("home", own.clone()), own);
        assert_eq!(registry.together("other").count(), 0);
        // Blocked by the team, it is blocked in the Library too.
        let tree = tree_of(&read_folder(&glow).unwrap()).unwrap().to_string();
        change(profile, |r| Ok(assert!(r.note_blocked([(TEAMS.into(), blocks(&[&tree], &[]))].into()))));
        assert!(Registry::read(profile).unwrap().is_blocked(&glow));
        // Another account on this Mac never chose it.
        change(profile, |r| Ok(r.sign_in("ada")));
        assert_eq!(Registry::read(profile).unwrap().library_folder(TEAMS), None);
        change(profile, |r| {
            r.sign_in("sam");
            Ok(r.keep_separate(TEAMS))
        });
        assert_eq!(Registry::read(profile).unwrap().outside("show").len(), 1);
    }

    /// Killed at any moment while ids are given, the file is whole and an id
    /// given stays given.
    #[test]
    fn a_crash_while_ids_are_given_loses_none() {
        const PROFILE: &str = "PM_REGISTRY_CRASH_PROFILE";
        const IDS: usize = 200;
        let folder = |profile: &Path, n: usize| profile.join(format!("extensions/glow-{n}"));
        if let Some(profile) = std::env::var_os(PROFILE) {
            let profile = Path::new(&profile);
            for n in (0..IDS).cycle() {
                change(profile, |r| r.record(&folder(profile, n)));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        for n in 0..IDS {
            write(&folder(profile, n), "one");
        }
        let mut given = BTreeMap::new();
        for round in 0..12 {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "registry::tests::a_crash_while_ids_are_given_loses_none"])
                .env(PROFILE, profile)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(60 + round * 7));
            child.kill().unwrap();
            child.wait().unwrap();
            let registry = Registry::read(profile).unwrap();
            for (n, id) in &given {
                assert_eq!(&registry.find(&folder(profile, *n)).unwrap().cloud_id, id);
            }
            given.extend((0..IDS).filter_map(|n| {
                Some((n, registry.find(&folder(profile, n))?.cloud_id))
            }));
        }
        assert!(!given.is_empty());
    }

    #[test]
    fn each_account_has_ids_of_its_own_and_the_first_takes_on_the_earlier_ones() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = profile.join("extensions/glow");
        write(&glow, "one");
        let before = change(profile, |r| r.record(&glow));
        let mine = change(profile, |r| {
            r.sign_in("ana");
            r.record(&glow)
        });
        assert_eq!(mine, before);
        let theirs = change(profile, |r| {
            r.sign_in("ben");
            r.record(&glow)
        });
        assert_ne!(theirs, mine);
        change(profile, |r| {
            r.sign_in("ana");
            Ok(())
        });
        assert_eq!(change(profile, |r| r.record(&glow)), mine);
    }

    #[test]
    fn a_store_install_is_its_listing_whatever_account() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = profile.join("extensions/glow");
        write(&glow, "one");
        let local = change(profile, |r| r.record(&glow)).unwrap();
        fs::write(glow.join(crate::STORE_MARKER), r#"{"repoId":"r1"}"#).unwrap();
        assert_eq!(change(profile, |r| r.record(&glow)).unwrap(), "store:r1");
        let registry = Registry::read(profile).unwrap();
        assert_eq!(registry.find(&glow).unwrap().key, "store-r1~glow");
        assert_eq!(registry.library_folder("store:r1"), Some(glow));
        // What was there before is not the Store's extension.
        assert_eq!(registry.library_folder(&local), None);
        assert_eq!(registry.state(&local, "glow"), format!("glow_{local}"));
    }

    #[test]
    fn a_project_loads_its_own_copy_then_the_teams_and_shares_nothing_with_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mine = profile.join("extensions/glow");
        write(&mine, "mine");
        let own = change(profile, |r| r.record(&mine)).unwrap();
        let (studio, rig) = (new_id().unwrap(), new_id().unwrap());
        let shelf = change(profile, |r| {
            r.set_uses(
                "p1",
                [(&studio, "glow"), (&rig, "rig"), (&own, "glow")]
                    .map(|(a, b)| (a.clone(), b.to_owned()))
                    .into(),
            )?;
            r.put_team(&rig, "rig", "studio")?;
            r.put_team(&studio, "glow", "studio")
        });
        write(&shelf, "studio");
        let registry = Registry::read(profile).unwrap();
        let [found] = &registry.outside("p1")[..] else {
            panic!()
        };
        assert_eq!(found.folder, shelf);
        assert_eq!(found.state, format!("glow_{studio}"));
        assert!(!found.sandboxed);
        assert_eq!(registry.needs("p1"), ["glow".to_owned()].into());
        assert!(registry.outside("p2").is_empty() && registry.needs("p2").is_empty());
        let held = change(profile, |r| r.put_copy("p1", &studio, "glow", Some("c0")));
        write(&held, "held");
        let registry = Registry::read(profile).unwrap();
        let [found] = &registry.outside("p1")[..] else {
            panic!()
        };
        assert_eq!((&found.folder, found.sandboxed), (&held, true));
        let keys = [&mine, &shelf, &held].map(|f| crate::key(f, "glow"));
        assert_eq!(
            keys,
            [
                "local~glow".into(),
                format!("{studio}~glow"),
                format!("p1.{studio}~glow")
            ]
        );
        assert_eq!(outside_folders(profile).len(), 2);
    }

    #[test]
    fn a_copy_is_trusted_only_for_the_files_the_server_named() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let id = new_id().unwrap();
        let copy = change(profile, |r| r.put_copy("p1", &id, "glow", None));
        write(&copy, "accepted");
        let history = History::new(profile);
        history
            .record("local~x", &copy, &Author::app(), "x")
            .unwrap();
        let tree = history.head("local~x").unwrap().unwrap().tree;
        assert_eq!(tree_of(&read_folder(&copy).unwrap()).unwrap(), tree);
        write(&copy, "guest");
        assert!(!change(profile, |r| r.trust_copy("p1", &id, tree)));
        write(&copy, "accepted");
        assert!(change(profile, |r| r.trust_copy("p1", &id, tree)));
        assert!(!Registry::read(profile).unwrap().outside("p1")[0].sandboxed);
        // An edit made here stays trusted; files that arrive don't.
        write(&copy, "my edit");
        assert!(!Registry::read(profile).unwrap().outside("p1")[0].sandboxed);
        change(profile, |r| r.put_copy("p1", &id, "glow", None));
        assert!(Registry::read(profile).unwrap().outside("p1")[0].sandboxed);
        // A blocked version, wherever it is.
        write(&copy, "accepted");
        change(profile, |r| {
            r.note_blocked([(id.clone(), blocks(&[&tree.to_string()], &[]))].into());
            Ok(())
        });
        assert!(Registry::read(profile).unwrap().is_blocked(&copy));
        write(&copy, "fixed");
        assert!(!Registry::read(profile).unwrap().is_blocked(&copy));
    }

    #[test]
    fn an_edit_of_a_blocked_version_is_blocked_until_an_owner_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let glow = profile.join("extensions/glow");
        write(&glow, "good");
        let id = change(profile, |r| r.record(&glow)).unwrap();
        let history = History::new(profile);
        let tree = || tree_of(&read_folder(&glow).unwrap()).unwrap();
        let send = || {
            let held = history.lock().unwrap();
            let tree = history.record_folder("local~glow", &glow).unwrap();
            let change = LineChange { tree, merged: None };
            let made = history.line_commits(&held, "local~glow", "studio", &glow, &[change]).unwrap();
            history.line_accepted(&held, "local~glow", "studio", *made.last().unwrap()).unwrap();
        };
        let say = |versions: &[&str], cleared: &[&str]| {
            change(profile, |r| Ok(r.note_blocked([(id.clone(), blocks(versions, cleared))].into())))
        };
        let blocked = || Registry::read(profile).unwrap().is_blocked(&glow);
        send();
        write(&glow, "bad");
        let bad = tree().to_string();
        send();
        assert!(say(&[&bad], &[]));
        assert!(blocked());
        // Changed since, saved to the history or not yet.
        write(&glow, "bad, edited");
        assert!(blocked());
        history.record_folder("local~glow", &glow).unwrap();
        assert!(blocked());
        let edited = tree().to_string();
        write(&glow, "bad, edited more");
        assert!(blocked());
        // Cleared before it was sent, with what is made from it.
        assert!(say(&[&bad], &[&edited]));
        assert!(!blocked());
        history.record_folder("local~glow", &glow).unwrap();
        assert!(!blocked());
        // The one from before it may come back, and it may not.
        assert!(say(&[&bad], &[]));
        assert!(blocked());
        write(&glow, "good");
        assert!(!blocked());
        write(&glow, "bad");
        assert!(blocked());
        assert!(say(&[], &[&bad]));
        assert!(!blocked());
    }

    #[test]
    fn a_damaged_or_newer_registry_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let held = History::new(profile).lock().unwrap();
        for text in ["{\"version\":1,", "{\"version\":2,\"later\":true}"] {
            fs::write(profile.join(FILE), text).unwrap();
            let changed = Registry::change(profile, &held, |r| {
                r.sign_in("ana");
                Ok(())
            });
            assert!(changed.is_err());
            assert_eq!(fs::read_to_string(profile.join(FILE)).unwrap(), text);
        }
        // What this version doesn't know stays.
        fs::write(profile.join(FILE), "{\"version\":1,\"later\":true}").unwrap();
        Registry::change(profile, &held, |r| {
            r.sign_in("ana");
            Ok(())
        })
        .unwrap();
        assert!(
            fs::read_to_string(profile.join(FILE))
                .unwrap()
                .contains("\"later\": true")
        );
    }

    #[test]
    fn ids_from_elsewhere_cannot_name_another_folder() {
        let mut registry = Registry::default();
        let id = new_id().unwrap();
        for (project, cloud_id, name) in [
            ("../p", id.as_str(), "glow"),
            ("p", "ext_../../../../../../../../../../../..", "glow"),
            ("p", "store:r", "glow"),
            ("p", id.as_str(), "../glow"),
        ] {
            assert!(registry.put_copy(project, cloud_id, name, None).is_err());
        }
        assert!(registry.put_team(&id, "..", "w").is_err());
    }
}
