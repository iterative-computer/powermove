//! Rendering a version of a project for someone who asked, on this Mac. What
//! the request locked is set out as a profile of its own, with that version
//! and nothing else in it: the person's own project, extensions and media
//! are never in the picture, and theirs go on as they were.
use pm_environment::here;
use super::{
    Shared,
    lock::{Lock, canonical},
    media::{self, Kind, Places, named},
    small,
};
use crate::{
    Cloud, Error, FileError, Problem, Result,
    person::{Action, NoYes, Person},
    transfer::{Fetched, Outgoing, Phase, Source, Transfer, Wanted, fetch_files, fetch_objects, send_files},
    wire::{
        ExtensionCloudId, ExtensionId, Sha256, Uuid,
        people::Project,
        renders::{AskRender, RenderDetail, RenderPeople, RenderRequest, RenderState, Running, asked},
        sync::Guests,
    },
};
use pm_ext_history::{HELD, History, registry::Registry};
use pm_model::{
    Value,
    json::{Map, to_canonical_string},
    shared_tree,
};
use pm_project_history::{BranchId, ProjectHistory};
use pm_protocol::priority::ExportSettings;
use sha2::Digest;
use std::{
    collections::BTreeMap,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

/// A version's project as the file that opens it. A version keeps every
/// composition apart; a file has the open one's layers and size on top.
pub fn project_file(project: Value, fonts: Value) -> String {
    let mut whole = Map::new();
    whole.insert("proj", pm_model::canonical::realize_project(project));
    whole.insert("fonts", fonts);
    to_canonical_string(&Value::from(whole))
}
/// What asking came to.
#[derive(Clone, Debug)]
pub enum Asking {
    Asked(Box<RenderRequest>),
    /// There are edits or extension changes they don't have.
    PushFirst,
}
/// Who can be asked to render the newest version on `branch`: nobody while
/// only this Mac has it.
pub fn render_people(cloud: &Cloud, project: &Uuid, branch: &BranchId) -> Result<RenderPeople> {
    match cloud.render_people(project, Uuid::new(branch.as_str()).as_ref()) {
        Err(Error::Refused(no)) if !branch.is_main() && matches!(&*no.code, "branch_removed" | "not_found") => {
            Ok(RenderPeople { commit: None, people: vec![], absent: vec![] })
        }
        people => people,
    }
}
impl Shared<'_> {
    /// Asks `to`, someone in the project, to render composition `comp` just
    /// as this Mac shows it now. `id` is the caller's to make and to use
    /// again after an answer that got lost.
    pub fn ask_render(
        &self,
        id: &Uuid,
        to: &str,
        comp: &str,
        settings: &ExportSettings,
    ) -> Result<Asking> {
        let settings = asked(settings)
            .ok_or_else(|| Error::Here("Only one video file can be asked for.".into()))?;
        let (link, refs) = self.refs()?;
        let uses = self.save(&refs)?;
        let head = self.history.head()?;
        let Some(commit) = (refs.project.map(|project| project.commit))
            .filter(|commit| head == Some(commit.0) && uses.joining.is_empty())
        else {
            return Ok(Asking::PushFirst);
        };
        let mut extensions = vec![];
        for loaded in &uses.loaded {
            let Some(id) = ExtensionCloudId::new(&loaded.cloud_id) else {
                continue;
            };
            extensions.push(Running::Version {
                id,
                extension_id: ExtensionId::new(&loaded.id).ok_or(Error::Unexpected)?,
                tree: loaded.tree.into(),
                guests: Guests::default(),
                blocked: false,
            });
        }
        for store in Lock::of(&uses.lock)?.store() {
            let name = format!("“{}” from the Store isn’t installed whole. Install it again.", store.id);
            let release = store.release.and_then(Uuid::new).ok_or(Error::Here(name))?;
            extensions.push(Running::Store {
                id: format!("store:{}", store.repo),
                extension_id: ExtensionId::new(store.id).ok_or(Error::Unexpected)?,
                release,
                edited: store.edited,
            });
        }
        let ask = AskRender {
            id: id.clone(),
            commit,
            comp: comp.to_owned(),
            to: to.to_owned(),
            extensions,
            settings,
        };
        let asked = self.transfer.ask(|_| self.cloud.ask_render(&link.project, &ask))?;
        Ok(Asking::Asked(Box::new(asked)))
    }
}

