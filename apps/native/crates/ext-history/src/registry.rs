//! Which extension each folder holds, apart from what the folder is called.
//! Two people's extensions can share a name, so what identifies one is its
//! cloud id: `ext_<uuid>`, made on this Mac the first time a project records
//! using it, or `store:<repoId>` for a Store install.
//!
//! An extension's folder is in one of three places:
//! - the Library (`extensions-shared`, `extensions`), which every window loads.
//!   Its ids belong to the signed-in account: each account's Library has ids
//!   of its own;
//! - a team's shelf, `team-extensions/<workspace>/<cloudId>/<id>`, loaded only
//!   by the projects that use it;
//! - a project's own copies, `project-extensions/<projectId>/<cloudId>/<id>`,
//!   loaded only by that project.
//!
//! Whoever makes a cloud id names it, so two workspaces can name one the same:
//! outside the person's own Library an id means something only together with
//! its workspace, and everything here is kept by both.
//!
//! `<profile>/extension-registry.json` keeps this, written whole under the
//! history lock. A profile without one is what every profile was before:
//! only a Library.
use crate::{Error, Files, Lock, Result, extension_id, fail, folders, read_folder, store_marker};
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
    /// The workspace made with each account, where its extensions are at home
    /// unless `homes` says otherwise.
    #[serde(default)]
    own_workspaces: BTreeMap<String, String>,
    /// By account and cloud id, the workspace an extension of the Library here
    /// is at home in; empty: it stays on this Mac.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    homes: BTreeMap<String, BTreeMap<String, String>>,
    /// By account, the workspace a new extension is at home in, when another
    /// than its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    selected: BTreeMap<String, String>,
    /// What each workspace's extensions here are called, by cloud id.
    #[serde(default)]
    shelves: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    projects: BTreeMap<String, Project>,
    /// The teams' extensions each account keeps together with its own: by
    /// workspace, a team's cloud id to the account's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    kept_together: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// What each workspace said of its extensions' versions, by cloud id.
    #[serde(default)]
    blocked_in: BTreeMap<String, BTreeMap<String, Blocks>>,
    /// What a newer app wrote here.
    #[serde(flatten)]
    rest: Map<String, Value>,
}
/// The versions (trees) of one extension that its workspace's owners blocked,
/// with those made from one, and the ones made from one that they let run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blocks {
    /// Those that must not load.
    pub versions: BTreeSet<String>,
    /// Those an owner let go of, though one before them is or was blocked.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub cleared: BTreeSet<String>,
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
    /// What is known of the versions of copies it loads no more, or not yet.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    apart: BTreeMap<String, Copy>,
    /// By branch and cloud id, the version the cloud holds there that was
    /// let go of on this Mac: a pull doesn't bring it back.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    let_go: BTreeMap<String, BTreeMap<String, String>>,
    /// Extensions that came inside its file and aren't in the Library, by id.
    brought: BTreeMap<String, String>,
    /// Each used extension's tree here when the project was last committed
    /// or pulled: its lock entry changes only when this did.
    trees: BTreeMap<String, String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
/// A project's own copy of one extension.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Counts the times other files were let in, so whoever read them can
    /// tell whether they are still the ones `trusted` is about.
    pub arrivals: u64,
    /// The versions that arrived here as nobody's to trust, and those that
    /// were trusted: what an older one put back is.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub unaccepted: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub accepted: BTreeSet<String>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}
