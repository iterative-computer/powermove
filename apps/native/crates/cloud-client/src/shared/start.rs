//! How a project becomes a shared one, and how a file of one that is shared
//! already finds it again on another Mac.
use super::{
    Link, Loaded, Pull, Pulled, Shared,
    media::{Places, here, named, point},
    together::{self, Joined},
};
use crate::{
    Error, Result,
    person::Action,
    transfer::{fetch_objects, send_objects},
    wire::{
        ExtensionCloudId, ExtensionId, Sha1, Uuid,
        people::{FoundProject, Project},
        sync::{BranchAt, LineMove, Newest, Restart},
    },
};
use pm_ext_history::{Author, Choices, HELD, ObjectId, registry};
use pm_model::{
    Value,
    container::{ReadOptions, read_container},
    json::{parse_bytes, to_canonical_string},
    shared_tree,
};
use pm_project_history::{ProjectHistory, SavedFile, Sidecar};
use sha2::Digest as _;
use std::{
    fs,
    io::Write as _,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

/// A shared project an open file belongs to, with whose it is.
#[derive(Clone, Debug)]
pub struct Found {
    pub project: FoundProject,
    /// The shared version that is exactly this file, if one is: opening it
    /// there changes nothing here.
    pub same: Option<ObjectId>,
}

/// The file to open for a shared project that may not be on this Mac yet: a
/// teammate's, or one the person was invited to. It is the one this Mac has,
/// or a new one in `folder` that [`Shared::receive`] fills. Until that is
/// done the project says it is still arriving ([`super::State::arriving`]),
/// also after a quit.
pub fn receive(profile: &Path, project: &Project, folder: &Path) -> Result<PathBuf> {
    let history = ProjectHistory::open(profile, &project.document_id)?;
    let known = history.sidecar()?;
    if let Some(file) = known.file.filter(|file| holds(&file.path, &project.document_id)) {
        return Ok(file.path);
    }
    let document = match history.head()? {
        // Its file is gone, and what it held isn't.
        Some(head) => {
            let files = history.files(head)?;
            let mut document = shared_tree::join(&files, &Value::Null).map_err(here)?;
            let places = Places::look(profile, &history, &document)?;
            let there = named(&files)?.into_keys().filter_map(|x| Some((x.clone(), places.own(&x)?)));
            point(&mut document, &files, &there.collect(), profile, history.id())?;
            if let Some(members) = document.as_object_mut() {
                members.insert("id", Value::from(history.id()));
            }
            document
        }
        None => {
            history.update_sidecar(|sidecar| link_to(sidecar, project))?;
            let empty = serde_json::json!({
                "id": project.document_id, "name": project.name, "compId": "main",
                "compName": "Main", "w": 1920, "h": 1080, "fps": 30, "dur": 10, "bg": "#000000",
                "layers": [], "assets": {}, "comps": {},
            });
            parse_bytes(empty.to_string().as_bytes()).map_err(here)?
        }
    };
    let bytes = to_canonical_string(&document).into_bytes();
    let (path, about) = new_file(folder, &project.name, &bytes).map_err(here)?;
    let file = SavedFile {
        path: path.clone(),
        sha256: sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect(),
        device: about.dev(),
        inode: about.ino(),
    };
    history.update_sidecar(|sidecar| sidecar.file = Some(file))?;
    Ok(path)
}
/// Writes a project file called after `name`, never over another.
fn new_file(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<(PathBuf, fs::Metadata)> {
    // The name is somebody else's.
    let name: String = (name.chars())
        .map(|c| if c.is_control() || "/\\:".contains(c) { ' ' } else { c })
        .take(80)
        .collect();
    let name = Some(name.trim().trim_start_matches('.').trim()).filter(|name| !name.is_empty());
    let name = name.unwrap_or("Untitled");
    fs::create_dir_all(folder)?;
    for n in 1.. {
        let numbered = if n == 1 { String::new() } else { format!(" {n}") };
        let path = folder.join(format!("{name}{numbered}.pmv"));
        match fs::File::create_new(&path) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
                return match written.and_then(|()| file.metadata()) {
                    Ok(about) => Ok((path, about)),
                    Err(error) => {
                        let _ = fs::remove_file(&path);
                        Err(error)
                    }
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("some number is free")
}
/// Whether the project file at `path` is still the project `id`.
fn holds(path: &Path, id: &str) -> bool {
    let read = |file| read_container(&file, ReadOptions { verify_media: false }).ok();
    let document = fs::File::open(path).ok().and_then(read).map(|read| read.document);
    let project = document.as_ref().map(|d| d.get("proj").unwrap_or(d));
    project.and_then(|project| project.get("id")?.as_str()) == Some(id)
}
fn link_to(sidecar: &mut Sidecar, project: &Project) {
    sidecar.cloud_project = Some(project.id.to_string());
    sidecar.workspace = Some(project.workspace.id.to_string());
}
/// An extension the project loads from now on.
pub(super) struct Instead {
    copy: Loaded,
    /// In place of this copy of the project's own.
    of: Option<String>,
}

impl Shared<'_> {
    /// The workspace's project for this one, new in it until it is pushed.
    pub(super) fn start_sharing(&self, workspace: &Uuid) -> Result<()> {
        let open = self.mac.open().map_err(Error::Here)?;
        let name = open.project.get("name").and_then(|name| name.as_str()).unwrap_or("Untitled");
        // Never a second one for a project that is there already.
        let found = self.transfer.ask(|_| self.cloud.find_projects(self.id()))?;
        if !found.is_empty() {
            return Err(Error::Here(
                "This project is shared already. Open the shared one, or make a copy.".into(),
            ));
        }
        let made = self.transfer.ask(|_| self.cloud.create_project(workspace, self.id(), name))?;
        self.connect(&made)
    }
    /// Remembers where the project is in the cloud, and makes the newest
    /// version name the originals it links to: until now they were nobody's
    /// business but this Mac's.
    fn connect(&self, project: &Project) -> Result<()> {
        self.history.update_sidecar(|sidecar| link_to(sidecar, project))?;
        self.mac.write().map_err(Error::Here)?;
        self.mac.save_again().map_err(Error::Here)?;
        Ok(())
    }
    /// Brings `project` into the file [`receive`] had opened, as a pull does:
    /// all of it or nothing. The same again goes on with one that stopped.
    pub fn receive(&self, project: &Project, pull: Pull<'_>) -> Result<Pulled> {
        match self.link()? {
            Some(link) if link.project != project.id => {
                return Err(Error::Here("This project is connected already.".into()));
            }
            Some(_) => {}
            None => self.follow(project)?,
        }
        self.pull(pull)
    }
    /// Whether this is only the place for a project that is on its way.
    pub(super) fn arriving(&self) -> Result<bool> {
        Ok(self.history.arriving()?)
    }
    /// The shared projects this file belongs to, for one this Mac has no
    /// record of having shared. An id is no secret: show `project`'s
    /// workspace and owners before [`Shared::reconnect`].
    pub fn find(&self) -> Result<Vec<Found>> {
        if self.link()?.is_some() {
            return Ok(vec![]);
        }
        let found = self.transfer.ask(|_| self.cloud.find_projects(self.id()))?;
        let mut out = vec![];
        for project in found {
            let link = Link {
                project: project.project.id.clone(),
                workspace: project.project.workspace.id.clone(),
            };
            let same = self.same(&link)?;
            out.push(Found { project, same });
        }
        Ok(out)
    }
    /// The newest shared version whose files are the newest version's here.
    fn same(&self, link: &Link) -> Result<Option<ObjectId>> {
        let refs = self.transfer.ask(|_| self.cloud.refs(&link.project))?;
        let (Some(cloud), Some(head)) = (refs.project, self.history.head()?) else {
            return Ok(None);
        };
        self.fetch_project(link, cloud.commit.0)?;
        Ok(self.history.same_files(head, cloud.commit.0)?)
    }
    /// Makes this file the shared project's; [`Shared::pull`] then brings what
    /// is newer. One that is no shared version becomes the newest one: what it
    /// held stays in its history here, and in Undo.
    pub fn reconnect(&self, found: &Found) -> Result<()> {
        self.follow(&found.project.project)
    }
    fn follow(&self, project: &Project) -> Result<()> {
        if self.link()?.is_some() {
            return Err(Error::Here("This project is connected already.".into()));
        }
        let link = Link {
            project: project.id.clone(),
            workspace: project.workspace.id.clone(),
        };
        self.mac.save().map_err(Error::Here)?;
        let refs = self.transfer.ask(|_| self.cloud.refs(&link.project))?;
        let Some(cloud) = refs.project.map(|project| project.commit.0) else {
            return self.connect(project);
        };
        self.fetch_project(&link, cloud)?;
        let head = self.history.head()?.ok_or(pm_project_history::Error::Storage)?;
        let shared = match self.history.same_files(head, cloud)? {
            Some(same) => same,
            None => {
                self.open_shared(&link, head, cloud)?;
                cloud
            }
        };
        // The document is that version already: a crash before this finds it
        // the same next time.
        self.history.follow_shared(shared)?;
        self.connect(project)
    }
    /// The file came, and the pull that brought it was left out before it had
    /// a history here: it is found again, as on a Mac that never shared it.
    pub(super) fn find_again(&self, link: &Link) -> Result<()> {
        let project = self.transfer.ask(|_| self.cloud.project(&link.project))?;
        self.history.update_sidecar(|sidecar| sidecar.cloud_project = None)?;
        self.mac.save().map_err(Error::Here)?;
        self.mac.save_again().map_err(Error::Here)?;
        self.follow(&project)
    }
    /// Everything of the shared history up to `commit`, checked.
    pub(super) fn fetch_project(&self, link: &Link, commit: ObjectId) -> Result<()> {
        if self.history.lacks(&[commit])?.is_empty() {
            for known in [self.history.cloud_head()?, self.history.head()?].into_iter().flatten() {
                if known == commit
                    || self.history.merge_base(known, commit).is_ok_and(|base| base == Some(commit))
                {
                    return Ok(());
                }
            }
            // Nothing here is built on it: a try that was cut off may have
            // left a part of it.
            if self.history.received(commit).is_ok() {
                return Ok(());
            }
        }
        let have: Vec<_> = self.history.cloud_head()?.into_iter().collect();
        fetch_objects(
            self.cloud,
            (&link.project).into(),
            &[commit],
            &have,
            &|ids| Ok(self.history.lacks(ids)?),
            &mut |frames| Ok(self.history.receive(frames)?),
            self.transfer,
        )?;
        self.history.received(commit)?;
        Ok(())
    }

    /// Gives the workspace a copy of an extension that is at home elsewhere:
    /// another one from here on.
    pub(super) fn copy_to_team(
        &self,
        link: &Link,
        loaded: &Loaded,
        together: bool,
    ) -> Result<Instead> {
        let cloud_id = registry::new_id()?;
        let joined = Joined {
            own: together::cloud_id(loaded)?,
            together,
        };
        let team = ExtensionCloudId::new(&cloud_id).ok_or(Error::Unexpected)?;
        self.set_joined(&team, Some(joined))?;
        let shelf = self.change_registry(|registry| {
            registry.put_team(link.workspace.as_str(), &cloud_id, &loaded.id)
        })?;
        let copy = Loaded {
            key: pm_ext_history::key(&shelf, &loaded.id),
            cloud_id,
            folder: shelf,
            ..loaded.clone()
        };
        self.start_line(loaded, &copy.key)?;
        self.fill(&copy, HELD, &self.author())?;
        Ok(Instead { copy, of: None })
    }
    /// Makes an extension of another library, or this project's copy of one,
    /// an extension this project alone has.
    pub(super) fn hold_here(&self, loaded: &Loaded) -> Result<Instead> {
        let cloud_id = registry::new_id()?;
        let id = ExtensionCloudId::new(&cloud_id).ok_or(Error::Unexpected)?;
        let name = ExtensionId::new(&loaded.id).ok_or(Error::Unexpected)?;
        let before = self.registry()?.copy(self.id(), &loaded.cloud_id).map(|copy| copy.trusted);
        self.change_registry(|registry| {
            registry.put_copy(self.id(), &cloud_id, &loaded.id, None)
        })?;
        let copy = Loaded {
            tree: loaded.tree,
            ..self.own_copy(&id, &name)?
        };
        self.start_line(loaded, &copy.key)?;
        self.fill(&copy, HELD, &self.author())?;
        if before != Some(false) {
            self.change_registry(|registry| {
                registry.trust_copy(self.id(), &cloud_id, loaded.tree)
            })?;
        }
        Ok(Instead { copy, of: Some(loaded.cloud_id.clone()) })
    }
    /// Has the shared history start again from its newest version. What came
    /// before can't be read by anyone from then on, and the cloud deletes it
    /// after a while; `lines` are the extensions whose past goes with it. An
    /// owner's to do, who signs for it.
    pub fn start_again(&self, lines: &[ExtensionCloudId]) -> Result<Pulled> {
        let link = self.linked()?;
        let refs = self.refs(&link)?;
        let uses = self.save(&refs)?;
        if !self.history.branch()?.is_main() {
            return Err(Error::Here("Switch to Main first. That is what everyone starts from.".into()));
        }
        let from = refs.project.as_ref().map(|project| project.commit);
        let Some(from) = from.filter(|from| self.history.head().ok() == Some(Some(from.0))) else {
            return Err(Error::Here("Push and pull first, so that this is the newest version.".into()));
        };
        // As this Mac last saw them, which is what the person was shown.
        let shown = (self.history.branches()?.into_iter())
            .filter_map(|b| Some(BranchAt { id: Uuid::new(b.id.as_str())?, commit: Sha1(b.cloud?) }))
            .collect();
        let history = self.extensions();
        let mut moves = vec![];
        for id in lines {
            let line = refs.extensions.iter().find(|line| line.id == *id);
            let loaded = uses.loaded.iter().find(|x| x.cloud_id == id.as_str());
            let (Some(line), Some(loaded)) = (line, loaded) else {
                return Err(Error::Here("The project doesn’t use this extension any more.".into()));
            };
            self.fetch_line(&link, &loaded.key, line.commit.0)?;
            let to = history.restart_line(&loaded.key, link.workspace.as_str(), line.tree.0)?;
            let load = |id| Ok(history.object(&loaded.key, id)?);
            send_objects(self.cloud, (&link.project).into(), &[to], &load, self.transfer)?;
            moves.push(LineMove {
                id: id.clone(),
                extension_id: line.extension_id.clone(),
                from: Some(line.commit),
                to: Sha1(to),
            });
        }
        let to = self.history.restart_from(from.0, &self.author(), "Started again")?;
        let load = |id| Ok(self.history.object(id)?);
        send_objects(self.cloud, (&link.project).into(), &[to], &load, self.transfer)?;
        let restart = Restart {
            from,
            to: Sha1(to),
            extensions: moves,
            branches: shown,
        };
        let action = Action::StartHistoryAgain {
            project: link.project.clone(),
            from,
            to: restart.to,
            lines: restart.extensions.clone(),
            branches: restart.branches.clone(),
        };
        let yes = self.signed(&action, "start this project’s history again")?;
        self.cloud.restart(&link.project, &restart, yes).map_err(|error| match error {
            Error::Refused(no) if no.code == "changed" => {
                Error::Here("Somebody changed this project meanwhile. Look at it again first.".into())
            }
            error => error,
        })?;
        self.pull(Pull { answers: &super::Answers::default() })
    }
    /// Has the history `key` hold the files `loaded` has now.
    fn start_line(&self, loaded: &Loaded, key: &str) -> Result<()> {
        let history = self.extensions();
        let objects = history.objects_in(&loaded.key, &[loaded.tree])?;
        let frames = history.frames(&loaded.key, &objects)?;
        let held = history.lock()?;
        history.follow_tree(&held, key, HELD, &frames, loaded.tree, None)?;
        Ok(())
    }
    /// This project loads the library's extension of the same name in place
    /// of the one here, which stays as it is.
    pub(super) fn use_library(
        &self,
        link: &Link,
        existing: &ExtensionCloudId,
        newest: &Newest,
        loaded: &Loaded,
    ) -> Result<()> {
        let shelf = self.change_registry(|registry| {
            registry.put_team(link.workspace.as_str(), existing.as_str(), &loaded.id)
        })?;
        let copy = Loaded {
            cloud_id: existing.to_string(),
            key: pm_ext_history::key(&shelf, &loaded.id),
            folder: shelf,
            tree: newest.tree.0,
            ..loaded.clone()
        };
        self.fetch_line(link, &copy.key, newest.commit.0)?;
        self.fill(&copy, link.workspace.as_str(), &self.author())?;
        self.use_instead(link, &[Instead { copy, of: None }])
    }
    fn fill(&self, copy: &Loaded, line: &str, by: &Author) -> Result<()> {
        let taken = self.take_line(copy, line, copy.tree, by, &Choices::default());
        match taken {
            Ok(None) => Ok(()),
            Err(super::Stop::Failed(error)) => Err(error),
            _ => Err(Error::Here("The extension’s folder has other files in it.".into())),
        }
    }
    /// The project loads these from now on, and what it uses means what it
    /// does in `link`'s workspace. One write: with only a part of it done,
    /// the others would mean nothing.
    pub(super) fn use_instead(&self, link: &Link, all: &[Instead]) -> Result<()> {
        self.change_registry(|registry| {
            registry.set_workspace(self.id(), link.workspace.as_str())?;
            if all.is_empty() {
                return Ok(());
            }
            let mut uses = registry.uses(self.id()).cloned().unwrap_or_default();
            for Instead { copy, of } in all {
                // In place of any other of its name: a project loads one.
                uses.retain(|_, id| *id != copy.id);
                uses.insert(copy.cloud_id.clone(), copy.id.clone());
                if let Some(of) = of {
                    registry.end_copy(self.id(), of);
                }
            }
            registry.set_uses(self.id(), uses)
        })
    }
}