/// Brings the finished video of `request` to `to`, which isn't there yet or
/// is replaced.
pub fn fetch_video(
    cloud: &Cloud,
    profile: &Path,
    request: &RenderRequest,
    to: &Path,
    transfer: &Transfer,
) -> Result<()> {
    let video = request.video.as_ref().ok_or(Error::Unexpected)?;
    let name = to.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (folder, wanted) = (
        media::incoming(profile),
        Wanted { sha256: video.sha256.clone(), name: name.clone(), size: Some(video.size) },
    );
    let got = fetch_files(cloud, &request.project_id, &[wanted], &folder, &|_| None, &|_| None, transfer)?.pop();
    let Some(Fetched::Here(path)) = got else {
        return Err(Error::Here("The video isn’t in the cloud any more. Ask for it again.".into()));
    };
    // Beside it first: one that is replaced stays until the new one is whole.
    let bringing = to.with_file_name(format!(".{name}.bringing"));
    let put = fs::copy(&path, &bringing).and_then(|_| fs::rename(&bringing, to));
    put.map_err(|e| {
        eprintln!("[cloud] a video can't be saved: {e}");
        let _ = fs::remove_file(&bringing);
        Error::File(FileError { name, problem: Problem::Disk })
    })?;
    let _ = fs::remove_file(path);
    Ok(())
}