impl Default for Saved {
    fn default() -> Self {
        Self {
            version: VERSION,
            account: String::new(),
            library: BTreeMap::new(),
            own_workspaces: BTreeMap::new(),
            homes: BTreeMap::new(),
            selected: BTreeMap::new(),
            shelves: BTreeMap::new(),
            projects: BTreeMap::new(),
            kept_together: BTreeMap::new(),
            blocked_in: BTreeMap::new(),
            rest: Map::new(),
        }
    }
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
    /// The account's own workspace is `workspace`.
    pub fn set_own_workspace(&mut self, workspace: &str) {
        let account = self.saved.account.clone();
        self.saved.own_workspaces.insert(account, workspace.into());
    }
    /// The account's own workspace, once the cloud named it.
    pub fn own_workspace(&self) -> Option<&str> {
        self.saved.own_workspaces.get(&self.saved.account).map(String::as_str)
    }
    /// The workspace whose Library `cloud_id`, one of this account's Library
    /// here, is in. `None`: it stays on this Mac, or the cloud hasn't named the
    /// account's workspace yet.
    pub fn home(&self, cloud_id: &str) -> Option<&str> {
        let said = self.saved.homes.get(&self.saved.account).and_then(|homes| homes.get(cloud_id));
        said.map(String::as_str).or(self.own_workspace()).filter(|home| !home.is_empty())
    }
    /// `None`: it stays on this Mac.
    pub fn set_home(&mut self, cloud_id: &str, home: Option<&str>) {
        let own = self.own_workspace() == home && home.is_some();
        let homes = self.saved.homes.entry(self.saved.account.clone()).or_default();
        if own {
            homes.remove(cloud_id);
        } else {
            homes.insert(cloud_id.into(), home.unwrap_or_default().into());
        }
    }
    /// What is made from now on is at home in `workspace`. What is there
    /// already stays where it was made.
    pub fn select(&mut self, workspace: &str) -> Result<()> {
        if self.selected() == Some(workspace) {
            return Ok(());
        }
        for folder in folders(&self.library_roots()).into_values() {
            self.record(&folder)?;
        }
        let account = self.saved.account.clone();
        if self.own_workspace() == Some(workspace) {
            self.saved.selected.remove(&account);
        } else {
            self.saved.selected.insert(account, workspace.into());
        }
        Ok(())
    }
    fn selected(&self) -> Option<&str> {
        self.saved.selected.get(&self.saved.account).map(String::as_str).or(self.own_workspace())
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
            Some((place @ Place::Team { .. }, cloud_id)) => {
                let Place::Team { workspace } = &place else { return None };
                self.team(workspace, cloud_id)?;
                (cloud_id.to_owned(), place)
            }
            Some((place, cloud_id)) => (cloud_id.to_owned(), place),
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
        if let Some(home) = self.saved.selected.get(&self.saved.account).cloned() {
            self.set_home(&made, Some(&home));
        }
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
    /// The account's own extension `own` and `workspace`'s `team` are one from
    /// now on, in the Library's folder, which follows both lines.
    pub fn keep_together(&mut self, workspace: &str, team: &str, own: &str) {
        let kept = self.saved.kept_together.entry(self.saved.account.clone()).or_default();
        kept.entry(workspace.into()).or_default().insert(team.into(), own.into());
    }
    pub fn keep_separate(&mut self, workspace: &str, team: &str) {
        let kept = self.saved.kept_together.get_mut(&self.saved.account);
        if let Some(kept) = kept.and_then(|kept| kept.get_mut(workspace)) {
            kept.remove(team);
        }
    }
    /// Every team's extension this account keeps together with its own:
    /// `(workspace, the team's id, its own)`.
    pub fn all_together(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        let all = self.saved.kept_together.get(&self.saved.account).into_iter().flatten();
        all.flat_map(|(workspace, kept)| {
            kept.iter().map(move |(team, own)| (workspace.as_str(), team.as_str(), own.as_str()))
        })
    }
    /// Those of `workspace`.
    pub fn together<'a>(&'a self, workspace: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        let all = self.all_together().filter(move |(of, ..)| *of == workspace);
        all.map(|(_, team, own)| (team, own))
    }
    /// The workspace `project` is shared in.
    pub fn set_workspace(&mut self, project: &str, workspace: &str) -> Result<()> {
        self.project_mut(project)?.workspace = Some(workspace.into());
        Ok(())
    }
    pub fn workspace(&self, project: &str) -> Option<&str> {
        self.saved.projects.get(project)?.workspace.as_deref()
    }
    /// What `project` calls the Library's extension `cloud_id`: its team's
    /// id where the two are kept together.
    pub fn called_in(&self, project: &str, cloud_id: String) -> String {
        let workspace = self.workspace(project);
        let mut kept = workspace.into_iter().flat_map(|workspace| self.together(workspace));
        match kept.find(|(_, own)| *own == cloud_id) {
            Some((team, _)) => team.into(),
            None => cloud_id,
        }
    }
    /// The Library folder that is what `workspace` calls `cloud_id`: one at home
    /// there (in none: any), or kept together with one of that id. Elsewhere
    /// the same id is another extension.
    pub fn library_folder(&self, workspace: Option<&str>, cloud_id: &str) -> Option<PathBuf> {
        let kept = workspace.and_then(|at| self.together(at).find(|(team, _)| *team == cloud_id));
        let cloud_id = match kept {
            Some((_, own)) => own,
            // A listing's id is the Store's own, wherever it is named.
            None if workspace.is_none_or(|at| self.home(cloud_id) == Some(at))
                || cloud_id.starts_with(STORE) => cloud_id,
            None => return None,
        };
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
    /// any other is one no extension folder can be named, and no other
    /// workspace's.
    pub fn state(&self, workspace: Option<&str>, cloud_id: &str, id: &str) -> String {
        match workspace {
            _ if self.library_folder(workspace, cloud_id).is_some() => id.to_owned(),
            Some(workspace) => format!("{id}_{cloud_id}_{workspace}"),
            None => format!("{id}_{cloud_id}"),
        }
    }

    /// Where `workspace`'s extension is on this Mac, or will be.
    pub fn shelf(&self, workspace: &str, cloud_id: &str, id: &str) -> Result<PathBuf> {
        let shelf = self.profile.join(TEAM).join(safe_owner(workspace)?);
        Ok(shelf.join(safe(cloud_id, id)?).join(id))
    }
    /// The shelf folder of `workspace`'s extension, for whoever fills it.
    pub fn put_team(&mut self, workspace: &str, cloud_id: &str, id: &str) -> Result<PathBuf> {
        let folder = self.shelf(workspace, cloud_id, id)?;
        let shelf = self.saved.shelves.entry(workspace.into()).or_default();
        shelf.insert(cloud_id.into(), id.into());
        Ok(folder)
    }
    /// The id an extension's folder has, whoever's it is, by its cloud id
    /// alone: enough to say its name, not to load it.
    pub fn id_of(&self, cloud_id: &str) -> Option<String> {
        let mut shelves = self.saved.shelves.values();
        let own = || {
            let mut kept = self.all_together().filter(|(_, team, _)| *team == cloud_id);
            let folder = self.library_folder(kept.next().map(|(workspace, ..)| workspace), cloud_id)?;
            Some(folder.file_name()?.to_str()?.to_owned())
        };
        let used = || self.saved.projects.values().flat_map(|p| p.uses.iter().flatten()).find(|(id, _)| *id == cloud_id);
        let team = shelves.find_map(|shelf| shelf.get(cloud_id)).cloned();
        team.or_else(own).or_else(|| used().map(|(_, id)| id.clone()))
    }
    /// What `workspace`'s extension is called.
    pub fn team(&self, workspace: &str, cloud_id: &str) -> Option<&str> {
        Some(self.saved.shelves.get(workspace)?.get(cloud_id)?)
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
        let project = self.project_mut(project)?;
        let apart = project.apart.remove(cloud_id);
        let copy = project.copies.entry(cloud_id.into()).or_insert_with(|| apart.unwrap_or_default());
        copy.id = id.into();
        copy.held = held.map(str::to_owned);
        copy.trusted = false;
        copy.arrivals += 1;
        Ok(folder)
    }
    /// The server says version `tree` of `project`'s copy holds no change a
    /// member hasn't accepted, or only this account's own. Taken only while
    /// the folder holds exactly those files; edits made here afterwards keep
    /// it. True when it was.
    pub fn trust_copy(&mut self, project: &str, cloud_id: &str, tree: ObjectId) -> Result<bool> {
        let trusted = self.keep_trust(project, cloud_id, tree)?;
        if trusted {
            self.note_arrival(project, cloud_id, tree, true)?;
        }
        Ok(trusted)
    }
    /// Version `tree` was put back in `project`'s copy, which was trusted.
    /// It is again, except for what was made from a version nobody accepted
    /// ([`crate::origin`]): putting one back accepts nothing.
    pub fn keep_trust(&mut self, project: &str, cloud_id: &str, tree: ObjectId) -> Result<bool> {
        let copies = self.copies(project)?;
        let Some(copy) = self.project_mut(project)?.copies.get_mut(cloud_id) else {
            return Ok(false);
        };
        let folder = copies.join(cloud_id).join(&copy.id);
        copy.trusted = tree_of(&read_folder(&folder)?)? == tree;
        Ok(copy.trusted)
    }
    /// Version `tree` of `project`'s copy came here, in its folder or not
    /// yet. `accepted`: with nothing nobody has accepted. Put back later, it
    /// is still that.
    pub fn note_arrival(&mut self, project: &str, cloud_id: &str, tree: ObjectId, accepted: bool) -> Result<()> {
        let project = self.project_mut(project)?;
        let copy = match project.copies.get_mut(cloud_id) {
            Some(copy) => copy,
            None => project.apart.entry(cloud_id.into()).or_default(),
        };
        let tree = tree.to_string();
        if accepted {
            copy.unaccepted.remove(&tree);
            copy.accepted.insert(tree);
        } else if !copy.accepted.contains(&tree) {
            copy.unaccepted.insert(tree);
        }
        Ok(())
    }
    /// `project` stops loading its own copy; the folder is the caller's to
    /// remove. Another branch may still have a version of it, which is then
    /// what it was.
    pub fn end_copy(&mut self, project: &str, cloud_id: &str) {
        if let Some(project) = self.saved.projects.get_mut(project)
            && let Some(copy) = project.copies.remove(cloud_id)
            && !(copy.accepted.is_empty() && copy.unaccepted.is_empty())
        {
            project.apart.insert(cloud_id.into(), copy);
        }
    }
    /// Somebody here let go of version `tree`, which the cloud holds on
    /// `branch`: whether it is on this Mac yet or not.
    pub fn note_let_go(&mut self, project: &str, branch: &str, cloud_id: &str, tree: ObjectId) -> Result<()> {
        let on = self.project_mut(project)?.let_go.entry(branch.into()).or_default();
        on.insert(cloud_id.into(), tree.to_string());
        Ok(())
    }
    pub fn was_let_go(&self, project: &str, branch: &str, cloud_id: &str, tree: ObjectId) -> bool {
        let on = self.saved.projects.get(project).and_then(|project| project.let_go.get(branch));
        on.and_then(|on| on.get(cloud_id)).is_some_and(|gone| *gone == tree.to_string())
    }
    /// The cloud holds `held` on `branch` now, by cloud id and tree: what was
    /// let go of before that is over.
    pub fn held_there(&mut self, project: &str, branch: &str, held: &[(&str, ObjectId)]) {
        let Some(project) = self.saved.projects.get_mut(project) else { return };
        if let Some(on) = project.let_go.get_mut(branch) {
            on.retain(|gone, tree| held.iter().any(|(id, held)| id == gone && held.to_string() == *tree));
            if on.is_empty() {
                project.let_go.remove(branch);
            }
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
        made.workspace = known.workspace;
        made.copies = known.copies;
        Ok(())
    }
    pub fn copy(&self, project: &str, cloud_id: &str) -> Option<&Copy> {
        self.saved.projects.get(project)?.copies.get(cloud_id)
    }
    /// The same, also for one it doesn't load now.
    pub fn known_copy(&self, project: &str, cloud_id: &str) -> Option<&Copy> {
        let project = self.saved.projects.get(project)?;
        project.copies.get(cloud_id).or_else(|| project.apart.get(cloud_id))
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
                let folder = self.library_folder(self.workspace(project), cloud_id)?;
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
        let workspace = known.workspace.as_deref();
        let team = known.uses.iter().flatten().filter_map(|(cloud_id, _)| {
            let (at, id) = (workspace?, self.team(workspace?, cloud_id)?);
            if known.copies.contains_key(cloud_id)
                || self.library_folder(workspace, cloud_id).is_some()
            {
                return None;
            }
            let folder = self.shelf(at, cloud_id, id).ok()?;
            let place = Place::Team { workspace: at.into() };
            Some((cloud_id, id, folder, place, false))
        });
        let copies = known.copies.iter().filter_map(|(cloud_id, copy)| {
            let folder = self.copies(project).ok()?.join(cloud_id).join(&copy.id);
            let place = Place::Project {
                project: project.into(),
            };
            Some((cloud_id, copy.id.as_str(), folder, place, !copy.trusted))
        });
        team.chain(copies)
            .filter(|(_, _, folder, ..)| folder.is_dir())
            .map(|(cloud_id, id, folder, place, sandboxed)| Outside {
                id: id.to_owned(),
                cloud_id: cloud_id.clone(),
                state: self.state(workspace, cloud_id, id),
                folder,
                place,
                sandboxed,
            })
            .collect()
    }

    /// Whether `cloud_id` came inside `project`'s file, and is unpacked while
    /// it is open.
    pub fn came_inside(&self, project: &str, cloud_id: &str) -> bool {
        self.saved.projects.get(project).is_some_and(|known| known.brought.values().any(|id| id == cloud_id))
    }
    /// `project`'s own copies by cloud id, those without their files too.
    pub fn own_copies(&self, project: &str) -> impl Iterator<Item = (&str, &Copy)> {
        let copies = self.saved.projects.get(project).into_iter().flat_map(|project| &project.copies);
        copies.map(|(cloud_id, copy)| (cloud_id.as_str(), copy))
    }
    /// The ids of those whose version isn't on this Mac. Nothing else loads
    /// in their place.
    pub fn away(&self, project: &str) -> BTreeSet<String> {
        let Ok(copies) = self.copies(project) else {
            return BTreeSet::new();
        };
        let away = self.own_copies(project).filter(|(cloud_id, copy)| !copies.join(cloud_id).join(&copy.id).is_dir());
        away.map(|(_, copy)| copy.id.clone()).collect()
    }

    /// What `workspace` said of the versions of the extensions its answer
    /// covers, by cloud id; what is known of others, and of any other
    /// workspace's, stays. True when that is news.
    pub fn note_blocked(&mut self, workspace: &str, blocked: BTreeMap<String, Blocks>) -> bool {
        let before = self.saved.blocked_in.clone();
        let all = self.saved.blocked_in.entry(workspace.into()).or_default();
        for (cloud_id, now) in blocked {
            if now == Blocks::default() {
                all.remove(&cloud_id);
            } else {
                all.insert(cloud_id, now);
            }
        }
        if all.is_empty() {
            self.saved.blocked_in.remove(workspace);
        }
        self.saved.blocked_in != before
    }
    /// What was said of the versions of the extension in `folder`, by each
    /// workspace whose it is. A tree one of them blocked is blocked under any
    /// id there, as the cloud has it.
    pub(crate) fn blocks(&self, found: &Found) -> Vec<(String, Blocks)> {
        let mut names = vec![];
        match &found.place {
            Place::Library => {
                let kept = self.all_together().filter(|(.., own)| *own == found.cloud_id);
                names.extend(kept.map(|(workspace, team, _)| (workspace, team)));
                names.extend(self.home(&found.cloud_id).map(|home| (home, found.cloud_id.as_str())));
            }
            Place::Team { workspace } => names.push((workspace, &found.cloud_id)),
            Place::Project { project } => {
                let at = self.workspace(project).or(self.own_workspace());
                names.extend(at.map(|at| (at, found.cloud_id.as_str())));
            }
        }
        (names.into_iter())
            .filter_map(|(workspace, cloud_id)| {
                let all = self.saved.blocked_in.get(workspace)?;
                let cleared = all.get(cloud_id).map(|own| own.cleared.clone()).unwrap_or_default();
                let versions = all.values().flat_map(|blocks| blocks.versions.clone()).collect();
                Some((workspace.to_owned(), Blocks { versions, cleared }))
            })
            .filter(|(_, blocks)| !blocks.versions.is_empty())
            .collect()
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
            && let Some(kept) = self.saved.kept_together.get_mut(&account)
        {
            for own in kept.values_mut().flat_map(BTreeMap::values_mut).filter(|own| **own == before) {
                *own = cloud_id.into();
            }
        }
        Ok(())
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
        Ok(self.profile.join(PROJECT).join(safe_owner(project)?))
    }
    fn project_mut(&mut self, project: &str) -> Result<&mut Project> {
        safe_owner(project)?;
        Ok(self.saved.projects.entry(project.into()).or_default())
    }
}

/// The prefix of a Store listing's cloud id.
pub const STORE: &str = "store:";
fn store_id(marker: &Value) -> Option<String> {
    let repo = marker["repoId"].as_str().filter(|repo| !repo.is_empty())?;
    Some(format!("{STORE}{repo}"))
}
/// The key of a folder outside the Library, whatever its files say. A team's
/// has a part more than a project's: a project can't be called its workspace.
pub(crate) fn outside_key(folder: &Path, id: &str) -> Option<String> {
    Some(match outside(folder)? {
        (Place::Team { workspace }, cloud_id) => format!("team.{workspace}.{cloud_id}~{id}"),
        (Place::Project { project }, cloud_id) => format!("{project}.{cloud_id}~{id}"),
        (Place::Library, _) => return None,
    })
}
/// The place and cloud id of a folder that is outside the Library, by where
/// it is.
pub(crate) fn outside(folder: &Path) -> Option<(Place, &str)> {
    let name = |path: &'_ Path| -> Option<String> { Some(path.file_name()?.to_str()?.into()) };
    let shelf = folder.parent()?;
    let cloud_id = shelf.file_name()?.to_str().filter(|c| cloud_id_ok(c))?;
    let above = shelf.parent()?;
    let owner = name(above).filter(|owner| safe_owner(owner).is_ok())?;
    let place = match name(above.parent()?)?.as_str() {
        TEAM => Place::Team { workspace: owner },
        PROJECT => Place::Project { project: owner },
        _ => return None,
    };
    Some((place, cloud_id))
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
/// A project's or a workspace's id, as one path part.
fn safe_owner(owner: &str) -> Result<&str> {
    let ok = (1..=120).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(owner)
    } else {
        Err(fail("an id that can't be a folder"))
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
    [TEAM, PROJECT]
        .iter()
        .flat_map(|place| inside(&profile.join(place)))
        .flat_map(|owner| inside(&owner))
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
    use crate::{Author, History, LineChange};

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
        let rig = change(profile, |r| r.put_team(WORKSPACE, RIG, "rig"));
        write(&rig, "team's");
        change(profile, |r| {
            r.set_workspace("p1", WORKSPACE)?;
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
        assert_eq!(registry.library_folder(None, &id), Some(halo));
        assert_eq!(registry.state(None, &id, "halo"), "halo");
    }

    #[test]
    fn a_new_extension_is_at_home_where_the_person_works() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let made = |id: &str| {
            let folder = profile.join("extensions").join(id);
            write(&folder, id);
            folder
        };
        let home = |folder: &Path| {
            let registry = Registry::read(profile).unwrap();
            registry.home(&registry.find(folder).unwrap().cloud_id).map(str::to_owned)
        };
        change(profile, |r| Ok((r.sign_in("sam"), r.set_own_workspace("own"))));
        // Never looked at before the person went elsewhere: made here all the
        // same.
        let glow = made("glow");
        change(profile, |r| r.select("studio"));
        assert_eq!(home(&glow).as_deref(), Some("own"));
        let rig = made("rig");
        change(profile, |r| r.record(&rig));
        change(profile, |r| r.select("own"));
        let beam = made("beam");
        let id = change(profile, |r| r.record(&beam)).unwrap();
        assert_eq!((home(&rig).as_deref(), home(&beam).as_deref()), (Some("studio"), Some("own")));
        // Moved, kept on this Mac alone, and back.
        for to in [Some("studio"), None, Some("own")] {
            change(profile, |r| Ok(r.set_home(&id, to)));
            assert_eq!(home(&beam).as_deref(), to);
        }
        // A project of a workspace loads the one that is at home there.
        let registry = Registry::read(profile).unwrap();
        let rig_id = registry.find(&rig).unwrap().cloud_id;
        assert_eq!(registry.library_folder(Some("studio"), &rig_id), Some(rig.clone()));
        assert_eq!(registry.library_folder(Some("own"), &rig_id), None);
        // Another account here has homes of its own.
        change(profile, |r| Ok(r.sign_in("ada")));
        assert_eq!(Registry::read(profile).unwrap().home(&rig_id), None);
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
            let shelf = r.put_team("studio", TEAMS, "glow")?;
            write(&shelf, "one");
            for (project, workspace) in [("show", "studio"), ("home", "sam")] {
                r.set_uses(project, [(TEAMS.into(), "glow".into())].into())?;
                r.set_workspace(project, workspace)?;
            }
            Ok(())
        });
        assert_eq!(Registry::read(profile).unwrap().outside("show").len(), 1);
        change(profile, |r| Ok(r.keep_together("studio", TEAMS, &own)));
        let registry = Registry::read(profile).unwrap();
        assert_eq!(registry.library_folder(Some("studio"), TEAMS), Some(glow.clone()));
        assert_eq!(registry.outside("show"), []);
        assert_eq!(registry.called_in("show", own.clone()), TEAMS);
        assert_eq!(registry.called_in("home", own.clone()), own);
        assert_eq!(registry.together("other").count(), 0);
        // Blocked by the team, it is blocked in the Library too.
        let tree = tree_of(&read_folder(&glow).unwrap()).unwrap().to_string();
        change(profile, |r| Ok(assert!(r.note_blocked("studio", [(TEAMS.into(), blocks(&[&tree], &[]))].into()))));
        assert!(Registry::read(profile).unwrap().is_blocked(&glow));
        // Another account on this Mac never chose it.
        change(profile, |r| Ok(r.sign_in("ada")));
        assert_eq!(Registry::read(profile).unwrap().library_folder(Some("studio"), TEAMS), None);
        change(profile, |r| {
            r.sign_in("sam");
            Ok(r.keep_separate("studio", TEAMS))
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
        assert_eq!(registry.library_folder(None, "store:r1"), Some(glow));
        // What was there before is not the Store's extension.
        assert_eq!(registry.library_folder(None, &local), None);
        assert_eq!(registry.state(None, &local, "glow"), format!("glow_{local}"));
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
            r.set_workspace("p1", "mine")?;
            r.set_own_workspace("mine");
            r.put_team("mine", &rig, "rig")?;
            r.put_team("mine", &studio, "glow")
        });
        write(&shelf, "studio");
        let registry = Registry::read(profile).unwrap();
        let [found] = &registry.outside("p1")[..] else {
            panic!()
        };
        assert_eq!(found.folder, shelf);
        assert_eq!(found.state, format!("glow_{studio}_mine"));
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
                format!("team.mine.{studio}~glow"),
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
            r.set_workspace("p1", "studio")?;
            Ok(r.note_blocked("studio", [(id.clone(), blocks(&[&tree.to_string()], &[]))].into()))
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
        let id = change(profile, |r| {
            r.set_own_workspace("studio");
            r.record(&glow)
        });
        let id = id.unwrap();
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
            change(profile, |r| Ok(r.note_blocked("studio", [(id.clone(), blocks(versions, cleared))].into())))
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

    /// Another workspace can call something of its own by any id it has seen.
    #[test]
    fn an_id_means_something_only_with_its_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let mine = profile.join("extensions/glow");
        write(&mine, "mine");
        let id = change(profile, |r| {
            r.sign_in("sam");
            r.set_own_workspace("sams");
            r.record(&mine)
        });
        let id = id.unwrap();
        let shelves = ["studio", "other"].map(|workspace| {
            let shelf = change(profile, |r| {
                r.set_uses(workspace, [(id.clone(), "glow".into())].into())?;
                r.set_workspace(workspace, workspace)?;
                r.put_team(workspace, &id, "glow")
            });
            write(&shelf, workspace);
            shelf
        });
        change(profile, |r| {
            r.set_uses("own", [(id.clone(), "glow".into())].into())?;
            r.set_workspace("own", "sams")
        });
        let registry = Registry::read(profile).unwrap();
        for (workspace, shelf) in ["studio", "other"].iter().zip(&shelves) {
            let [found] = &registry.outside(workspace)[..] else { panic!() };
            assert_eq!(found.folder, *shelf);
            assert_eq!(found.state, format!("glow_{id}_{workspace}"));
            assert!(registry.needs(workspace).is_empty());
            assert_eq!(registry.library_folder(Some(workspace), &id), None);
        }
        assert_ne!(crate::key(&shelves[0], "glow"), crate::key(&shelves[1], "glow"));
        assert_eq!(registry.outside("own"), []);
        assert_eq!(registry.needs("own"), ["glow".to_owned()].into());
        // What one says of its versions says nothing of another's.
        let tree = |folder: &Path| tree_of(&read_folder(folder).unwrap()).unwrap().to_string();
        change(profile, |r| Ok(r.note_blocked("studio", [(id.clone(), blocks(&[&tree(&shelves[0])], &[]))].into())));
        change(profile, |r| Ok(r.note_blocked("other", [(id.clone(), Blocks::default())].into())));
        let registry = Registry::read(profile).unwrap();
        assert!(registry.is_blocked(&shelves[0]));
        write(&shelves[1], "studio");
        write(&mine, "studio");
        assert!(!registry.is_blocked(&shelves[1]) && !registry.is_blocked(&mine));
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
        assert!(registry.put_team("w", &id, "..").is_err());
    }
}
