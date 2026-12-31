//! Local history for every project. A project's history is
//! `<profile>/project-history/<projectId>/`:
//!
//! ```text
//! history/         a bare repository: `main` is this Mac's newest version,
//!                  `refs/remotes/cloud/main` the cloud's as last seen, the
//!                  same for every other branch ([`branches`]), and
//!                  `refs/local/before-share` what came before it was shared,
//!                  and `refs/local/sent/` what clients were sent ([`sent`])
//! branches.json    what branches and versions are called
//! sidecar.json     what belongs to this Mac: the file the newest version was
//!                  read from, its workspace and cloud project
//! local.json       values that never leave this Mac, such as paths
//! small.json       the small copies of its footage made here for the others
//! brought.json     what the person here put in it ([`Brought`]): only that may
//!                  leave this Mac
//! fonts/           the font files its versions name ([`KeptFonts`])
//! pending-media/   verified copies of originals no push has confirmed yet
//! pull.json, pull/ a pull being finished ([`pull`])
//! pulls.json       the pulls that were finished ([`undone`])
//! ```
//!
//! `before.json`, beside them, is what the library had before any of them was.
//!
//! It works on a project's shared files ([`Files`]), never on a live
//! document, and knows nothing of the network. [`Keeper`] makes a version of
//! every save, and [`ProjectHistory::restore`] brings one back. Extension history
//! (`pm-ext-history`) is the same kind of repository; this crate adds what a
//! project needs around it. The app's undo history stays in the project file:
//! it is the steps inside a version, and never leaves this Mac. `Backups/` keeps
//! whole replaced files for a damaged one, and is not shown as history.
//!
//! Every version saved is kept. A person sees them grouped
//! ([`ProjectHistory::sessions`]), so many small saves read as one entry.
pub use pm_ext_history::{Author, ObjectId, Version};
use pm_ext_history::{File, Limits, Lock, repo::{Read, Repo}};
use pm_model::{Value, json::to_canonical_string};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

mod before;
mod branches;
mod brought;
mod copies;
mod fonts;
mod keeper;
pub mod loads;
mod made;
mod media;
mod past;
pub mod pull;
mod restore;
mod said;
mod sent;
mod share;
mod small;
#[cfg(test)]
mod tests;
mod touched;
pub mod undone;

pub use branches::{Branch, BranchId, Entry, InCloud, Kind, LABEL, MERGED, cut, label};
pub use brought::{At, Brought, Unasked, is_sequence};
pub use copies::{Placed, new_project_id, place};
pub use fonts::KeptFonts;
pub use keeper::{AskExtensions, Keeper};
pub use media::{PendingMedia, Pinned};
pub use past::{Common, Side, Took, With, Without};
pub use restore::{Inexact, Restore, Whole};
pub use share::Unsent;
pub use small::{SmallCopy, known_as};
pub use touched::{Touched, person};

use past::{Past, commit_for, listed};
use said::Said;
use undone::Held;

/// The profile folder that holds every project's history.
pub const FOLDER: &str = pm_environment::PROJECT_HISTORY;
/// A project's shared files by path, as `pm_model::shared_tree` writes them.
pub type Files = BTreeMap<String, Vec<u8>>;

const BEFORE_SHARE: &str = "refs/local/before-share";
/// A project has a file per layer, so far more of them than an extension.
const LIMITS: Limits = Limits {
    total: 2 << 30,
    files: 1_000_000,
};

/// What an ordinary save's version says.
pub const SAVED: &str = "Saved";
/// What the version of a file changed without this history says.
pub const SAVED_OUTSIDE: &str = "Saved outside history";

/// Saves by one author this close together (in seconds) read as one entry…
const SESSION_GAP: i64 = 10 * 60;
/// …that covers at most this long, so a day's work has places to go back to.
const SESSION_SPAN: i64 = 60 * 60;