/// Renders for others, on the Mac of the account asked.
pub struct Renderer<'a> {
    pub cloud: &'a Cloud,
    /// The app's own profile, for the downloads it already has.
    pub profile: &'a Path,
    pub transfer: &'a Transfer,
    pub project: &'a Project,
}
/// A request set out to be drawn.
#[derive(Clone, Debug)]
pub struct SetOut {
    /// The project file, in the folder given, which is a profile.
    pub file: PathBuf,
    /// Installed into that profile by the app before it opens the file.
    pub store: Vec<Running>,
    /// The version's files nobody could give. A render without them isn't
    /// what was asked for ([`crate::wire::renders::RenderFailure`]).
    pub missing: Vec<super::NotHere>,
}
impl Renderer<'_> {
    /// Their own project that this one is. One of theirs that only has its id
    /// has nothing to do with it.
    fn own(&self) -> Result<ProjectHistory> {
        let id = self.project.id.as_str();
        let own = ProjectHistory::of_cloud(self.profile, id, &self.project.document_id)?;
        Ok(own.map_or_else(|| ProjectHistory::open(self.profile, id), Ok)?)
    }
    pub fn read(&self, id: &Uuid) -> Result<RenderDetail> {
        self.transfer.ask(|_| self.cloud.render(&self.project.id, id))
    }
    /// What each absent file of `shown` that is the person's own is called on
    /// this Mac; `None` where it isn't here.
    pub fn names_here(&self, shown: &RenderDetail) -> Result<Vec<Option<String>>> {
        let own = self.own()?;
        let places = Places::look(self.profile, &own, &Value::Null)?;
        let yours = shown.absent.iter().filter(|file| file.yours);
        Ok(yours
            .map(|file| match places.find(&file.sha256)?.0 {
                // The app's own copies are called by their hash.
                Source::File(path) if !path.starts_with(self.profile) => {
                    Some(path.file_name()?.to_string_lossy().into_owned())
                }
                _ => Some(file.name.clone()),
            })
            .collect())
    }
    /// Says yes to `shown`, which the person signs, giving those of its
    /// absent files that are the person's own.
    pub fn accept(&self, person: &Person<'_>, shown: &RenderDetail) -> Result<RenderRequest> {
        let drive: Vec<_> =
            shown.absent.iter().filter(|x| x.yours).map(|x| x.sha256.clone()).collect();
        let action = Action::AcceptRender {
            project: self.project.id.clone(),
            render: shown.request.id.clone(),
            commit: shown.request.commit,
            drive: drive.clone(),
        };
        let yes = person.yes(&action, "render this for them").map_err(|why| match why {
            NoYes::Cloud(error) => error,
            why => Error::Here(why.to_string()),
        })?;
        self.cloud.accept_render(&self.project.id, &shown.request.id, &drive, yes)
    }

    /// Sets the accepted `request` out in `folder`, a new one that is the
    /// caller's to remove.
    pub fn set_out(&self, request: &RenderRequest, folder: &Path) -> Result<SetOut> {
        if request.state != RenderState::Accepted || request.project_id != self.project.id {
            return Err(Error::Here("This render isn’t waiting any more.".into()));
        }
        self.transfer.phase(Phase::Preparing);
        let document = &self.project.document_id;
        let history = ProjectHistory::open(folder, document)?;
        let commit = request.commit.0;
        fetch_objects(
            self.cloud,
            (&self.project.id).into(),
            &[commit],
            &[],
            &|ids| Ok(history.lacks(ids)?),
            &mut |frames| Ok(history.receive(frames)?),
            self.transfer,
        )?;
        history.received(commit)?;
        let files = history.files(commit)?;
        shared_tree::check_format(&files).map_err(media::here)?;
        let mut project = shared_tree::join(&files, &Value::Null).map_err(media::here)?;

        let store = self.extensions(request, folder)?;
        let (at, missing) = self.media(request, &files, folder)?;
        media::point(&mut project, &files, &at, folder, history.id())?;
        if let Some(members) = project.as_object_mut() {
            members.insert("id", Value::from(history.id()));
        }
        // Set in the version's fonts, whose files are in the profile's cache.
        let fonts = canonical(&media::fonts(&files)?.to_value());
        let fonts = pm_model::json::parse_bytes(&fonts).map_err(media::here)?;
        let file = folder.join("Render.pmv");
        fs::write(&file, project_file(project, fonts)).map_err(disk)?;
        Ok(SetOut {
            file,
            store,
            missing,
        })
    }
    /// The versions that ran on the asker's screen, as the project's own.
    /// Those of the Store's are left to the app.
    fn extensions(&self, request: &RenderRequest, folder: &Path) -> Result<Vec<Running>> {
        let (history, project) = (History::new(folder), &self.project.document_id);
        let (mut uses, mut store) = (BTreeMap::new(), vec![]);
        for running in &request.extensions {
            let Running::Version {
                id,
                extension_id,
                tree,
                guests,
                blocked,
            } = running
            else {
                store.push(running.clone());
                continue;
            };
            if *blocked {
                return Err(Error::Here(format!(
                    "“{extension_id}” was blocked by an owner of the workspace."
                )));
            }
            let (id, name) = (id.as_str(), extension_id.as_str());
            let key = format!("{id}~{name}");
            let mut frames = vec![];
            fetch_objects(
                self.cloud,
                (&self.project.id).into(),
                &[tree.0],
                &[],
                &|ids| Ok(history.lacks(&key, ids)?),
                &mut |more| {
                    frames.extend_from_slice(more);
                    Ok(())
                },
                self.transfer,
            )?;
            let held = history.lock()?;
            history.follow_tree(&held, &key, HELD, &frames, tree.0, None)?;
            let to =
                Registry::change(folder, &held, |registry| registry.put_copy(project, id, name, None))?;
            for (name, from) in history.files(&key, tree.0)? {
                let file = to.join(name);
                fs::create_dir_all(file.parent().unwrap_or(&to)).map_err(disk)?;
                fs::write(file, from.data).map_err(disk)?;
            }
            // A guest's change nobody accepted runs in the sandbox here too.
            if guests.accepted() {
                Registry::change(folder, &held, |registry| registry.trust_copy(project, id, tree.0))?;
            }
            uses.insert(id.to_owned(), name.to_owned());
        }
        let held = history.lock()?;
        Registry::change(folder, &held, |registry| registry.set_uses(project, uses))?;
        Ok(store)
    }
    /// Where each file of the version is now: downloads in `folder`, and of
    /// the person's own only what they said yes to.
    fn media(
        &self,
        request: &RenderRequest,
        files: &shared_tree::Files,
        folder: &Path,
    ) -> Result<(BTreeMap<Sha256, PathBuf>, Vec<super::NotHere>)> {
        let own = self.own()?;
        let places = Places::look(self.profile, &own, &Value::Null)?;
        let mut all = named(files)?;
        all.retain(|_, file| !matches!(file.kind, Kind::Small | Kind::Comment));
        let ask: Vec<Wanted> = all.iter().map(|(sha256, file)| small::wanted(sha256, file)).collect();
        let incoming = media::incoming(folder);
        let here = |sha256: &Sha256| places.whole(sha256);
        // Their own only once they said yes to it, below.
        let own = |_: &Sha256| None;
        let got =
            fetch_files(self.cloud, &self.project.id, &ask, &incoming, &here, &own, self.transfer)?;
        let (mut at, mut missing) = (BTreeMap::new(), vec![]);
        for ((sha256, file), got) in all.into_iter().zip(got) {
            let given = |sha256: &Sha256| {
                let (source, _) = places.find(sha256).filter(|_| request.drive.contains(sha256))?;
                let to = media::footage(folder, sha256, &file.name);
                match source {
                    Source::File(path) => media::put(&path, &to).ok()?,
                    Source::Within { path, offset } => {
                        small::take_out(&path, offset, file.size?, &to).ok()?;
                    }
                    Source::Bytes(_) => return None,
                }
                // It may have been changed since the version was made.
                let same = digest(&to).ok()?.0 == *sha256;
                (same && !pm_project_history::is_sequence(&to)).then_some(to)
            };
            let path = match &got {
                Fetched::Here(path) => {
                    let to = match file.kind {
                        Kind::Font => media::font(folder, &sha256),
                        _ => media::footage(folder, &sha256, &file.name),
                    };
                    small::place(path, &to, &file.name)?;
                    if path.starts_with(&incoming) {
                        let _ = fs::remove_file(path);
                    }
                    Some(to)
                }
                _ => given(&sha256),
            };
            match path {
                Some(path) => _ = at.insert(sha256, path),
                None => missing.push(super::NotHere {
                    sha256,
                    name: file.name,
                    why: got,
                }),
            }
        }
        Ok((at, missing))
    }

    /// Sends the finished `video` and says that it is done. The same again
    /// goes on with one that was cut short.
    pub fn finish(&self, request: &RenderRequest, video: &Path) -> Result<RenderRequest> {
        let (sha256, size) = digest(video).map_err(disk)?;
        let name = video.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let file = Outgoing {
            sha256: sha256.clone(),
            size,
            name,
            source: Source::File(video.to_owned()),
        };
        send_files(self.cloud, (&self.project.id).into(), &[file], self.transfer)?;
        self.transfer.ask(|_| self.cloud.finish_render(&self.project.id, &request.id, &sha256))
    }
}
fn disk(error: std::io::Error) -> Error {
    eprintln!("[cloud] a render can't be set out: {error}");
    Error::Here(here!("There isn’t room for this render on this Mac’s disk.").into())
}
pub(crate) fn digest(path: &Path) -> std::io::Result<(Sha256, u64)> {
    let mut file = fs::File::open(path)?;
    let (mut hasher, mut size) = (sha2::Sha256::new(), 0);
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((Sha256::new(hex).ok_or(std::io::ErrorKind::InvalidData)?, size))
}