/// Why something in a project's history could not be done, in words a person
/// can read. The details go to the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The project has no usable id to keep a history under.
    BadId,
    /// Reading or writing the history failed.
    Storage,
    /// The newest version is no longer the one this was made from.
    Moved,
    /// A pull is being finished: nothing else may move the history.
    PullUnfinished,
    /// What is left of one can't be read.
    PullUnreadable,
    /// A shared project whose first version is still on its way here.
    Arriving,
    /// An original's bytes are not the ones the project names.
    MediaChanged,
    /// There is no such branch here.
    NoBranch,
    /// Not to be done to Main, or to the branch this Mac is on.
    OnBranch,
    /// A step of a pull failed, in the words of whoever ran it.
    Step(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BadId => "This project can’t keep a history.",
            Self::Storage => "The project’s history couldn’t be read or saved.",
            Self::Moved => "The project changed in the meantime. Nothing was changed.",
            Self::PullUnfinished => "A pull of this project isn’t finished yet.",
            Self::PullUnreadable => {
                "What was left of a pull or a switch can’t be read. Your file is as you saved it, and nothing goes into the project’s history until it can. To go on now, save the project as another file."
            }
            Self::Arriving => "This project is still arriving.",
            Self::MediaChanged => "The file on disk isn’t the one this project uses any more.",
            Self::NoBranch => "That branch isn’t in this project any more.",
            Self::OnBranch => "Switch to another branch first.",
            Self::Step(why) => why,
        })
    }
}
impl std::error::Error for Error {}
impl From<pm_ext_history::Error> for Error {
    /// Logged where it happened.
    fn from(_: pm_ext_history::Error) -> Self {
        Self::Storage
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        storage(e)
    }
}
fn storage(error: impl std::fmt::Display) -> Error {
    eprintln!("[project history] {error}");
    Error::Storage
}
pub type Result<T> = std::result::Result<T, Error>;

/// The project file a version was read from, as it was then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedFile {
    pub path: PathBuf,
    /// Lowercase hex SHA-256 of the whole file.
    pub sha256: String,
    pub device: u64,
    pub inode: u64,
}

/// What a project's history keeps for this Mac only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Sidecar {
    /// The file the newest version was read from. No hash: it has something
    /// that isn't a version yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<SavedFile>,
    /// The branch the file is of.
    #[serde(skip_serializing_if = "BranchId::is_main")]
    pub branch: BranchId,
    /// The project whose file this one's was copied from, while the file
    /// itself still says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// The workspace it belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Its project in the cloud, once shared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_project: Option<String>,
    /// The person at this Mac, as the others it is shared with know them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub me: Option<String>,
    /// What a newer app wrote here, kept.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// What a commit did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Committed {
    /// A new version.
    New(ObjectId),
    /// The newest version already holds these files.
    Already(ObjectId),
}
impl Committed {
    pub fn id(self) -> ObjectId {
        match self {
            Self::New(id) | Self::Already(id) => id,
        }
    }
}

/// One entry of the history a person reads: saves one author made close
/// together, newest first.
#[derive(Clone, Debug)]
pub struct Session {
    pub versions: Vec<Version>,
}
impl Session {
    /// What restoring this entry brings back.
    pub fn newest(&self) -> &Version {
        &self.versions[0]
    }
}

/// One project's history. Opening it makes nothing on disk; the first
/// version does.
#[derive(Clone, Debug)]
pub struct ProjectHistory {
    id: String,
    dir: PathBuf,
    /// The files read so far: [`ProjectHistory::remembering`].
    read: Option<Arc<Mutex<Read>>>,
}

/// Whether `id` can name a project's history: the rule project ids follow in
/// the library.
pub fn usable_id(id: &str) -> bool {
    (1..=120).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The name a project still named "Untitled" ("Untitled 2", …) shows once
/// it is kept in a file: the file's (`RC Edit.pmv` reads "RC Edit"), as a Mac
/// document does. `None` for any other name, or with no file.
pub fn file_title(name: &str, file: Option<&std::path::Path>) -> Option<String> {
    let default = name == "Untitled"
        || name
            .strip_prefix("Untitled ")
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if !default {
        return None;
    }
    let stem = file?.file_stem()?.to_string_lossy().into_owned();
    (!stem.is_empty()).then_some(stem)
}

impl ProjectHistory {
    /// The project of this Mac's that is the cloud's `project`, if one is.
    /// `likely` is what it is called unless that was taken.
    pub fn of_cloud(profile: &Path, project: &str, likely: &str) -> Result<Option<Self>> {
        let folders = fs::read_dir(profile.join(FOLDER)).into_iter().flatten().flatten();
        let others = folders.filter_map(|folder| folder.file_name().into_string().ok());
        for id in std::iter::once(likely.to_owned()).chain(others) {
            let Ok(history) = Self::open(profile, &id) else { continue };
            if history.sidecar().is_ok_and(|known| known.cloud_project.as_deref() == Some(project)) {
                return Ok(Some(history));
            }
        }
        Ok(None)
    }
    pub fn open(profile: &Path, project_id: &str) -> Result<Self> {
        if !usable_id(project_id) {
            return Err(Error::BadId);
        }
        Ok(Self {
            id: project_id.to_owned(),
            dir: profile.join(FOLDER).join(project_id),
            read: None,
        })
    }
    /// The same, which reads each file of any version once, for as long as it
    /// is there. A pull or a switch asks for the same few versions again and
    /// again, and those of a big project have thousands of files, most of them
    /// the same ones.
    pub fn remembering(self) -> Self {
        Self { read: Some(Arc::default()), ..self }
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    fn profile(&self) -> &Path {
        self.dir.ancestors().nth(2).expect("a profile has the folder it is in")
    }
    fn repo(&self) -> Result<Option<Repo>> {
        Ok(Repo::open(&self.dir.join("history"))?)
    }
    fn existing(&self) -> Result<Repo> {
        self.repo()?.ok_or_else(|| storage("no history yet"))
    }
    /// Held while the history is written, by any process.
    fn lock(&self) -> Result<Lock> {
        Ok(Lock::take(&self.dir)?)
    }

    /// This Mac's newest version, on the branch it is on.
    pub fn head(&self) -> Result<Option<ObjectId>> {
        self.named(&self.main()?)
    }
    /// The cloud's newest version of that branch, as last seen.
    pub fn cloud_head(&self) -> Result<Option<ObjectId>> {
        self.named(&self.cloud()?)
    }
    /// The newest version of this branch the cloud has: its newest, or for a
    /// branch it doesn't have yet the one where that left what it has.
    pub fn sent(&self) -> Result<Option<ObjectId>> {
        let Some(head) = self.head()? else {
            return Ok(None);
        };
        match self.cloud_head()? {
            Some(cloud) => Ok(Some(cloud)),
            None => self.sent_in(&self.branch()?, head),
        }
    }
    /// The newest version of `branch` the cloud has that `version`, one of
    /// this Mac's there, was made from ([`ProjectHistory::sent`]).
    pub fn sent_in(&self, branch: &BranchId, version: ObjectId) -> Result<Option<ObjectId>> {
        let mut clouds: Vec<_> = self.branches()?.into_iter().filter(|known| known.cloud.is_some()).collect();
        if clouds.iter().any(|known| known.id == *branch) {
            clouds.retain(|known| known.id == *branch);
        }
        let clouds = clouds.into_iter().filter_map(|known| known.cloud);
        Ok(self.existing()?.merge_base(version, clouds)?)
    }
    /// Whether this is a shared project whose first version is still on its
    /// way here.
    pub fn arriving(&self) -> Result<bool> {
        Ok(self.head()?.is_none() && self.sidecar()?.cloud_project.is_some())
    }
    fn named(&self, name: &str) -> Result<Option<ObjectId>> {
        match self.repo()? {
            Some(repo) => Ok(repo.named(name)?),
            None => Ok(None),
        }
    }
    /// Names `commit`, a version kept here, the cloud's newest. Only ever
    /// forward: an answer that arrives late never moves it back. True when
    /// `commit` is the cloud's newest afterwards.
    pub fn set_cloud_head(&self, commit: ObjectId) -> Result<bool> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        self.move_cloud(&repo, commit)
    }
    fn move_cloud(&self, repo: &Repo, commit: ObjectId) -> Result<bool> {
        let cloud = self.cloud()?;
        let now = repo.named(&cloud)?;
        match now {
            Some(now) if now == commit => return Ok(true),
            Some(now) if !repo.contains(commit, now)? => return Ok(false),
            _ => repo.point(&cloud, commit, now)?,
        }
        self.took()?;
        Ok(true)
    }

    /// Makes `files`, which came from version `on`, the newest version. The
    /// files `on` already holds make none. [`Error::Moved`] when another
    /// became the newest meanwhile: what it says would be lost.
    ///
    /// The version is on the disk before anything names it.
    pub fn commit(
        &self,
        on: Option<ObjectId>,
        files: Files,
        author: &Author,
        message: &str,
    ) -> Result<Committed> {
        self.make(on, files, author, message, None, None, false)
    }
    /// [`ProjectHistory::commit`] of what was read from `file`, which is noted
    /// last, whether or not it made a version: a crash in between leaves a
    /// file that doesn't match, whose next commit finds its version already
    /// made. `said`: what the project says that the files don't. `instead`: the
    /// files say more of what `on` holds, so they take its place while only
    /// this Mac has it.
    pub(crate) fn make(
        &self,
        on: Option<ObjectId>,
        files: Files,
        author: &Author,
        message: &str,
        file: Option<SavedFile>,
        said: Option<Said>,
        instead: bool,
    ) -> Result<Committed> {
        let _held = self.lock()?;
        if self.pull_waiting() {
            return Err(Error::PullUnfinished);
        }
        let repo = Repo::open_or_create(&self.dir.join("history"))?;
        let main = self.main()?;
        let head = repo.named(&main)?;
        if head != on {
            return Err(Error::Moved);
        }
        let tree = repo.store(&plain(files))?;
        let was = head.map(|head| Past::of(&repo)?.without(head)).transpose()?.unwrap_or_default();
        let without = match (head, &said) {
            (Some(head), Some(said)) => self.without_now(&repo, head, Held::said(said), &was)?,
            _ => was.clone(),
        };
        let done = match head {
            Some(head) if repo.version(head)?.tree == tree && without == was => {
                if let Some(said) = said.filter(|said| self.said_in(&repo, head).as_ref() != Ok(said)) {
                    self.note_said(head, &said)?;
                }
                Committed::Already(head)
            }
            _ => {
                let old = match head {
                    Some(head) if instead && self.replaceable(&repo, head)? => Some(head),
                    _ => None,
                };
                let commit = match old {
                    Some(old) => {
                        let said = repo.version(old)?.message;
                        repo.commit(tree, &repo.parents(old)?, author, &said, &[], &listed(&without))?
                    }
                    None if without == was => {
                        repo.commit(tree, head.as_slice(), author, message, &[], &listed(&without))?
                    }
                    None => {
                        let back: Vec<_> = was.into_keys().filter(|merge| !without.contains_key(merge)).collect();
                        commit_for(&repo, &back, tree, head.as_slice(), author, message, without)?
                    }
                };
                repo.flush(tree, head, commit)?;
                if let Some(said) = said {
                    self.note_said(commit, &said)?;
                }
                fault(Fault::BeforeNamed);
                repo.point(&main, commit, head)?;
                Committed::New(commit)
            }
        };
        fault(Fault::BeforeNoted);
        if let Some(file) = file {
            let mut sidecar = self.sidecar()?;
            if sidecar.file.as_ref() != Some(&file) {
                sidecar.file = Some(file);
                self.write_sidecar(&sidecar)?;
            }
        }
        Ok(done)
    }
    /// Whether nothing but its branch names `head`, a plain version of this
    /// Mac's.
    fn replaceable(&self, repo: &Repo, head: ObjectId) -> Result<bool> {
        let sent = match repo.named(&self.cloud()?)? {
            Some(cloud) => repo.contains(cloud, head)?,
            None => false,
        };
        Ok(!sent
            && !self.named_elsewhere(repo, head)?
            && repo.parents(head)?.len() < 2
            && !Past::of(repo)?.stands(head)?)
    }
    /// Stores the merge of two versions kept here, `parents` being this
    /// Mac's and the cloud's, or only the cloud's when its history was started
    /// again. `whole`: this Mac's, where it isn't one of them; `without`: the
    /// merges it is without ([`Common::without`]). It is not the newest
    /// version yet: finishing the pull that made it moves the history
    /// there ([`pull`]).
    pub fn commit_merge(
        &self,
        files: Files,
        parents: impl AsRef<[ObjectId]>,
        whole: Option<ObjectId>,
        without: Without,
        author: &Author,
        message: &str,
    ) -> Result<ObjectId> {
        let _held = self.lock()?;
        let repo = self.existing()?;
        let tree = repo.store(&plain(files))?;
        let parents = parents.as_ref();
        let commit = commit_for(&repo, whole.as_slice(), tree, parents, author, message, without)?;
        repo.flush(tree, parents.first().copied(), commit)?;
        Ok(commit)
    }
    /// Starts the history other people will read: one version, with nothing
    /// before it, holding the newest version's files. The versions so far
    /// stay on this Mac and [`ProjectHistory::log`] still lists them. The
    /// same version again when it was started already.
    pub fn start_shared(&self, author: &Author, message: &str) -> Result<ObjectId> {
        let _held = self.lock()?;
        if self.pull_waiting() {
            return Err(Error::PullUnfinished);
        }
        let repo = self.existing()?;
        // Everyone starts from Main.
        if !self.branch()?.is_main() {
            return Err(Error::Step("Switch to Main first. That is what everyone starts from.".into()));
        }
        let main = self.main()?;
        let head = repo
            .named(&main)?
            .ok_or_else(|| storage("nothing to share"))?;
        let before = repo.named(BEFORE_SHARE)?;
        if let Some(before) = before
            && !repo.contains(head, before)?
        {
            return Ok(repo.log(Some(head), usize::MAX)?.last().map_or(head, |v| v.id));
        }
        let tree = repo.version(head)?.tree;
        let without = Past::of(&repo)?.without(head)?;
        let root = commit_for(&repo, &[head], tree, &[], author, message, without)?;
        repo.flush(tree, Some(head), root)?;
        // A crash between the two leaves `before-share` in the newest
        // version's past, which starts it again.
        if before != Some(head) {
            repo.point(BEFORE_SHARE, head, before)?;
        }
        fault(Fault::BetweenRefs);
        repo.point(&main, root, Some(head))?;
        Ok(root)
    }

    /// Whether this Mac has a version, which another may only name.
    pub fn has(&self, commit: ObjectId) -> Result<bool> {
        Ok(self.existing()?.has(commit))
    }
    pub fn version(&self, commit: ObjectId) -> Result<Version> {
        Ok(self.existing()?.version(commit)?)
    }
    /// Versions newest first, at most `limit`: this Mac's side of every
    /// merge, then those from before the project was shared.
    pub fn log(&self, limit: usize) -> Result<Vec<Version>> {
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let Some(head) = repo.named(&self.main()?)? else {
            return Ok(vec![]);
        };
        Past::of(&repo)?.log(head, limit)
    }
    /// The `limit` versions listed after `before`; `None` when it isn't one
    /// of them.
    pub fn log_before(&self, before: ObjectId, limit: usize) -> Result<Option<Vec<Version>>> {
        let repo = self.existing()?;
        let Some(head) = repo.named(&self.main()?)? else {
            return Ok(None);
        };
        Past::of(&repo)?.log_before(head, before, limit)
    }
    /// The history as a person reads it: the newest `limit` versions, those
    /// one author saved close together as one entry. A version that says
    /// more than "Saved" (a restore, a pull), a merge and one the cloud has
    /// each start an entry of their own.
    pub fn sessions(&self, limit: usize) -> Result<Vec<Session>> {
        let log = self.log(limit)?;
        let Some(repo) = self.repo()? else {
            return Ok(vec![]);
        };
        let cloud = repo.named(&self.cloud()?)?;
        let alone = |v: &Version| -> Result<bool> {
            Ok(v.message.trim() != SAVED || Some(v.id) == cloud || repo.parents(v.id)?.len() > 1)
        };
        let mut out: Vec<Session> = vec![];
        for version in log {
            let single = alone(&version)?;
            if !single
                && let Some(last) = out.last_mut()
                && let (newest, oldest) = (&last.versions[0], &last.versions[last.versions.len() - 1])
                && newest.author == version.author
                && oldest.parent == Some(version.id)
                && oldest.time - version.time <= SESSION_GAP
                && newest.time - version.time <= SESSION_SPAN
                && !alone(newest)?
            {
                last.versions.push(version);
            } else {
                out.push(Session {
                    versions: vec![version],
                });
            }
        }
        Ok(out)
    }
    /// The files of a version, each checked against what it was saved as.
    pub fn files(&self, commit: ObjectId) -> Result<Files> {
        let repo = self.existing()?;
        let files = match &self.read {
            Some(read) => repo.files_beside(commit, LIMITS, &mut read.lock().unwrap_or_else(PoisonError::into_inner))?,
            None => repo.files(commit, LIMITS)?,
        };
        Ok(files.into_iter().map(|(path, file)| (path, file.data)).collect())
    }
    /// One file of a version, if it has it.
    pub fn file(&self, commit: ObjectId, path: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.existing()?.file(commit, path)?)
    }
    /// The newest version both descend from.
    pub fn merge_base(&self, a: ObjectId, b: ObjectId) -> Result<Option<ObjectId>> {
        Ok(self.existing()?.merge_base(a, [b])?)
    }

    /// What this Mac keeps beside the history. None written yet is empty.
    pub fn sidecar(&self) -> Result<Sidecar> {
        match fs::read(self.dir.join("sidecar.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(storage),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Sidecar::default()),
            Err(e) => Err(e.into()),
        }
    }
    /// Changes the sidecar, whole or not at all.
    pub fn update_sidecar(&self, change: impl FnOnce(&mut Sidecar)) -> Result<Sidecar> {
        let _held = self.lock()?;
        let mut sidecar = self.sidecar()?;
        let before = sidecar.clone();
        change(&mut sidecar);
        if sidecar != before {
            self.write_sidecar(&sidecar)?;
        }
        Ok(sidecar)
    }
    fn write_sidecar(&self, sidecar: &Sidecar) -> Result<()> {
        write_whole(
            &self.dir.join("sidecar.json"),
            &serde_json::to_vec_pretty(sidecar).map_err(storage)?,
        )
    }
    /// The values that never leave this Mac, for `shared_tree::join`: the
    /// newest version's, then what earlier ones said about media.
    pub fn local(&self) -> Result<Value> {
        match fs::read(self.dir.join("local.json")) {
            Ok(bytes) => pm_model::json::parse_bytes(&bytes).map_err(|_| storage("local.json")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
            Err(e) => Err(e.into()),
        }
    }
    /// Remembers what `shared_tree::Split::local` says now. A path of media
    /// the project no longer has is kept, so restoring an earlier version
    /// finds the file.
    pub fn remember_local(&self, now: &Value) -> Result<()> {
        let _held = self.lock()?;
        let before = self.local().unwrap_or_default();
        let next = with_earlier(now, &before);
        if next != before {
            write_whole(&self.dir.join("local.json"), to_canonical_string(&next).as_bytes())?;
        }
        Ok(())
    }
    /// The originals no push has confirmed yet.
    pub fn pending_media(&self) -> PendingMedia<'_> {
        PendingMedia(self)
    }
}

/// `now`, and after it what `earlier` says of media, and of files kept with
/// comments, `now` doesn't mention.
fn with_earlier(now: &Value, earlier: &Value) -> Value {
    let list = |v: &Value| -> Vec<Value> {
        let values = v.get("values").and_then(Value::as_array);
        values.cloned().unwrap_or_default()
    };
    // Where it goes, and which file it was said of.
    let place = |v: &Value| [v.get("at"), v.get("with")].map(|v| v.map(to_canonical_string));
    let mut values = list(now);
    let known: std::collections::HashSet<_> = values.iter().map(place).collect();
    values.extend(list(earlier).into_iter().filter(|v| {
        let first = v.get("at").and_then(|at| at.as_array()?.first()?.as_str());
        matches!(first, Some("assets" | "comments" | "nativeMediaVersions")) && !known.contains(&place(v))
    }));
    let mut out = pm_model::Map::new();
    out.insert("values", Value::Array(values));
    Value::Object(out)
}

/// The projects kept as files, and the file each was last read from. Two may
/// say the same one: the one it still is comes last.
pub fn files(profile: &Path) -> Vec<(PathBuf, String)> {
    use std::os::unix::fs::MetadataExt;
    let kept = all(profile).into_iter();
    let mut files: Vec<_> = kept.filter_map(|h| Some((h.sidecar().ok()?.file?, h.id))).collect();
    files.sort_by_cached_key(|(file, _)| {
        fs::metadata(&file.path).is_ok_and(|now| (now.dev(), now.ino()) == (file.device, file.inode))
    });
    files.into_iter().map(|(file, id)| (file.path, id)).collect()
}

/// Every project of `profile` that has a history folder.
fn all(profile: &Path) -> Vec<ProjectHistory> {
    let mut out: Vec<_> = fs::read_dir(profile.join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let id = e.file_name().into_string().ok()?;
            usable_id(&id).then(|| ProjectHistory { id, dir: e.path(), read: None })
        })
        .collect();
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

fn plain(files: Files) -> pm_ext_history::Files {
    files
        .into_iter()
        .map(|(path, data)| {
            let file = File {
                data,
                executable: false,
            };
            (path, file)
        })
        .collect()
}

/// Replaces `path` with `bytes`, on the disk before it takes the name.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().ok_or_else(|| storage("no folder"))?;
    let writing = path.with_extension("writing");
    let mut file = fs::File::create(&writing)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&writing, path)?;
    fs::File::open(folder)?.sync_all()?;
    Ok(())
}

/// Places a test can stop the crate at, as a crash there would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    BeforeNamed,
    BeforeNoted,
    BeforeReady,
    BeforeRefs,
    BetweenRefs,
    BeforeSidecar,
    BeforeCleared,
}
#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<Option<Fault>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
fn fault(at: Fault) {
    if FAULT.get() == Some(at) {
        FAULT.set(None);
        panic!("crash at {at:?}");
    }
}
#[cfg(not(test))]
fn fault(_: Fault) {}
